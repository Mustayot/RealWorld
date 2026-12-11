//! Separate WP4 SQLite store with atomic open event/projection side effects.

use crate::action::MockActionReplanner;
use crate::open_context::TrustedJobBinding;
use crate::open_context_envelope::HostContextEnvelopeV1;
use crate::open_domain::*;
use crate::open_jobs::OpenJobRecord;
use crate::open_reducer::{
    DeterministicOpenReplay, OpenReplay, V1SubjectBindings, apply_event, event_digest,
    normalized_data, visibility_observers,
};
use crate::open_research::ResearchCommitRequest;
use crate::open_semantics::ValidatedOpenChanges;
use crate::open_trusted::{
    DependencyCertificate, OPEN_TRUSTED_BATCH_VERSION, TrustedDispatchSetDraft,
    TrustedDispatchSetSeal, TrustedReadOnlyResult,
};
use crate::open_wire::OpenChange;
use crate::{ActionIntent, Error, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::path::PathBuf;

mod action_evaluation;

mod execution;

#[cfg(test)]
mod genesis_recovery_tests;

const OPEN_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS open_v1_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_jobs (idempotency_key TEXT PRIMARY KEY, request_digest TEXT NOT NULL, event_id TEXT NOT NULL, event_digest TEXT NOT NULL, seq TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_pending_jobs (job_id TEXT PRIMARY KEY, binding_json TEXT NOT NULL, request_digest TEXT NOT NULL, status TEXT NOT NULL, attempt_no TEXT NOT NULL, candidate_raw BLOB, context_envelope_json TEXT);
CREATE TABLE IF NOT EXISTS open_v1_events (seq TEXT PRIMARY KEY, event_id TEXT NOT NULL UNIQUE, event_digest TEXT NOT NULL, previous_event_digest TEXT NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_projections (id INTEGER PRIMARY KEY CHECK (id = 0), json TEXT NOT NULL, state_digest TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_audit (id TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_narration (id TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_visibility (id TEXT PRIMARY KEY, event_id TEXT NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_outbox (id TEXT PRIMARY KEY, event_id TEXT NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_research_records (record_id TEXT PRIMARY KEY, job_id TEXT NOT NULL, event_id TEXT NOT NULL, event_digest TEXT NOT NULL, branch_id TEXT NOT NULL, actor_id TEXT NOT NULL, scheduler_key TEXT NOT NULL UNIQUE, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_mind_updates (mind_id TEXT PRIMARY KEY, record_id TEXT NOT NULL UNIQUE, actor_id TEXT NOT NULL, source_receipt_refs_json TEXT NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_mind_state (actor_id TEXT PRIMARY KEY, version TEXT NOT NULL, content_digest TEXT NOT NULL, record_id TEXT NOT NULL UNIQUE, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_experience_memories (memory_id TEXT PRIMARY KEY, actor_id TEXT NOT NULL, event_id TEXT, event_digest TEXT, source_receipt_refs_json TEXT NOT NULL, content_digest TEXT NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_pending_mind_intents (intent_id TEXT PRIMARY KEY, record_id TEXT NOT NULL UNIQUE, actor_id TEXT NOT NULL, event_id TEXT NOT NULL UNIQUE, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_action_intents (intent_id TEXT PRIMARY KEY, record_id TEXT NOT NULL UNIQUE, actor_id TEXT NOT NULL, event_id TEXT NOT NULL UNIQUE, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_candidate_groups (group_id TEXT PRIMARY KEY, base_head TEXT NOT NULL, run_epoch TEXT NOT NULL, writer_generation TEXT NOT NULL, members_json TEXT NOT NULL, state TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_v1_settlement_journal (group_id TEXT PRIMARY KEY, winner_job_id TEXT NOT NULL, losers_json TEXT NOT NULL, state TEXT NOT NULL);
"#;

const TRUSTED_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS open_v2_dispatch_sets (
    dispatch_set_id TEXT PRIMARY KEY,
    group_id TEXT NOT NULL UNIQUE,
    world_id TEXT NOT NULL,
    branch_id TEXT NOT NULL,
    run_epoch TEXT NOT NULL,
    writer_generation TEXT NOT NULL,
    base_head TEXT NOT NULL,
    sim_tick_ms TEXT NOT NULL,
    pack_digest TEXT NOT NULL,
    protocol_version TEXT NOT NULL,
    members_json TEXT NOT NULL,
    binding_digests_json TEXT NOT NULL,
    ordered_job_ids_json TEXT NOT NULL,
    order_meta_json TEXT NOT NULL,
    state TEXT NOT NULL,
    seal_digest TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS open_v2_candidates (
    job_id TEXT PRIMARY KEY,
    dispatch_set_id TEXT NOT NULL,
    actor_id TEXT,
    attempt_id TEXT NOT NULL,
    proposal_digest TEXT NOT NULL,
    raw BLOB,
    certificate_json TEXT,
    status TEXT NOT NULL,
    rejudge_count TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS open_v2_settlement_journal (
    dispatch_set_id TEXT PRIMARY KEY,
    ordered_job_ids_json TEXT NOT NULL,
    state TEXT NOT NULL,
    position TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS open_v2_actor_fairness (
    actor_id TEXT PRIMARY KEY,
    service_debt TEXT NOT NULL,
    last_seq TEXT NOT NULL,
    eligible_streak TEXT NOT NULL
);
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFaultPoint {
    AfterEvent,
    AfterProjection,
    AfterReceipt,
    AfterOutbox,
    AfterResearchRecord,
    AfterMindUpdate,
    AfterWinnerCommitBeforeLosers,
    AfterTrustedCommitBeforeFinalize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SettlementLoser {
    job_id: String,
    proposal_digest: String,
}

pub struct OpenStore {
    conn: Connection,
    initial_projection: OpenProjection,
    run_epoch: u64,
    writer_generation: u64,
    paused: bool,
    fault: Option<OpenFaultPoint>,
    registry_path: Option<PathBuf>,
    writer_lease_id: Option<String>,
    target_path: Option<PathBuf>,
    pending_research_commit: Option<ResearchCommitRequest>,
    pending_action_intent: Option<ActionIntent>,
    pending_trusted_mock_scenario: bool,
    action_world: action_evaluation::ActionWorldSemantics,
}

/// Committed replay inputs obtained from one read-only SQLite transaction.
pub(crate) struct OpenReplaySnapshot {
    pub(crate) projection: OpenProjection,
    pub(crate) events: Vec<OpenAcceptedEvent>,
    pub(crate) initial_projection: OpenProjection,
    pub(crate) branch_origin: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub(crate) struct TrustedDispatchRecord {
    pub seal: TrustedDispatchSetSeal,
    pub world_id: String,
    pub branch_id: String,
    pub run_epoch: u64,
    pub writer_generation: u64,
    pub base_head: u64,
    pub pack_digest: String,
    pub state: String,
}

#[derive(Debug, Clone)]
pub(crate) struct TrustedCandidateRecord {
    pub job_id: String,
    pub dispatch_set_id: String,
    pub actor_id: Option<String>,
    pub attempt_id: String,
    pub proposal_digest: String,
    pub raw: Option<Vec<u8>>,
    pub certificate: Option<DependencyCertificate>,
    pub status: String,
    pub rejudge_count: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct TrustedCommitInput {
    pub dispatch_set_id: String,
    pub validated: ValidatedOpenChanges,
    pub binding: TrustedJobBinding,
    pub command_digest: String,
    pub certificate: DependencyCertificate,
    pub context_envelope: Option<HostContextEnvelopeV1>,
}

impl OpenStore {
    pub fn new_in_memory(pack: &crate::WorldPackSnapshot) -> Result<Self> {
        Self::new_in_memory_with_branch(pack, "branch-open")
    }

    pub fn new_in_memory_with_branch(
        pack: &crate::WorldPackSnapshot,
        branch_id: &str,
    ) -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(|_| Error::new("STORAGE_ERROR"))?;
        pack.verify()?;
        Self::initialize(
            conn,
            &pack.world_id,
            branch_id,
            &pack.digest,
            pack,
            false,
            false,
        )
    }

    pub fn create(
        path: impl AsRef<Path>,
        pack: &crate::WorldPackSnapshot,
        branch_id: &str,
    ) -> Result<Self> {
        if branch_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        pack.verify()?;
        let target_path = path.as_ref().to_path_buf();
        let conn = Connection::open(&target_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut store = Self::initialize(
            conn,
            &pack.world_id,
            branch_id,
            &pack.digest,
            pack,
            false,
            false,
        )?;
        store.target_path = Some(target_path);
        Ok(store)
    }

    /// Open a product writer without permission to create or initialize a database.
    pub(crate) fn open_existing(
        path: impl AsRef<Path>,
        pack: &crate::WorldPackSnapshot,
        branch_id: &str,
    ) -> Result<Self> {
        if branch_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        pack.verify()?;
        let target_path = path.as_ref().to_path_buf();
        let conn = Connection::open_with_flags(&target_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut store = Self::initialize(
            conn,
            &pack.world_id,
            branch_id,
            &pack.digest,
            pack,
            false,
            true,
        )?;
        store.target_path = Some(target_path);
        Ok(store)
    }

    /// Inspect the writer control state without initialization or recovery.
    /// The ordinary writer open still validates the complete event history.
    pub(crate) fn inspect_product_control(
        path: impl AsRef<Path>,
        pack: &crate::WorldPackSnapshot,
        branch_id: &str,
    ) -> Result<(OpenProjection, u64, bool)> {
        pack.verify()?;
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let tx = conn
            .transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        preflight_registry_access(&tx, false)?;
        verify_schema_version(&tx)?;
        verify_existing_identity(&tx, &pack.world_id, branch_id, &pack.digest)?;
        let projection = read_projection(&tx)?;
        let epoch = crate::parse_counter(&meta_value(&tx, "run_epoch")?)?;
        let paused =
            parse_bool_meta(&optional_meta_value(&tx, "paused")?.unwrap_or_else(|| "0".into()))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok((projection, epoch, paused))
    }

    /// Observe an existing history without initialization, migration, or recovery.
    pub(crate) fn read_replay_snapshot(
        path: impl AsRef<Path>,
        pack: &crate::WorldPackSnapshot,
        branch_id: &str,
    ) -> Result<OpenReplaySnapshot> {
        pack.verify()?;
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let tx = conn
            .transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let snapshot = read_replay_snapshot_from_conn(&tx, pack, branch_id)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(snapshot)
    }

    pub fn create_with_registry(
        path: impl AsRef<Path>,
        pack: &crate::WorldPackSnapshot,
        branch_id: &str,
        registry_path: impl AsRef<Path>,
        writer_lease_id: &str,
    ) -> Result<Self> {
        if branch_id.is_empty() || writer_lease_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        pack.verify()?;
        let target_path = path.as_ref().to_path_buf();
        let registry = crate::open_registry::ExternalBranchRegistry::open(registry_path.as_ref())?;
        let fence = registry.acquire_writer_fence(writer_lease_id, &target_path, &pack.digest)?;
        let conn = Connection::open(&target_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut store = Self::initialize(
            conn,
            &pack.world_id,
            branch_id,
            &pack.digest,
            pack,
            true,
            false,
        )?;
        store.registry_path = Some(registry_path.as_ref().to_path_buf());
        store.writer_lease_id = Some(writer_lease_id.into());
        store.target_path = Some(target_path);
        store
            .conn
            .execute(
                "INSERT OR REPLACE INTO open_v1_meta(key,value) VALUES ('registry_managed','1')",
                [],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fence.release()?;
        Ok(store)
    }

    fn initialize(
        mut conn: Connection,
        world_id: &str,
        branch_id: &str,
        pack_digest: &str,
        pack: &crate::WorldPackSnapshot,
        allow_registry_managed: bool,
        existing_only: bool,
    ) -> Result<Self> {
        // Existing targets must pass the registry gate before any schema, column,
        // or metadata-default write can occur. A new empty connection has no
        // open_v1_meta table yet and is allowed to initialize below.
        let init = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        preflight_registry_access(&init, allow_registry_managed)?;
        if existing_only {
            // Check initialization on the same non-creating connection before
            // any schema maintenance; an empty file is not a valid save.
            verify_schema_version(&init)?;
        }
        init.execute_batch(OPEN_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        #[cfg(test)]
        genesis_recovery_tests::cut("schema");
        ensure_pending_candidate_column(&init)?;
        ensure_pending_context_column(&init)?;
        let existing_schema: Option<String> = init
            .query_row(
                "SELECT value FROM open_v1_meta WHERE key='schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(existing_schema) = existing_schema {
            if existing_schema != crate::open_wire::OPEN_SCHEMA_VERSION {
                return Err(Error::new("UNSUPPORTED_VERSION"));
            }
            ensure_control_meta(&init, allow_registry_managed)?;
            verify_existing_identity(&init, world_id, branch_id, pack_digest)?;
            let mut initial_projection = read_initial_projection(&init)?;
            ensure_lineage_meta(&init, &initial_projection)?;
            let anchor = read_lineage_anchor(&init, initial_projection, false)?;
            initial_projection = anchor.initial_projection.clone();
            verify_replayed_projection(&init, &anchor)?;
            let run_epoch = crate::parse_counter(&meta_value(&init, "run_epoch")?)?;
            let writer_generation = crate::parse_counter(&meta_value(&init, "writer_generation")?)?;
            let paused = parse_bool_meta(&meta_value(&init, "paused")?)?;
            let registry_managed = parse_bool_meta(&meta_value(&init, "registry_managed")?)?;
            if registry_managed && !allow_registry_managed {
                return Err(Error::new("REGISTRY_REQUIRED"));
            }
            ensure_job_high_water(&init)?;
            init.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(Self {
                conn,
                initial_projection,
                run_epoch,
                writer_generation,
                paused,
                fault: None,
                registry_path: None,
                writer_lease_id: None,
                target_path: None,
                pending_research_commit: None,
                pending_action_intent: None,
                pending_trusted_mock_scenario: false,
                action_world: action_evaluation::action_world_semantics(pack),
            });
        }
        if existing_only {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let projection = OpenProjection::new(world_id, branch_id, pack_digest);
        let json = serde_json::to_string(&projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let digest = projection.semantic_digest()?;
        init.execute(
            "INSERT OR REPLACE INTO open_v1_projections (id,json,state_digest) VALUES (0,?1,?2)",
            params![json, digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for (key, value) in [
            (
                "schema_version",
                crate::open_wire::OPEN_SCHEMA_VERSION.to_string(),
            ),
            ("world_id", world_id.to_string()),
            ("branch_id", branch_id.to_string()),
            ("pack_digest", pack_digest.to_string()),
            ("run_epoch", "1".into()),
            ("writer_generation", "1".into()),
            ("paused", "0".into()),
            (
                "registry_managed",
                if allow_registry_managed { "1" } else { "0" }.into(),
            ),
            ("job_high_water", "0".into()),
            ("lineage_head_seq", "0".into()),
            ("lineage_head_digest", "genesis".into()),
            (
                "lineage_schema_version",
                crate::open_wire::OPEN_SCHEMA_VERSION.to_string(),
            ),
            ("lineage_reducer_version", OPEN_REDUCER_VERSION.to_string()),
            ("lineage_source_digest", "".into()),
            (
                "initial_projection",
                serde_json::to_string(&projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            ),
        ] {
            init.execute(
                "INSERT OR REPLACE INTO open_v1_meta (key,value) VALUES (?1,?2)",
                params![key, value],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            #[cfg(test)]
            genesis_recovery_tests::cut(key);
        }
        init.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(Self {
            conn,
            initial_projection: projection,
            run_epoch: 1,
            writer_generation: 1,
            paused: false,
            fault: None,
            registry_path: None,
            writer_lease_id: None,
            target_path: None,
            pending_research_commit: None,
            pending_action_intent: None,
            pending_trusted_mock_scenario: false,
            action_world: action_evaluation::action_world_semantics(pack),
        })
    }

    pub(crate) fn persist_legacy_anchor(
        path: impl AsRef<Path>,
        anchor: &LegacyAnchor,
    ) -> Result<()> {
        let mut conn = Connection::open(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let initial = &anchor.initial_projection;
        if initial.seq != anchor.head_seq || initial.head_digest != anchor.head_digest {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let initial_json =
            serde_json::to_string(initial).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let initial_digest = initial.semantic_digest()?;
        let event_count: i64 = tx
            .query_row("SELECT COUNT(*) FROM open_v1_events", [], |row| row.get(0))
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if event_count != 0 {
            return Err(Error::new("CORRUPT_STATE"));
        }
        tx.execute(
            "UPDATE open_v1_projections SET json=?1,state_digest=?2 WHERE id=0",
            params![initial_json, initial_digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for (key, value) in [
            ("lineage_head_seq", anchor.head_seq.to_string()),
            ("lineage_head_digest", anchor.head_digest.clone()),
            ("lineage_schema_version", anchor.schema_version.clone()),
            ("lineage_reducer_version", anchor.reducer_version.clone()),
            ("lineage_source_digest", anchor.head_digest.clone()),
            ("initial_projection", initial_json),
        ] {
            tx.execute(
                "INSERT OR REPLACE INTO open_v1_meta(key,value) VALUES (?1,?2)",
                params![key, value],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn persist_branch_origin(
        path: impl AsRef<Path>,
        origin: &serde_json::Value,
    ) -> Result<()> {
        let conn = Connection::open(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let origin_json =
            serde_json::to_string(origin).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        conn.execute(
            "INSERT OR REPLACE INTO open_v1_meta(key,value) VALUES ('branch_origin',?1)",
            [origin_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn set_fault(&mut self, fault: Option<OpenFaultPoint>) {
        self.fault = fault;
    }
    pub(crate) fn set_pending_research_commit(&mut self, request: Option<ResearchCommitRequest>) {
        self.pending_research_commit = request;
    }

    pub(crate) fn set_pending_action_intent(&mut self, intent: Option<ActionIntent>) {
        self.pending_action_intent = intent;
    }

    pub(crate) fn set_pending_trusted_mock_scenario(&mut self, trusted: bool) {
        self.pending_trusted_mock_scenario = trusted;
    }
    pub fn run_epoch(&self) -> u64 {
        self.run_epoch
    }
    pub fn writer_generation(&self) -> u64 {
        self.writer_generation
    }
    pub fn is_paused(&self) -> Result<bool> {
        parse_bool_meta(&meta_value(&self.conn, "paused")?)
    }
    pub fn advance_epoch(&mut self) -> Result<()> {
        let paused = self.is_paused()?;
        self.set_paused(paused)
    }
    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        self.set_paused_internal(paused, false)
    }

    pub(crate) fn set_paused_with_control_audit(&mut self, paused: bool) -> Result<()> {
        self.set_paused_internal(paused, true)
    }

    fn set_paused_internal(&mut self, paused: bool, audit: bool) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let current_epoch = crate::parse_counter(&meta_value_tx(&tx, "run_epoch")?)?;
        let next_epoch = current_epoch
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        tx.execute(
            "INSERT OR REPLACE INTO open_v1_meta (key,value) VALUES ('run_epoch',?1),('paused',?2)",
            params![next_epoch.to_string(), if paused { "1" } else { "0" }],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        // The lifecycle bit, epoch and its audit are one durable effect.
        // A failed audit must not leave an unaudited control transition.
        if audit {
            let (operation, outcome) = if paused {
                ("pause", "PAUSED")
            } else {
                ("reopen", "REOPENED")
            };
            let id = format!("audit-control-{operation}-{next_epoch}");
            let payload = serde_json::json!({
                "outcome_code": outcome,
                "run_epoch": next_epoch,
            });
            tx.execute(
                "INSERT INTO open_v1_audit (id,json) VALUES (?1,?2)",
                params![id, payload.to_string()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.run_epoch = next_epoch;
        self.paused = paused;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }
    pub fn head_seq(&self) -> Result<u64> {
        Ok(self.projection()?.seq)
    }

    pub(crate) fn branch_origin(&self) -> Result<Option<serde_json::Value>> {
        read_branch_origin(&self.conn)
    }

    pub fn allocate_job_id(&mut self) -> Result<String> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let current: String = tx
            .query_row(
                "SELECT value FROM open_v1_meta WHERE key='job_high_water'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if parse_bool_meta(&meta_value_tx(&tx, "paused")?)? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let current = crate::parse_counter(&current)?;
        let next = current
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        tx.execute(
            "UPDATE open_v1_meta SET value=?1 WHERE key='job_high_water'",
            params![next.to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(format!("open-job-{next}"))
    }

    pub fn projection(&self) -> Result<OpenProjection> {
        let json: String = self
            .conn
            .query_row(
                "SELECT json FROM open_v1_projections WHERE id=0",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let value = crate::wire::parse_json_persisted(json.as_bytes())?;
        serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
    }

    /// Return the immutable lineage anchor used to replay this branch.  A
    /// product fork uses it to rehydrate receipt-backed common history while
    /// keeping the child branch's new events separate.
    pub(crate) fn initial_projection(&self) -> OpenProjection {
        self.initial_projection.clone()
    }

    pub fn events(&self) -> Result<Vec<OpenAcceptedEvent>> {
        read_events(&self.conn)
    }

    pub fn receipt_count(&self) -> Result<u64> {
        self.count("open_v1_visibility")
    }
    pub fn outbox_count(&self) -> Result<u64> {
        self.count("open_v1_outbox")
    }
    pub fn research_record_count(&self) -> Result<u64> {
        self.count("open_v1_research_records")
    }
    pub fn mind_update_count(&self) -> Result<u64> {
        self.count("open_v1_mind_updates")
    }

    /// Append a receipt-backed product experience without touching the
    /// actor's durable structured mind.  Experience is deliberately a
    /// separate append-only stream: a failed MindInterpreter call can never
    /// replace beliefs, relationships, goals, strategy, or personality.
    pub fn append_experience_memory(
        &self,
        memory_id: &str,
        actor_id: &str,
        event_id: Option<&str>,
        event_digest: Option<&str>,
        source_receipt_refs: &[String],
        content: &serde_json::Value,
    ) -> Result<()> {
        if memory_id.is_empty()
            || memory_id.len() > 256
            || actor_id.is_empty()
            || actor_id.len() > 256
            || source_receipt_refs.len() > 32
            || source_receipt_refs
                .iter()
                .any(|reference| reference.is_empty())
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let json = serde_json::to_string(content).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let content_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(json.as_bytes()))
        );
        let refs_json = serde_json::to_string(source_receipt_refs)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT actor_id,content_digest FROM open_v1_experience_memories WHERE memory_id=?1",
                [memory_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some((existing_actor, existing_digest)) = existing {
            if existing_actor != actor_id || existing_digest != content_digest {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(fence) = fence {
                fence.release()?;
            }
            return Ok(());
        }
        tx.execute(
            "INSERT INTO open_v1_experience_memories(memory_id,actor_id,event_id,event_digest,source_receipt_refs_json,content_digest,json) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                memory_id,
                actor_id,
                event_id,
                event_digest,
                refs_json,
                content_digest,
                json
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    /// Return the newest actor-private experience records.  The JSON payload
    /// is already host-built and is never merged into the stable mind state.
    pub fn experience_memories(
        &self,
        actor_id: &str,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>> {
        if actor_id.is_empty() || limit == 0 || limit > 128 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let mut statement = self
            .conn
            .prepare(
                "SELECT json FROM open_v1_experience_memories WHERE actor_id=?1 ORDER BY rowid DESC LIMIT ?2",
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map(params![actor_id, limit as i64], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut values = Vec::new();
        for row in rows {
            let json = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
            values.push(crate::wire::parse_json_persisted(json.as_bytes())?);
        }
        values.reverse();
        Ok(values)
    }

    pub fn action_intent_count(&self) -> Result<u64> {
        self.count("open_v1_action_intents")
    }

    pub fn action_intent_execution(&self, intent_id: &str) -> Result<Option<serde_json::Value>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM open_v1_action_intents WHERE intent_id=?1",
                [intent_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        json.map(|value| {
            crate::wire::parse_json_persisted(value.as_bytes())
                .map_err(|_| Error::new("CORRUPT_STATE"))
        })
        .transpose()
    }

    pub fn typed_lock_view(&self, lock_id: &str) -> Result<Option<serde_json::Value>> {
        if lock_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let projection = self.projection()?;
        Ok(
            action_evaluation::lock_state(&projection, &self.action_world, lock_id).map(
                |lock_state| {
                    serde_json::json!({
                        "lock_id": lock_id,
                        "lock_state": lock_state,
                        "visibility": "public",
                        "source": "persisted_core_typed_state"
                    })
                },
            ),
        )
    }

    pub fn append_audit(&self, audit_id: &str, payload: &serde_json::Value) -> Result<()> {
        let fence = self.writer_fence()?;
        let json = serde_json::to_string(payload).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        self.conn
            .execute(
                "INSERT INTO open_v1_audit (id,json) VALUES (?1,?2)",
                params![audit_id, json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn commit_trusted_read_only_proof(
        &mut self,
        pack: &crate::WorldPackSnapshot,
        branch_id: &str,
        binding: &TrustedJobBinding,
        envelope: &HostContextEnvelopeV1,
    ) -> Result<TrustedReadOnlyResult> {
        // The final dependency revalidation and proof audit share one
        // SQLite IMMEDIATE transaction.  A concurrent writer therefore cannot
        // advance the authoritative projection between the proof and its
        // durable audit record.
        let fence = self.writer_fence()?;
        let outcome = (|| {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if parse_bool_meta(&meta_value_tx(&tx, "paused")?)? {
                return Err(Error::new("WRITER_NOT_ACTIVE"));
            }
            let authoritative_epoch = crate::parse_counter(&meta_value_tx(&tx, "run_epoch")?)?;
            let authoritative_generation =
                crate::parse_counter(&meta_value_tx(&tx, "writer_generation")?)?;
            if binding.run_epoch != authoritative_epoch
                || binding.writer_generation != authoritative_generation
            {
                return Err(Error::new("STALE_EPOCH"));
            }
            if binding.world_id != pack.world_id || binding.branch_id != branch_id {
                return Err(Error::new("STALE_READ_SET"));
            }
            let projection_json: String = tx
                .query_row(
                    "SELECT json FROM open_v1_projections WHERE id=0",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            let projection_value = crate::wire::parse_json_persisted(projection_json.as_bytes())?;
            let projection: OpenProjection = serde_json::from_value(projection_value)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            let result =
                DependencyCertificate::derive_read_only(binding, pack, &projection, envelope)?;
            let audit_id = format!("audit-{}-trusted-read-only-proof-safe", binding.job_id);
            let audit_json = serde_json::to_string(&serde_json::json!({
                "outcome_code": "TRUSTED_READ_ONLY_PROOF_SAFE",
                "result_semantics": result.semantics(),
                "job_completion": result.completes_job(),
                "dispatch_effect": "none",
                "a3_settlement_effect": "none",
                "acceptance": result.acceptance(),
                "protocol_version": result.protocol_version,
                "job_id": result.job_id,
                "branch_id": result.branch_id,
                "run_epoch": result.run_epoch,
                "writer_generation": result.writer_generation,
                "base_head": result.base_head,
                "binding_digest": result.binding_digest,
                "context_digest": result.context_digest,
                "certificate_digest": result.certificate.digest(),
                "read_keys": result.certificate.read_keys(),
                "write_keys": result.certificate.write_keys(),
            }))
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let existing: Option<String> = tx
                .query_row(
                    "SELECT json FROM open_v1_audit WHERE id=?1",
                    [&audit_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(existing) = existing {
                if existing != audit_json {
                    return Err(Error::new("IDEMPOTENCY_MISMATCH"));
                }
            } else {
                tx.execute(
                    "INSERT INTO open_v1_audit (id,json) VALUES (?1,?2)",
                    params![audit_id, audit_json],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            Ok(result)
        })();
        if let Some(fence) = fence {
            fence.release()?;
        }
        outcome
    }

    pub fn append_narration(&self, record_id: &str, payload: &serde_json::Value) -> Result<()> {
        let fence = self.writer_fence()?;
        let json = serde_json::to_string(payload).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        self.conn
            .execute(
                "INSERT INTO open_v1_narration (id,json) VALUES (?1,?2)",
                params![record_id, json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn audit_count(&self) -> Result<u64> {
        self.count("open_v1_audit")
    }

    pub fn narration_count(&self) -> Result<u64> {
        self.count("open_v1_narration")
    }

    pub fn persist_pending_job(&self, job: &OpenJobRecord) -> Result<()> {
        let fence = self.writer_fence()?;
        let binding_json =
            serde_json::to_string(&job.binding).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let context_envelope_json = job
            .context_envelope
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if parse_bool_meta(&meta_value_tx(&tx, "paused")?)? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        tx.execute(
                "INSERT OR REPLACE INTO open_v1_pending_jobs(job_id,binding_json,request_digest,status,attempt_no,candidate_raw,context_envelope_json) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![job.job_id, binding_json, job.request_digest, job.status, job.rejudge_count.to_string(), job.candidate_raw, context_envelope_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn pending_jobs(&self) -> Result<Vec<OpenJobRecord>> {
        let mut statement = self
            .conn
            .prepare("SELECT job_id,binding_json,request_digest,status,attempt_no,candidate_raw,context_envelope_json FROM open_v1_pending_jobs ORDER BY job_id")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<Vec<u8>>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut jobs = Vec::new();
        for row in rows {
            let (
                job_id,
                binding_json,
                request_digest,
                status,
                attempt_no,
                candidate_raw,
                context_envelope_json,
            ) = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
            let value = crate::wire::parse_json_strict(binding_json.as_bytes())?;
            let binding = serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?;
            let context_envelope = context_envelope_json
                .map(|json| crate::wire::parse_json_strict(json.as_bytes()))
                .transpose()?
                .map(|value| {
                    serde_json::from_value::<HostContextEnvelopeV1>(value)
                        .map_err(|_| Error::new("CORRUPT_STATE"))
                })
                .transpose()?;
            jobs.push(OpenJobRecord {
                job_id,
                binding,
                request_digest,
                status,
                rejudge_count: crate::parse_counter(&attempt_no)?,
                candidate_raw,
                context_envelope,
            });
        }
        Ok(jobs)
    }

    pub fn trusted_batch_enabled(&self) -> Result<bool> {
        let value: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM open_v1_meta WHERE key='trusted_protocol_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(value.as_deref() == Some(OPEN_TRUSTED_BATCH_VERSION))
    }

    pub fn enable_trusted_batch(&mut self) -> Result<()> {
        if self.target_path.is_some() && self.registry_path.is_none() {
            return Err(Error::new("REGISTRY_REQUIRED"));
        }
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute_batch(TRUSTED_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT value FROM open_v1_meta WHERE key='trusted_protocol_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if existing
            .as_deref()
            .is_some_and(|version| version != OPEN_TRUSTED_BATCH_VERSION)
        {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        tx.execute(
            "INSERT OR REPLACE INTO open_v1_meta(key,value) VALUES ('trusted_protocol_version',?1)",
            [OPEN_TRUSTED_BATCH_VERSION],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn begin_trusted_dispatch(
        &mut self,
        draft: &TrustedDispatchSetDraft,
    ) -> Result<TrustedDispatchSetDraft> {
        if !self.trusted_batch_enabled()? {
            return Err(Error::new("TRUSTED_MODE_REQUIRED"));
        }
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT dispatch_set_id,state FROM open_v2_dispatch_sets
                 WHERE world_id=?1 AND branch_id=?2 AND run_epoch=?3 AND writer_generation=?4
                   AND base_head=?5 AND sim_tick_ms=?6",
                params![
                    draft.world_id,
                    draft.branch_id,
                    draft.run_epoch.to_string(),
                    draft.writer_generation.to_string(),
                    draft.base_head.to_string(),
                    draft.sim_tick_ms.to_string()
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some((existing_id, state)) = existing {
            if existing_id == draft.dispatch_set_id && state == "DRAFT" {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                if let Some(fence) = fence {
                    fence.release()?;
                }
                return Ok(draft.clone());
            }
            return Err(Error::new("FRONTIER_CLOSED"));
        }
        tx.execute(
            "INSERT INTO open_v2_dispatch_sets(
                dispatch_set_id,group_id,world_id,branch_id,run_epoch,writer_generation,
                base_head,sim_tick_ms,pack_digest,protocol_version,members_json,
                binding_digests_json,ordered_job_ids_json,order_meta_json,state,seal_digest
             ) VALUES (?1,?1,?2,?3,?4,?5,?6,?7,?8,?9,'[]','[]','[]','{}','DRAFT','')",
            params![
                draft.dispatch_set_id,
                draft.world_id,
                draft.branch_id,
                draft.run_epoch.to_string(),
                draft.writer_generation.to_string(),
                draft.base_head.to_string(),
                draft.sim_tick_ms.to_string(),
                draft.pack_digest,
                draft.protocol_version,
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(draft.clone())
    }

    pub fn register_trusted_job(&mut self, dispatch_set_id: &str, job_id: &str) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some((state, world_id, branch_id, run_epoch, writer_generation, base_head, pack_digest, members_json, binding_digests_json)) = tx
            .query_row(
                "SELECT state,world_id,branch_id,run_epoch,writer_generation,base_head,pack_digest,members_json,binding_digests_json
                 FROM open_v2_dispatch_sets WHERE dispatch_set_id=?1",
                [dispatch_set_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?, row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, String>(8)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        if state != "DRAFT" {
            return Err(Error::new("FRONTIER_CLOSED"));
        }
        let binding_json: String = tx
            .query_row(
                "SELECT binding_json FROM open_v1_pending_jobs WHERE job_id=?1",
                [job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let binding_value = crate::wire::parse_json_strict(binding_json.as_bytes())?;
        let binding: TrustedJobBinding =
            serde_json::from_value(binding_value).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if binding.world_id != world_id
            || binding.branch_id != branch_id
            || binding.run_epoch.to_string() != run_epoch
            || binding.writer_generation.to_string() != writer_generation
            || binding.base_head.to_string() != base_head
            || binding.world_pack_digest != pack_digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let mut members = parse_members(&members_json)?;
        let mut binding_digests: Vec<String> =
            serde_json::from_str(&binding_digests_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let binding_digest = binding.digest()?;
        let all_sets: Vec<(String, String)> = tx
            .prepare("SELECT dispatch_set_id,members_json FROM open_v2_dispatch_sets")
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for (other_id, other_members_json) in all_sets {
            if other_id != dispatch_set_id
                && parse_members(&other_members_json)?
                    .iter()
                    .any(|id| id == job_id)
            {
                return Err(Error::new("FRONTIER_CLOSED"));
            }
        }
        if let Some(index) = members.iter().position(|member| member == job_id) {
            if binding_digests.get(index) != Some(&binding_digest) {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
        } else {
            members.push(job_id.into());
            binding_digests.push(binding_digest);
            let mut pairs: Vec<_> = members.into_iter().zip(binding_digests).collect();
            pairs.sort_by(|left, right| left.0.cmp(&right.0));
            members = pairs.iter().map(|(id, _)| id.clone()).collect();
            binding_digests = pairs.into_iter().map(|(_, digest)| digest).collect();
            tx.execute(
                "UPDATE open_v2_dispatch_sets SET members_json=?2,binding_digests_json=?3 WHERE dispatch_set_id=?1",
                params![dispatch_set_id, serde_json::to_string(&members).map_err(|_| Error::new("SERIALIZE_ERROR"))?, serde_json::to_string(&binding_digests).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn seal_trusted_dispatch(
        &mut self,
        dispatch_set_id: &str,
    ) -> Result<TrustedDispatchSetSeal> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some((state, world_id, branch_id, run_epoch, writer_generation, base_head, sim_tick_ms, pack_digest, protocol_version, members_json, binding_digests_json, ordered_json, seal_digest)) = tx
            .query_row(
                "SELECT state,world_id,branch_id,run_epoch,writer_generation,base_head,sim_tick_ms,pack_digest,protocol_version,members_json,binding_digests_json,ordered_job_ids_json,seal_digest
                 FROM open_v2_dispatch_sets WHERE dispatch_set_id=?1",
                [dispatch_set_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?, row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, String>(8)?, row.get::<_, String>(9)?, row.get::<_, String>(10)?, row.get::<_, String>(11)?, row.get::<_, String>(12)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        let members = parse_members(&members_json)?;
        if members.is_empty() {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let binding_digests: Vec<String> =
            serde_json::from_str(&binding_digests_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if binding_digests.len() != members.len() {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if state == "SEALED" || state == "SETTLING" || state == "CLOSED" {
            let ordered_job_ids: Vec<String> =
                serde_json::from_str(&ordered_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
            let seal = TrustedDispatchSetSeal {
                dispatch_set_id: dispatch_set_id.into(),
                group_id: seal_digest.clone(),
                members,
                ordered_job_ids,
                seal_digest,
                sim_tick_ms: crate::parse_counter(&sim_tick_ms)?,
                protocol_version,
            };
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(fence) = fence {
                fence.release()?;
            }
            return Ok(seal);
        }
        if state != "DRAFT" {
            return Err(Error::new("FRONTIER_CLOSED"));
        }
        let key = serde_json::json!({
            "protocol_version": protocol_version,
            "world_id": world_id,
            "branch_id": branch_id,
            "run_epoch": run_epoch,
            "writer_generation": writer_generation,
            "base_head": base_head,
            "sim_tick_ms": sim_tick_ms,
            "pack_digest": pack_digest,
            "members": members,
            "binding_digests": binding_digests,
        });
        let group_id = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&key)?))
        );
        let (ordered_job_ids, order_meta) = trusted_order(&tx, &members, &group_id)?;
        tx.execute(
            "UPDATE open_v2_dispatch_sets SET group_id=?2,ordered_job_ids_json=?3,order_meta_json=?4,state='SEALED',seal_digest=?2 WHERE dispatch_set_id=?1",
            params![dispatch_set_id, group_id, serde_json::to_string(&ordered_job_ids).map_err(|_| Error::new("SERIALIZE_ERROR"))?, serde_json::to_string(&order_meta).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(TrustedDispatchSetSeal {
            dispatch_set_id: dispatch_set_id.into(),
            group_id: group_id.clone(),
            members: serde_json::from_str(&members_json)
                .map_err(|_| Error::new("CORRUPT_STATE"))?,
            ordered_job_ids,
            seal_digest: group_id,
            sim_tick_ms: crate::parse_counter(&sim_tick_ms)?,
            protocol_version,
        })
    }

    pub(crate) fn trusted_dispatch(
        &self,
        dispatch_set_id: &str,
    ) -> Result<Option<TrustedDispatchRecord>> {
        self.conn
            .query_row(
                "SELECT state,group_id,world_id,branch_id,run_epoch,writer_generation,base_head,sim_tick_ms,pack_digest,protocol_version,members_json,ordered_job_ids_json,seal_digest
                 FROM open_v2_dispatch_sets WHERE dispatch_set_id=?1",
                [dispatch_set_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?, row.get::<_, String>(10)?, row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .map(|(state, group_id, world_id, branch_id, run_epoch, writer_generation, base_head, sim_tick_ms, pack_digest, protocol_version, members_json, ordered_json, seal_digest)| {
                Ok(TrustedDispatchRecord {
                    seal: TrustedDispatchSetSeal {
                        dispatch_set_id: dispatch_set_id.into(),
                        group_id,
                        members: parse_members(&members_json)?,
                        ordered_job_ids: serde_json::from_str(&ordered_json).map_err(|_| Error::new("CORRUPT_STATE"))?,
                        seal_digest,
                        sim_tick_ms: crate::parse_counter(&sim_tick_ms)?,
                        protocol_version,
                    },
                    world_id,
                    branch_id,
                    run_epoch: crate::parse_counter(&run_epoch)?,
                    writer_generation: crate::parse_counter(&writer_generation)?,
                    base_head: crate::parse_counter(&base_head)?,
                    pack_digest,
                    state,
                })
            })
            .transpose()
    }

    pub(crate) fn trusted_dispatch_for_job(
        &self,
        job_id: &str,
    ) -> Result<Option<TrustedDispatchRecord>> {
        let mut statement = self
            .conn
            .prepare("SELECT dispatch_set_id,members_json FROM open_v2_dispatch_sets")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for row in rows {
            let (dispatch_set_id, members_json) = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
            if parse_members(&members_json)?
                .iter()
                .any(|member| member == job_id)
            {
                return self.trusted_dispatch(&dispatch_set_id);
            }
        }
        Ok(None)
    }

    pub(crate) fn persist_trusted_candidate(
        &mut self,
        candidate: &TrustedCandidateRecord,
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some((existing_dispatch, existing_attempt, existing_digest, existing_rejudge_count)) = tx
            .query_row(
                "SELECT dispatch_set_id,attempt_id,proposal_digest,rejudge_count FROM open_v2_candidates WHERE job_id=?1",
                [candidate.job_id.as_str()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        {
            if existing_dispatch != candidate.dispatch_set_id
                || existing_digest != candidate.proposal_digest
                || candidate.rejudge_count < crate::parse_counter(&existing_rejudge_count)?
                || (candidate.rejudge_count == crate::parse_counter(&existing_rejudge_count)?
                    && existing_attempt != candidate.attempt_id)
            {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
        }
        let certificate_json = candidate
            .certificate
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT OR REPLACE INTO open_v2_candidates(job_id,dispatch_set_id,actor_id,attempt_id,proposal_digest,raw,certificate_json,status,rejudge_count)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                candidate.job_id,
                candidate.dispatch_set_id,
                candidate.actor_id,
                candidate.attempt_id,
                candidate.proposal_digest,
                candidate.raw,
                certificate_json,
                candidate.status,
                candidate.rejudge_count.to_string()
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn trusted_candidates(
        &self,
        dispatch_set_id: &str,
    ) -> Result<Vec<TrustedCandidateRecord>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT job_id,dispatch_set_id,actor_id,attempt_id,proposal_digest,raw,certificate_json,status,rejudge_count
                 FROM open_v2_candidates WHERE dispatch_set_id=?1 ORDER BY job_id",
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([dispatch_set_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<Vec<u8>>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut candidates = Vec::new();
        for row in rows {
            let (
                job_id,
                dispatch_set_id,
                actor_id,
                attempt_id,
                proposal_digest,
                raw,
                certificate_json,
                status,
                rejudge_count,
            ) = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
            let certificate = certificate_json
                .map(|json| serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")))
                .transpose()?;
            candidates.push(TrustedCandidateRecord {
                job_id,
                dispatch_set_id,
                actor_id,
                attempt_id,
                proposal_digest,
                raw,
                certificate,
                status,
                rejudge_count: crate::parse_counter(&rejudge_count)?,
            });
        }
        Ok(candidates)
    }

    pub(crate) fn prepare_trusted_settlement(
        &mut self,
        dispatch_set_id: &str,
        ordered_job_ids: &[String],
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let ordered_json =
            serde_json::to_string(ordered_job_ids).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        if let Some(existing) = tx
            .query_row(
                "SELECT ordered_job_ids_json FROM open_v2_settlement_journal WHERE dispatch_set_id=?1",
                [dispatch_set_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        {
            if existing != ordered_json {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
        } else {
            tx.execute(
                "INSERT INTO open_v2_settlement_journal(dispatch_set_id,ordered_job_ids_json,state,position) VALUES (?1,?2,'PREPARED','0')",
                params![dispatch_set_id, ordered_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.execute(
            "UPDATE open_v2_dispatch_sets SET state='SETTLING' WHERE dispatch_set_id=?1 AND state='SEALED'",
            [dispatch_set_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn mark_trusted_rejudge(
        &mut self,
        dispatch_set_id: &str,
        job_id: &str,
        rejudge_count: u64,
        attempt_id: &str,
        reason: &str,
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let changed = tx
            .execute(
                "UPDATE open_v2_candidates SET status='REJUDGING',attempt_id=?3,rejudge_count=?4 WHERE dispatch_set_id=?1 AND job_id=?2",
                params![dispatch_set_id, job_id, attempt_id, rejudge_count.to_string()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.execute(
            "UPDATE open_v1_pending_jobs SET status='rejudging',attempt_no=?2 WHERE job_id=?1",
            params![job_id, rejudge_count.to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let audit = serde_json::to_string(&serde_json::json!({
            "outcome_code": "S206_REJUDGE",
            "job_id": job_id,
            "dispatch_set_id": dispatch_set_id,
            "rejudge_count": rejudge_count,
            "reason": reason,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT OR IGNORE INTO open_v1_audit(id,json) VALUES (?1,?2)",
            params![
                format!("audit-{job_id}-trusted-rejudge-{rejudge_count}"),
                audit
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn reject_trusted_candidate(
        &mut self,
        dispatch_set_id: &str,
        job_id: &str,
        code: &str,
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_v2_candidates SET status='REJECTED' WHERE dispatch_set_id=?1 AND job_id=?2",
            params![dispatch_set_id, job_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_v1_pending_jobs SET status='rejected' WHERE job_id=?1",
            [job_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let audit = serde_json::to_string(&serde_json::json!({
            "outcome_code": code,
            "job_id": job_id,
            "dispatch_set_id": dispatch_set_id,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT OR IGNORE INTO open_v1_audit(id,json) VALUES (?1,?2)",
            params![format!("audit-{job_id}-trusted-{code}"), audit],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn record_trusted_terminal(
        &mut self,
        candidate: &TrustedCandidateRecord,
        outcome_code: &str,
    ) -> Result<()> {
        let dispatch_set_id = candidate.dispatch_set_id.as_str();
        let job_id = candidate.job_id.as_str();
        let attempt_id = candidate.attempt_id.as_str();
        let rejudge_count = candidate.rejudge_count;
        let status = candidate.status.as_str();
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT dispatch_set_id,status FROM open_v2_candidates WHERE job_id=?1",
                [job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some((existing_dispatch, existing_status)) = existing {
            if existing_dispatch != dispatch_set_id {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            if existing_status == "ACCEPTED" {
                return Err(Error::new("FRONTIER_CLOSED"));
            }
            tx.execute(
                "UPDATE open_v2_candidates SET status=?3,attempt_id=?4,rejudge_count=?5 WHERE dispatch_set_id=?1 AND job_id=?2",
                params![dispatch_set_id, job_id, status, attempt_id, rejudge_count.to_string()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        } else {
            tx.execute(
                "INSERT INTO open_v2_candidates(job_id,dispatch_set_id,actor_id,attempt_id,proposal_digest,raw,certificate_json,status,rejudge_count)
                 VALUES (?1,?2,?3,?4,?5,NULL,NULL,?6,?7)",
                params![
                    job_id,
                    dispatch_set_id,
                    candidate.actor_id,
                    attempt_id,
                    candidate.proposal_digest,
                    status,
                    rejudge_count.to_string()
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        let pending_status = status.to_ascii_lowercase();
        let changed = tx
            .execute(
                "UPDATE open_v1_pending_jobs SET status=?2,attempt_no=?3 WHERE job_id=?1",
                params![job_id, pending_status, rejudge_count.to_string()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let audit = serde_json::to_string(&serde_json::json!({
            "outcome_code": outcome_code,
            "job_id": job_id,
            "dispatch_set_id": dispatch_set_id,
            "attempt_id": attempt_id,
            "rejudge_count": rejudge_count,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT OR IGNORE INTO open_v1_audit(id,json) VALUES (?1,?2)",
            params![format!("audit-{job_id}-trusted-{status}"), audit],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn commit_trusted_batch(
        &mut self,
        inputs: &[TrustedCommitInput],
    ) -> Result<Vec<AcceptedOpenEventRef>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let fence = self.writer_fence()?;
        let fault = self.fault;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if parse_bool_meta(&meta_value_tx(&tx, "paused")?)? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let authoritative_epoch = crate::parse_counter(&meta_value_tx(&tx, "run_epoch")?)?;
        let authoritative_generation =
            crate::parse_counter(&meta_value_tx(&tx, "writer_generation")?)?;
        let mut events = Vec::new();
        for input in inputs {
            if input.certificate.global_unknown() {
                return Err(Error::new("GLOBAL_UNKNOWN"));
            }
            let current = read_projection(&tx)?;
            if input.binding.run_epoch != authoritative_epoch
                || input.binding.writer_generation != authoritative_generation
            {
                return Err(Error::new("STALE_EPOCH"));
            }
            if input.validated.base_head() > current.seq
                || input.certificate.base_head != input.validated.base_head()
            {
                return Err(Error::new("STALE_READ_SET"));
            }
            let expected_certificate = if let Some(envelope) = &input.context_envelope {
                envelope.verify_integrity()?;
                envelope.verify_binding(&input.binding)?;
                if envelope.global_unknown() {
                    return Err(Error::new("GLOBAL_UNKNOWN"));
                }
                DependencyCertificate::derive_with_context(&input.validated, &current, envelope)?
            } else {
                if input.validated.base_head() != current.seq {
                    return Err(Error::new("STALE_READ_SET"));
                }
                DependencyCertificate::derive(&input.validated, &current)?
            };
            if expected_certificate != input.certificate {
                return Err(Error::new("STALE_READ_SET"));
            }
            if input.validated.job_id() != input.binding.job_id
                || input.validated.attempt_id() != input.binding.attempt_id
                || input.validated.world_id() != input.binding.world_id
                || input.validated.branch_id() != input.binding.branch_id
                || input.validated.world_pack_digest() != input.binding.world_pack_digest
                || input.validated.base_head() != input.binding.base_head
                || input.validated.read_set_digest() != input.binding.read_set_digest
                || input.validated.role() != input.binding.role
                || input.validated.actor_id_or_none() != input.binding.actor_id_or_none.as_deref()
                || input.validated.allowed_source_refs()
                    != input.binding.allowed_source_refs.as_slice()
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            if let Some(existing) = tx
                .query_row(
                    "SELECT request_digest,event_id,event_digest,seq FROM open_v1_jobs WHERE idempotency_key=?1",
                    params![input.binding.idempotency_key],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?)),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
            {
                if existing.0 != input.validated.proposal_digest() {
                    return Err(Error::new("IDEMPOTENCY_MISMATCH"));
                }
                events.push(AcceptedOpenEventRef {
                    event_id: existing.1,
                    seq: crate::parse_counter(&existing.3)?,
                    event_digest: existing.2,
                    idempotent_replay: true,
                });
                continue;
            }
            let pending_command_digest: Option<String> = tx
                .query_row(
                    "SELECT request_digest FROM open_v1_pending_jobs WHERE job_id=?1",
                    params![input.binding.job_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if pending_command_digest.as_deref() != Some(input.command_digest.as_str()) {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            let event = commit_trusted_event_in_tx(
                &tx,
                &current,
                &input.validated,
                &input.binding,
                &input.command_digest,
                fault,
            )?;
            events.push(event);
        }
        let dispatch_set_id = inputs
            .first()
            .map(|input| input.dispatch_set_id.as_str())
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if inputs
            .iter()
            .any(|input| input.dispatch_set_id != dispatch_set_id)
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.execute(
            "UPDATE open_v2_settlement_journal SET state='COMMITTING',position=?2 WHERE dispatch_set_id=?1",
            params![dispatch_set_id, events.len().to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        check_fault(fault, OpenFaultPoint::AfterTrustedCommitBeforeFinalize)?;
        Ok(events)
    }

    /// Rebuild the deterministic post-state for one trusted candidate without
    /// writing it.  The runtime uses this to revalidate the next candidate
    /// against the state produced by the already-ordered prefix.  The actual
    /// event is still rebuilt inside `commit_trusted_batch` under one SQLite
    /// transaction, so this preview never becomes an acceptance side channel.
    pub(crate) fn preview_trusted_event(
        &self,
        current: &OpenProjection,
        validated: &ValidatedOpenChanges,
        binding: &TrustedJobBinding,
        command_digest: &str,
    ) -> Result<OpenProjection> {
        if binding.world_id != current.world_id
            || binding.branch_id != current.branch_id
            || binding.world_pack_digest != current.pack_digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let seq = current
            .seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let event_id = format!("open-event-{seq}");
        let mut resolved_refs: BTreeMap<String, String> = BTreeMap::new();
        let mut normalized = Vec::new();
        for change in validated.changes() {
            let mut refs = identifiers_for(change, seq);
            for (key, value) in &resolved_refs {
                if key.starts_with('$') {
                    refs.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
            for (key, value) in &refs {
                if key.starts_with('$') {
                    resolved_refs.insert(key.clone(), value.clone());
                }
            }
            let (op, data) = normalized_data(change, seq, change.op_key(), &refs)?;
            let stored_refs: BTreeMap<String, String> = refs
                .iter()
                .filter(|(key, _)| !key.starts_with('$'))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            resolved_refs.extend(stored_refs.clone());
            normalized.push(OpenAcceptedChange {
                op_key: change.op_key().into(),
                op,
                data,
                resolved_refs: stored_refs,
            });
        }
        let event_resolved_refs: BTreeMap<String, String> = resolved_refs
            .iter()
            .filter(|(key, _)| !key.starts_with('$'))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let mut event = OpenAcceptedEvent {
            schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
            event_id: event_id.clone(),
            world_id: current.world_id.clone(),
            branch_id: current.branch_id.clone(),
            seq,
            sim_time_ms: current.sim_time_ms,
            origin_kind: "open_text_trusted".into(),
            actor_ref_or_none: binding.actor_id_or_none.clone(),
            parent_refs: if current.seq == 0 && current.head_digest == "genesis" {
                Vec::new()
            } else {
                vec![current.head_digest.clone()]
            },
            job_ref: binding.job_id.clone(),
            attempt_ref: binding.attempt_id.clone(),
            origin_command_digest: command_digest.into(),
            pack_digest: binding.world_pack_digest.clone(),
            semantic_verdict_ref: format!("verdict-{}", binding.attempt_id),
            source_refs: validated.source_refs().to_vec(),
            reducer_version: current.reducer_for_append(&normalized).into(),
            normalized_changes: normalized,
            resolved_refs: event_resolved_refs,
            visibility_receipts: Vec::new(),
            visibility_receipt_observers: BTreeMap::new(),
            expected_pre_state_digest: current.semantic_digest()?,
            post_state_digest: String::new(),
            previous_event_digest: current.head_digest.clone(),
            event_digest: String::new(),
        };
        let observers = visibility_observers(&event)?;
        event.visibility_receipts = observers
            .iter()
            .enumerate()
            .map(|(index, _)| format!("receipt-{}-{}", event.event_id, index))
            .collect();
        event.visibility_receipt_observers = event
            .visibility_receipts
            .iter()
            .cloned()
            .zip(observers)
            .collect();
        let mut after = current.clone();
        if after.bound_fact_subjects.is_none() {
            let snapshot = self
                .conn
                .unchecked_transaction()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            apply_writer_event(&snapshot, &mut after, &event)?;
            snapshot.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        } else {
            apply_writer_event(&self.conn, &mut after, &event)?;
        }
        event.post_state_digest = after.semantic_digest()?;
        event.event_digest = event_digest(&event)?;
        after.head_digest = event.event_digest;
        Ok(after)
    }

    pub(crate) fn finalize_trusted_settlement(
        &mut self,
        dispatch_set_id: &str,
        accepted_job_ids: &[String],
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for job_id in accepted_job_ids {
            tx.execute(
                "UPDATE open_v2_candidates SET status='ACCEPTED' WHERE dispatch_set_id=?1 AND job_id=?2",
                params![dispatch_set_id, job_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.execute(
            "UPDATE open_v2_dispatch_sets SET state='CLOSED' WHERE dispatch_set_id=?1",
            [dispatch_set_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "DELETE FROM open_v2_settlement_journal WHERE dispatch_set_id=?1",
            [dispatch_set_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn lookup_idempotent(
        &self,
        idempotency_key: &str,
        proposal_digest: &str,
    ) -> Result<Option<AcceptedOpenEventRef>> {
        let existing = self
            .conn
            .query_row(
                "SELECT request_digest,event_id,event_digest,seq FROM open_v1_jobs WHERE idempotency_key=?1",
                [idempotency_key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some((request_digest, event_id, event_digest, seq)) = existing else {
            return Ok(None);
        };
        if request_digest != proposal_digest {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        Ok(Some(AcceptedOpenEventRef {
            event_id,
            seq: crate::parse_counter(&seq)?,
            event_digest,
            idempotent_replay: true,
        }))
    }

    pub fn update_pending_job(&self, job_id: &str, status: &str, attempt_no: u64) -> Result<()> {
        let fence = self.writer_fence()?;
        self.conn
            .execute(
                "UPDATE open_v1_pending_jobs SET status=?2,attempt_no=?3 WHERE job_id=?1",
                params![job_id, status, attempt_no.to_string()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn record_outcome(
        &self,
        job_id: &str,
        status: &str,
        attempt_no: u64,
        audit_id: &str,
        payload: &serde_json::Value,
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let json = serde_json::to_string(payload).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let changed = tx
            .execute(
                "UPDATE open_v1_pending_jobs SET status=?2,attempt_no=?3 WHERE job_id=?1",
                params![job_id, status, attempt_no.to_string()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.execute(
            "INSERT INTO open_v1_audit (id,json) VALUES (?1,?2)",
            params![audit_id, json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn ensure_candidate_group(
        &mut self,
        base_head: u64,
        run_epoch: u64,
        writer_generation: u64,
    ) -> Result<Vec<String>> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let group_id = candidate_group_id(base_head, run_epoch, writer_generation);
        if let Some((members_json, state)) = tx
            .query_row(
                "SELECT members_json,state FROM open_v1_candidate_groups WHERE group_id=?1",
                params![group_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        {
            let members = parse_members(&members_json)?;
            // An OPEN cohort that lost every member without a winner did not
            // advance the head. Reclaim its slot, not its immutable job audits.
            // Unknown/missing statuses and settlement journals must fail closed.
            let mut abandoned = state == "OPEN";
            for member in &members {
                let status: Option<String> = tx
                    .query_row(
                        "SELECT status FROM open_v1_pending_jobs WHERE job_id=?1",
                        [member],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                if !matches!(status.as_deref(), Some("rejected" | "clarified")) {
                    abandoned = false;
                    break;
                }
            }
            if abandoned {
                let removed=tx.execute("DELETE FROM open_v1_candidate_groups WHERE group_id=?1 AND state='OPEN' AND NOT EXISTS (SELECT 1 FROM open_v1_settlement_journal WHERE group_id=?1)",[&group_id])
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                if removed != 1 {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            } else {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                if let Some(fence) = fence {
                    fence.release()?;
                }
                return Ok(members);
            }
        }
        let mut statement = tx
            .prepare(
                "SELECT job_id,binding_json FROM open_v1_pending_jobs
                 WHERE status IN ('queued','rejudging','candidate_staged')
                 ORDER BY job_id",
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let candidates = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        drop(statement);
        let mut members = Vec::new();
        for (job_id, binding_json) in candidates {
            let value = crate::wire::parse_json_strict(binding_json.as_bytes())?;
            let binding: TrustedJobBinding =
                serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?;
            if binding.base_head == base_head
                && binding.run_epoch == run_epoch
                && binding.writer_generation == writer_generation
            {
                members.push(job_id);
            }
        }
        if members.is_empty() {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let members_json =
            serde_json::to_string(&members).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_v1_candidate_groups(group_id,base_head,run_epoch,writer_generation,members_json,state) VALUES (?1,?2,?3,?4,?5,'OPEN')",
            params![
                group_id,
                base_head.to_string(),
                run_epoch.to_string(),
                writer_generation.to_string(),
                members_json
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(members)
    }

    pub fn candidate_group_members(
        &self,
        base_head: u64,
        run_epoch: u64,
        writer_generation: u64,
    ) -> Result<Option<Vec<String>>> {
        let group_id = candidate_group_id(base_head, run_epoch, writer_generation);
        self.conn
            .query_row(
                "SELECT members_json FROM open_v1_candidate_groups WHERE group_id=?1",
                params![group_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .map(|json| parse_members(&json))
            .transpose()
    }

    pub fn prepare_settlement(
        &mut self,
        group_id: &str,
        winner_job_id: &str,
        losers: &[(String, String)],
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let loser_records: Vec<SettlementLoser> = losers
            .iter()
            .map(|(job_id, proposal_digest)| SettlementLoser {
                job_id: job_id.clone(),
                proposal_digest: proposal_digest.clone(),
            })
            .collect();
        let losers_json =
            serde_json::to_string(&loser_records).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some((existing_winner, existing_losers)) = tx
            .query_row(
                "SELECT winner_job_id,losers_json FROM open_v1_settlement_journal WHERE group_id=?1",
                params![group_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        {
            if existing_winner != winner_job_id || existing_losers != losers_json {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
        } else {
            tx.execute(
                "INSERT INTO open_v1_settlement_journal(group_id,winner_job_id,losers_json,state) VALUES (?1,?2,?3,'PREPARED')",
                params![group_id, winner_job_id, losers_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn finalize_settlement(&mut self, group_id: &str) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some((winner_job_id, losers_json)) = tx
            .query_row(
                "SELECT winner_job_id,losers_json FROM open_v1_settlement_journal WHERE group_id=?1",
                params![group_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        else {
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(fence) = fence {
                fence.release()?;
            }
            return Ok(());
        };
        let losers: Vec<SettlementLoser> =
            serde_json::from_str(&losers_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        for loser in losers {
            tx.execute(
                "UPDATE open_v1_pending_jobs SET status='rejected' WHERE job_id=?1",
                params![loser.job_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let audit = serde_json::json!({
                "outcome_code": "CONFLICT_LOST",
                "job_id": loser.job_id,
                "winner_job_id": winner_job_id,
                "proposal_digest": loser.proposal_digest,
            });
            let audit_json =
                serde_json::to_string(&audit).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            tx.execute(
                "INSERT OR IGNORE INTO open_v1_audit(id,json) VALUES (?1,?2)",
                params![format!("audit-{}-conflict", loser.job_id), audit_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        let group_metadata: Option<(String, String, String, String)> = tx
            .query_row(
                "SELECT base_head,run_epoch,writer_generation,members_json
                 FROM open_v1_candidate_groups WHERE group_id=?1",
                params![group_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some((base_head, run_epoch, writer_generation, members_json)) = group_metadata {
            let members = parse_members(&members_json)?;
            let mut statement = tx
                .prepare(
                    "SELECT job_id,binding_json FROM open_v1_pending_jobs
                     WHERE status IN ('queued','rejudging','candidate_staged')",
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let late_candidates = rows
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            drop(statement);
            for (job_id, binding_json) in late_candidates {
                if members.contains(&job_id) {
                    continue;
                }
                let value = crate::wire::parse_json_strict(binding_json.as_bytes())?;
                let binding: TrustedJobBinding =
                    serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?;
                if binding.base_head.to_string() != base_head
                    || binding.run_epoch.to_string() != run_epoch
                    || binding.writer_generation.to_string() != writer_generation
                {
                    continue;
                }
                tx.execute(
                    "UPDATE open_v1_pending_jobs SET status='rejected' WHERE job_id=?1",
                    params![job_id],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                let audit = serde_json::json!({
                    "outcome_code": "GROUP_CLOSED",
                    "job_id": job_id,
                    "winner_job_id": winner_job_id,
                });
                let audit_json =
                    serde_json::to_string(&audit).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                tx.execute(
                    "INSERT OR IGNORE INTO open_v1_audit(id,json) VALUES (?1,?2)",
                    params![format!("audit-{}-group-closed", job_id), audit_json],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
            tx.execute(
                "UPDATE open_v1_candidate_groups SET state='CLOSED' WHERE group_id=?1",
                params![group_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.execute(
            "DELETE FROM open_v1_settlement_journal WHERE group_id=?1",
            params![group_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub fn recover_settlements(&mut self) -> Result<()> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT group_id,winner_job_id FROM open_v1_settlement_journal ORDER BY group_id",
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let journals = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        drop(statement);
        for (group_id, winner_job_id) in journals {
            let committed: Option<String> = self
                .conn
                .query_row(
                    "SELECT idempotency_key FROM open_v1_jobs WHERE idempotency_key=?1",
                    params![winner_job_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if committed.is_some() {
                self.finalize_settlement(&group_id)?;
            } else {
                let fence = self.writer_fence()?;
                self.conn
                    .execute(
                        "DELETE FROM open_v1_settlement_journal WHERE group_id=?1",
                        params![group_id],
                    )
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                if let Some(fence) = fence {
                    fence.release()?;
                }
            }
        }
        Ok(())
    }

    /// Recover the additive trusted-batch journal.  Trusted batch commits are
    /// one SQLite transaction, so a journal is either before the event prefix
    /// or after the complete prefix.  A fully committed prefix is finalized;
    /// an uncommitted prepared journal is made retryable again.  A partial
    /// prefix is impossible under the transaction contract and is treated as
    /// corruption rather than guessed through.
    pub fn recover_trusted_settlements(&mut self) -> Result<()> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT dispatch_set_id,ordered_job_ids_json FROM open_v2_settlement_journal ORDER BY dispatch_set_id",
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let journals = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        drop(statement);
        for (dispatch_set_id, ordered_json) in journals {
            let ordered: Vec<String> =
                serde_json::from_str(&ordered_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
            let mut committed = 0usize;
            for job_id in &ordered {
                let exists: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT idempotency_key FROM open_v1_jobs WHERE idempotency_key=?1",
                        [job_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                if exists.is_some() {
                    committed += 1;
                }
            }
            if committed == ordered.len() && !ordered.is_empty() {
                self.finalize_trusted_settlement(&dispatch_set_id, &ordered)?;
                continue;
            }
            if committed != 0 {
                return Err(Error::new("CORRUPT_STATE"));
            }
            let fence = self.writer_fence()?;
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "DELETE FROM open_v2_settlement_journal WHERE dispatch_set_id=?1",
                [dispatch_set_id.as_str()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "UPDATE open_v2_dispatch_sets SET state='SEALED' WHERE dispatch_set_id=?1 AND state='SETTLING'",
                [dispatch_set_id.as_str()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(fence) = fence {
                fence.release()?;
            }
        }
        Ok(())
    }

    pub(crate) fn invalidate_trusted_dispatches(&mut self, outcome_code: &str) -> Result<()> {
        if !self.trusted_batch_enabled()? {
            return Ok(());
        }
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut statement = tx
            .prepare(
                "SELECT dispatch_set_id,members_json FROM open_v2_dispatch_sets
                 WHERE state IN ('DRAFT','SEALED','SETTLING') ORDER BY dispatch_set_id",
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let dispatches = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        drop(statement);
        for (dispatch_set_id, members_json) in dispatches {
            let members = parse_members(&members_json)?;
            for job_id in members {
                let existing_status: Option<String> = tx
                    .query_row(
                        "SELECT status FROM open_v2_candidates WHERE dispatch_set_id=?1 AND job_id=?2",
                        params![dispatch_set_id, job_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                if existing_status.as_deref() != Some("ACCEPTED") {
                    if existing_status.is_some() {
                        tx.execute(
                            "UPDATE open_v2_candidates SET status='REJECTED' WHERE dispatch_set_id=?1 AND job_id=?2",
                            params![dispatch_set_id, job_id],
                        )
                        .map_err(|_| Error::new("STORAGE_ERROR"))?;
                    } else if let Some(binding_json) = tx
                        .query_row(
                            "SELECT binding_json FROM open_v1_pending_jobs WHERE job_id=?1",
                            [job_id.as_str()],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(|_| Error::new("STORAGE_ERROR"))?
                    {
                        let value = crate::wire::parse_json_strict(binding_json.as_bytes())?;
                        let binding: TrustedJobBinding = serde_json::from_value(value)
                            .map_err(|_| Error::new("CORRUPT_STATE"))?;
                        tx.execute(
                            "INSERT INTO open_v2_candidates(job_id,dispatch_set_id,actor_id,attempt_id,proposal_digest,raw,certificate_json,status,rejudge_count)
                             VALUES (?1,?2,?3,?4,?5,NULL,NULL,'REJECTED',?6)",
                            params![
                                job_id,
                                dispatch_set_id,
                                binding.actor_id_or_none,
                                binding.attempt_id,
                                format!("trusted-terminal:{dispatch_set_id}:{job_id}:PAUSED"),
                                "0"
                            ],
                        )
                        .map_err(|_| Error::new("STORAGE_ERROR"))?;
                    }
                }
                let changed = tx
                    .execute(
                        "UPDATE open_v1_pending_jobs SET status='rejected' WHERE job_id=?1",
                        [job_id.as_str()],
                    )
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                if changed == 1 {
                    let audit = serde_json::to_string(&serde_json::json!({
                        "outcome_code": outcome_code,
                        "job_id": job_id,
                        "dispatch_set_id": dispatch_set_id,
                    }))
                    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                    tx.execute(
                        "INSERT OR IGNORE INTO open_v1_audit(id,json) VALUES (?1,?2)",
                        params![format!("audit-{job_id}-trusted-{outcome_code}"), audit],
                    )
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                }
            }
            tx.execute(
                "UPDATE open_v2_dispatch_sets SET state='CLOSED' WHERE dispatch_set_id=?1",
                [dispatch_set_id.as_str()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "DELETE FROM open_v2_settlement_journal WHERE dispatch_set_id=?1",
                [dispatch_set_id.as_str()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    fn validate_mind_version_preflight(&self, mind: &crate::ResearchMindUpdate) -> Result<()> {
        let current: Option<String> = self
            .conn
            .query_row(
                "SELECT version FROM open_v1_mind_state WHERE actor_id=?1",
                [mind.actor_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        validate_mind_version(
            current.as_deref().unwrap_or("0"),
            &mind.before_version,
            &mind.after_version,
        )
    }

    fn commit_mind_update(
        &mut self,
        research: &ResearchCommitRequest,
        _event: &OpenAcceptedEvent,
        fault: Option<OpenFaultPoint>,
    ) -> Result<()> {
        let Some(_mind) = research.mind_update.as_ref() else {
            return Ok(());
        };
        let intent_id = format!("mind-update-{}", research.record_id);
        self.apply_pending_mind_intent(&intent_id, fault)
    }

    pub fn recover_mind_updates(&mut self) -> Result<()> {
        let mut statement = self
            .conn
            .prepare("SELECT intent_id FROM open_v1_pending_mind_intents ORDER BY intent_id")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let intent_ids = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        drop(statement);
        for intent_id in intent_ids {
            self.apply_pending_mind_intent(&intent_id, self.fault)?;
        }
        Ok(())
    }

    pub fn pending_mind_intent_count(&self) -> Result<u64> {
        self.count("open_v1_pending_mind_intents")
    }

    fn apply_pending_mind_intent(
        &mut self,
        intent_id: &str,
        fault: Option<OpenFaultPoint>,
    ) -> Result<()> {
        let mind_json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM open_v1_pending_mind_intents WHERE intent_id=?1",
                [intent_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some(mind_json) = mind_json else {
            return Ok(());
        };
        let mind: serde_json::Value = crate::wire::parse_json_persisted(mind_json.as_bytes())?;
        let object = mind
            .as_object()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let mind_id = object
            .get("mind_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let record_id = object
            .get("record_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let actor_id = object
            .get("actor_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let before_version = object
            .get("before_version")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let after_version = object
            .get("after_version")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let content_digest = object
            .get("content_digest")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let source_receipts = object
            .get("source_receipt_refs")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let source_receipts: Vec<String> = source_receipts
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(String::from)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))
            })
            .collect::<Result<_>>()?;
        let receipt_refs_json =
            serde_json::to_string(&source_receipts).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let fence = self.writer_fence()?;
        let outcome = (|| {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if tx
                .query_row(
                    "SELECT 1 FROM open_v1_mind_updates WHERE mind_id=?1",
                    [mind_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
                .is_some()
            {
                tx.execute(
                    "DELETE FROM open_v1_pending_mind_intents WHERE intent_id=?1",
                    [intent_id],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                return tx.commit().map_err(|_| Error::new("STORAGE_ERROR"));
            }
            let current: Option<String> = tx
                .query_row(
                    "SELECT version FROM open_v1_mind_state WHERE actor_id=?1",
                    [actor_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            validate_mind_version(
                current.as_deref().unwrap_or("0"),
                before_version,
                after_version,
            )?;
            tx.execute(
                "INSERT INTO open_v1_mind_updates(mind_id,record_id,actor_id,source_receipt_refs_json,json) VALUES (?1,?2,?3,?4,?5)",
                params![mind_id, record_id, actor_id, receipt_refs_json, mind_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "INSERT INTO open_v1_mind_state(actor_id,version,content_digest,record_id,json) VALUES (?1,?2,?3,?4,?5) ON CONFLICT(actor_id) DO UPDATE SET version=excluded.version,content_digest=excluded.content_digest,record_id=excluded.record_id,json=excluded.json",
                params![actor_id, after_version, content_digest, record_id, mind_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            check_fault(fault, OpenFaultPoint::AfterMindUpdate)?;
            tx.execute(
                "DELETE FROM open_v1_pending_mind_intents WHERE intent_id=?1",
                [intent_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))
        })();
        if let Some(fence) = fence {
            fence.release()?;
        }
        outcome
    }

    pub fn mind_state(&self, actor_id: &str) -> Result<Option<serde_json::Value>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM open_v1_mind_state WHERE actor_id=?1",
                [actor_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        json.map(|value| {
            crate::wire::parse_json_persisted(value.as_bytes())
                .map_err(|_| Error::new("CORRUPT_STATE"))
        })
        .transpose()
    }

    fn count(&self, table: &str) -> Result<u64> {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        self.conn
            .query_row(&sql, [], |row| row.get::<_, i64>(0))
            .map(|value| value as u64)
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    fn writer_fence(&self) -> Result<Option<crate::open_registry::RegistryWriterFence>> {
        match (
            self.registry_path.as_deref(),
            self.writer_lease_id.as_deref(),
            self.target_path.as_deref(),
        ) {
            (None, None, None) => Ok(None),
            (None, None, Some(_)) => Ok(None),
            (Some(registry_path), Some(writer_lease_id), Some(target_path)) => {
                let registry = crate::open_registry::ExternalBranchRegistry::open(registry_path)?;
                registry
                    .acquire_writer_fence(
                        writer_lease_id,
                        target_path,
                        &self.initial_projection.pack_digest,
                    )
                    .map(Some)
            }
            _ => Err(Error::new("CORRUPT_STATE")),
        }
    }

    pub fn commit(
        &mut self,
        validated: &ValidatedOpenChanges,
        binding: &TrustedJobBinding,
    ) -> Result<AcceptedOpenEventRef> {
        self.commit_with_command_digest(validated, binding, validated.proposal_digest())
    }

    pub fn commit_with_command_digest(
        &mut self,
        validated: &ValidatedOpenChanges,
        binding: &TrustedJobBinding,
        command_digest: &str,
    ) -> Result<AcceptedOpenEventRef> {
        if command_digest.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let research_commit = self.pending_research_commit.take();
        let action_intent = self.pending_action_intent.take();
        let trusted_mock_scenario = std::mem::take(&mut self.pending_trusted_mock_scenario);
        if action_intent.is_none()
            && validated.changes().is_empty()
            && research_commit
                .as_ref()
                .and_then(|research| research.mind_update.as_ref())
                .is_none()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if let Some(research) = &research_commit {
            research.validate(binding)?;
            if let Some(mind) = &research.mind_update {
                self.validate_mind_version_preflight(mind)?;
            }
        }
        let fence = self.writer_fence()?;
        let fault = self.fault;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if trusted_dispatch_contains_job(&tx, &binding.job_id)? {
            return Err(Error::new("TRUSTED_ENTRY_REQUIRED"));
        }
        let current = read_projection(&tx)?;
        let authoritative_epoch = crate::parse_counter(&meta_value_tx(&tx, "run_epoch")?)?;
        let authoritative_generation =
            crate::parse_counter(&meta_value_tx(&tx, "writer_generation")?)?;
        if parse_bool_meta(&meta_value_tx(&tx, "paused")?)? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if binding.run_epoch != authoritative_epoch
            || binding.writer_generation != authoritative_generation
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        if validated.job_id() != binding.job_id
            || validated.attempt_id() != binding.attempt_id
            || validated.world_id() != binding.world_id
            || validated.branch_id() != binding.branch_id
            || validated.world_pack_digest() != binding.world_pack_digest
            || validated.base_head() != binding.base_head
            || validated.read_set_digest() != binding.read_set_digest
            || validated.role() != binding.role
            || validated.actor_id_or_none() != binding.actor_id_or_none.as_deref()
            || validated.allowed_source_refs() != binding.allowed_source_refs.as_slice()
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if let Some(existing) = tx.query_row("SELECT request_digest,event_id,event_digest,seq FROM open_v1_jobs WHERE idempotency_key=?1", params![binding.idempotency_key], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?))).optional().map_err(|_| Error::new("STORAGE_ERROR"))? {
            if existing.0 != validated.proposal_digest() { return Err(Error::new("IDEMPOTENCY_MISMATCH")); }
            return Ok(AcceptedOpenEventRef { event_id: existing.1, seq: crate::parse_counter(&existing.3)?, event_digest: existing.2, idempotent_replay: true });
        }
        let pending_command_digest: Option<String> = tx
            .query_row(
                "SELECT request_digest FROM open_v1_pending_jobs WHERE job_id=?1",
                params![binding.job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if pending_command_digest.as_deref() != Some(command_digest) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if binding.world_id != current.world_id
            || binding.branch_id != current.branch_id
            || binding.world_pack_digest != current.pack_digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if binding.base_head != current.seq {
            return Err(Error::new("STALE_READ_SET"));
        }
        let seq = current
            .seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let event_id = format!("open-event-{seq}");
        let previous = current.head_digest.clone();
        if action_intent.is_some() {
            reject_untrusted_action_facts(validated.changes(), trusted_mock_scenario)?;
        }
        let evaluation = action_evaluation::evaluate(
            &current,
            &self.action_world,
            action_evaluation::ActionEvaluationInput {
                changes: validated.changes(),
                source_refs: validated.source_refs(),
                actor_ref: binding.actor_id_or_none.as_deref(),
                job_id: &binding.job_id,
                intent: action_intent.as_ref(),
                seq,
            },
            &MockActionReplanner,
        )?;
        let action_sim_time_after = current
            .sim_time_ms
            .checked_add(evaluation.action_wait_total_ms)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let mut resolved_refs: BTreeMap<String, String> = BTreeMap::new();
        let mut normalized = Vec::new();
        for change in validated
            .changes()
            .iter()
            .chain(evaluation.action_changes.iter())
        {
            let mut refs = identifiers_for(change, seq);
            for (key, value) in &resolved_refs {
                if key.starts_with('$') {
                    refs.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
            for (key, value) in &refs {
                if key.starts_with('$') {
                    resolved_refs.insert(key.clone(), value.clone());
                }
            }
            let (op, data) = normalized_data(change, seq, change.op_key(), &refs)?;
            let stored_refs: BTreeMap<String, String> = refs
                .iter()
                .filter(|(key, _)| !key.starts_with('$'))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            resolved_refs.extend(stored_refs.clone());
            normalized.push(OpenAcceptedChange {
                op_key: change.op_key().into(),
                op,
                data,
                resolved_refs: stored_refs,
            });
        }
        let event_resolved_refs: BTreeMap<String, String> = resolved_refs
            .iter()
            .filter(|(key, _)| !key.starts_with('$'))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let mut event = OpenAcceptedEvent {
            schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
            event_id: event_id.clone(),
            world_id: current.world_id.clone(),
            branch_id: current.branch_id.clone(),
            seq,
            sim_time_ms: action_sim_time_after,
            origin_kind: "open_text".into(),
            actor_ref_or_none: binding.actor_id_or_none.clone(),
            parent_refs: if current.seq == 0 && current.head_digest == "genesis" {
                Vec::new()
            } else {
                vec![current.head_digest.clone()]
            },
            job_ref: binding.job_id.clone(),
            attempt_ref: binding.attempt_id.clone(),
            origin_command_digest: command_digest.into(),
            pack_digest: binding.world_pack_digest.clone(),
            semantic_verdict_ref: format!("verdict-{}", binding.attempt_id),
            source_refs: validated.source_refs().to_vec(),
            reducer_version: current.reducer_for_append(&normalized).into(),
            normalized_changes: normalized,
            resolved_refs: event_resolved_refs,
            visibility_receipts: Vec::new(),
            visibility_receipt_observers: BTreeMap::new(),
            expected_pre_state_digest: current.semantic_digest()?,
            post_state_digest: String::new(),
            previous_event_digest: previous,
            event_digest: String::new(),
        };
        let observers = visibility_observers(&event)?;
        event.visibility_receipts = observers
            .iter()
            .enumerate()
            .map(|(index, _)| format!("receipt-{}-{}", event.event_id, index))
            .collect();
        event.visibility_receipt_observers = event
            .visibility_receipts
            .iter()
            .cloned()
            .zip(observers)
            .collect();
        let mut after = current.clone();
        apply_writer_event(&tx, &mut after, &event)?;
        event.post_state_digest = after.semantic_digest()?;
        event.event_digest = event_digest(&event)?;
        after.head_digest = event.event_digest.clone();
        let event_json =
            serde_json::to_string(&event).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute("INSERT INTO open_v1_events (seq,event_id,event_digest,previous_event_digest,json) VALUES (?1,?2,?3,?4,?5)", params![seq.to_string(), event.event_id, event.event_digest, event.previous_event_digest, event_json]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        check_fault(fault, OpenFaultPoint::AfterEvent)?;
        let projection_json =
            serde_json::to_string(&after).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let state_digest = after.semantic_digest()?;
        tx.execute(
            "UPDATE open_v1_projections SET json=?1,state_digest=?2 WHERE id=0",
            params![projection_json, state_digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        check_fault(fault, OpenFaultPoint::AfterProjection)?;
        for visibility_id in &event.visibility_receipts {
            let receipt_json = serde_json::to_string(
                after
                    .knowledge_receipts
                    .get(visibility_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
            )
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            tx.execute(
                "INSERT INTO open_v1_visibility (id,event_id,json) VALUES (?1,?2,?3)",
                params![visibility_id, event.event_id, receipt_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        check_fault(fault, OpenFaultPoint::AfterReceipt)?;
        let outbox_json = serde_json::to_string(
            &serde_json::json!({"event_id": event.event_id, "status": "accepted"}),
        )
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_v1_outbox (id,event_id,json) VALUES (?1,?2,?3)",
            params![event.event_id, event.event_id, outbox_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        check_fault(fault, OpenFaultPoint::AfterOutbox)?;
        if let Some(research) = &research_commit {
            let record_json = serde_json::to_string(&serde_json::json!({
                "record_id": research.record_id,
                "job_id": binding.job_id,
                "event_id": event.event_id,
                "event_digest": event.event_digest,
                "world_id": event.world_id,
                "branch_id": event.branch_id,
                "actor_id": research.actor_id,
                "scheduler_key": research.scheduler_key,
                "receipt_refs": event.visibility_receipts,
            }))
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            tx.execute(
                "INSERT INTO open_v1_research_records(record_id,job_id,event_id,event_digest,branch_id,actor_id,scheduler_key,json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    research.record_id,
                    binding.job_id,
                    event.event_id,
                    event.event_digest,
                    event.branch_id,
                    research.actor_id,
                    research.scheduler_key,
                    record_json
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            check_fault(fault, OpenFaultPoint::AfterResearchRecord)?;
            tx.execute(
                "INSERT INTO open_v1_meta(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![format!("research-scheduler:{}", research.scheduler_key), event.event_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(mind) = &research.mind_update {
                let current_actor_receipts: Vec<String> = event
                    .visibility_receipt_observers
                    .iter()
                    .filter(|(_, observer)| observer.as_str() == mind.actor_id)
                    .map(|(receipt_id, _)| receipt_id.clone())
                    .collect();
                let prior_actor_receipts: BTreeSet<String> = current
                    .knowledge_receipts
                    .values()
                    .filter(|receipt| receipt.observer_id == mind.actor_id)
                    .map(|receipt| receipt.receipt_id.clone())
                    .collect();
                if current_actor_receipts.is_empty() && prior_actor_receipts.is_empty() {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
                let receipt_refs = if mind.receipt_refs.is_empty() {
                    current_actor_receipts.clone()
                } else {
                    let allowed: BTreeSet<&str> = current_actor_receipts
                        .iter()
                        .map(String::as_str)
                        .chain(prior_actor_receipts.iter().map(String::as_str))
                        .collect();
                    let mut seen = BTreeSet::new();
                    for receipt_ref in &mind.receipt_refs {
                        if !allowed.contains(receipt_ref.as_str())
                            || !seen.insert(receipt_ref.as_str())
                        {
                            return Err(Error::new("INVALID_REFERENCE"));
                        }
                    }
                    mind.receipt_refs.clone()
                };
                let current_version: Option<String> = tx
                    .query_row(
                        "SELECT version FROM open_v1_mind_state WHERE actor_id=?1",
                        [mind.actor_id.as_str()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                validate_mind_version(
                    current_version.as_deref().unwrap_or("0"),
                    &mind.before_version,
                    &mind.after_version,
                )?;
                let mind_id = format!("mind-update-{}", research.record_id);
                let content_digest = format!(
                    "sha256:{:x}",
                    base16ct::HexDisplay(&Sha256::digest(mind.content.as_bytes()))
                );
                let mind_json = serde_json::to_string(&serde_json::json!({
                    "mind_id": mind_id,
                    "record_id": research.record_id,
                    "actor_id": mind.actor_id,
                    "before_version": mind.before_version,
                    "after_version": mind.after_version,
                    "content": mind.content,
                    "content_digest": content_digest,
                    "source_receipt_refs": receipt_refs,
                    "world_id": event.world_id,
                    "branch_id": event.branch_id,
                    "source_event_id": event.event_id,
                    "source_event_digest": event.event_digest,
                }))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                tx.execute(
                    "INSERT INTO open_v1_pending_mind_intents(intent_id,record_id,actor_id,event_id,json) VALUES (?1,?2,?3,?4,?5)",
                    params![mind_id, research.record_id, mind.actor_id, event.event_id, mind_json],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
            if let Some(intent) = &action_intent {
                let typed_lock_state = evaluation.typed_lock_state.clone();
                let typed_lock_transition = evaluation.typed_lock_transition.as_ref().map(
                    |(lock_id, key_id, from_state, to_state)| {
                        serde_json::json!({
                            "lock_id": lock_id,
                            "key_id": key_id,
                            "from": from_state,
                            "to": to_state,
                            "notation": format!("{from_state}->{to_state}"),
                        })
                    },
                );
                let execution_status = evaluation.execution_status();
                let step_results = evaluation
                    .action_step_results
                    .iter()
                    .map(|(step_id, status, reason_code, duration_ms)| {
                        serde_json::json!({
                            "step_id": step_id,
                            "status": status,
                            "reason_code": reason_code,
                            "duration_ms": duration_ms,
                            "event_id": event.event_id,
                        })
                    })
                    .collect::<Vec<_>>();
                let replans = evaluation.replan_plans
                    .iter()
                    .map(|(plan_id, source_rejected_step, attempt, step_ids)| {
                        let step_id_set: BTreeSet<&str> =
                            step_ids.iter().map(String::as_str).collect();
                        let step_results = evaluation.action_step_results
                            .iter()
                            .filter(|(step_id, _, _, _)| step_id_set.contains(step_id.as_str()))
                            .map(|(step_id, status, reason_code, duration_ms)| {
                                serde_json::json!({
                                    "step_id": step_id,
                                    "status": status,
                                    "reason_code": reason_code,
                                    "duration_ms": duration_ms,
                                    "event_id": event.event_id,
                                })
                            })
                            .collect::<Vec<_>>();
                        serde_json::json!({
                            "plan_id": plan_id,
                            "source_rejected_step": source_rejected_step,
                            "attempt": attempt,
                            "status": if step_results.iter().all(|step| step["status"] == "accepted") { "executed" } else { "rejected" },
                            "step_results": step_results,
                        })
                    })
                    .collect::<Vec<_>>();
                let mut execution = serde_json::json!({
                    "status": execution_status,
                    "replan_status": evaluation.replan_status,
                    "stopped_after_rejection": evaluation.stopped_after_rejection,
                    "replans": replans,
                    "workflow": "open_reducer_action_intent",
                    "sim_time_before_ms": current.sim_time_ms,
                    "sim_time_after_ms": event.sim_time_ms,
                    "step_results": step_results,
                });
                if let Some(lock_state) = typed_lock_state {
                    execution["lock_state"] = serde_json::Value::String(lock_state);
                }
                if let Some(lock_transition) = typed_lock_transition {
                    execution["lock_transition"] = lock_transition;
                }
                let intent_json = serde_json::to_string(&serde_json::json!({
                    "intent_id": intent.intent_id,
                    "record_id": research.record_id,
                    "event_id": event.event_id,
                    "event_digest": event.event_digest,
                    "actor_id": research.actor_id,
                    "intent": intent,
                    "status": execution_status,
                    "execution": execution
                }))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                tx.execute(
                    "INSERT INTO open_v1_action_intents(intent_id,record_id,actor_id,event_id,json) VALUES (?1,?2,?3,?4,?5)",
                    params![
                        intent.intent_id,
                        research.record_id,
                        research.actor_id,
                        event.event_id,
                        intent_json
                    ],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
        }
        let audit_json = serde_json::json!({
            "outcome_code": "ACCEPTED",
            "job_id": binding.job_id,
            "attempt_id": binding.attempt_id,
            "event_id": event.event_id,
            "event_digest": event.event_digest,
        });
        let audit_json =
            serde_json::to_string(&audit_json).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_v1_audit (id,json) VALUES (?1,?2)",
            params![format!("audit-{}", event.event_id), audit_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute("INSERT INTO open_v1_jobs (idempotency_key,request_digest,event_id,event_digest,seq) VALUES (?1,?2,?3,?4,?5)", params![binding.idempotency_key, validated.proposal_digest(), event.event_id, event.event_digest, seq.to_string()]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "DELETE FROM open_v1_pending_jobs WHERE job_id=?1",
            params![binding.job_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        if let Some(research) = research_commit.as_ref() {
            self.commit_mind_update(research, &event, fault)?;
        }
        check_fault(fault, OpenFaultPoint::AfterWinnerCommitBeforeLosers)?;
        Ok(AcceptedOpenEventRef {
            event_id: event.event_id,
            seq,
            event_digest: event.event_digest,
            idempotent_replay: false,
        })
    }

    pub fn replay_offline(&self) -> Result<OpenProjection> {
        let anchor = self.lineage_anchor()?;
        replay_from_conn(&self.conn, &anchor)
    }

    pub fn replay_state(&self) -> Result<OpenReplayState> {
        let projection = self.replay_offline()?;
        let pending_jobs = projection.pending_jobs.clone();
        Ok(OpenReplayState {
            projection,
            pending_jobs,
            audit_records: records(&self.conn, "open_v1_audit")?,
            narration_records: records(&self.conn, "open_v1_narration")?,
        })
    }

    fn lineage_anchor(&self) -> Result<LegacyAnchor> {
        Ok(LegacyAnchor {
            world_id: self.initial_projection.world_id.clone(),
            branch_id: self.initial_projection.branch_id.clone(),
            head_seq: crate::parse_counter(&meta_value(&self.conn, "lineage_head_seq")?)?,
            head_digest: meta_value(&self.conn, "lineage_head_digest")?,
            schema_version: meta_value(&self.conn, "lineage_schema_version")?,
            reducer_version: meta_value(&self.conn, "lineage_reducer_version")?,
            initial_projection: self.initial_projection.clone(),
        })
    }
}

fn commit_trusted_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    current: &OpenProjection,
    validated: &ValidatedOpenChanges,
    binding: &TrustedJobBinding,
    command_digest: &str,
    fault: Option<OpenFaultPoint>,
) -> Result<AcceptedOpenEventRef> {
    if binding.world_id != current.world_id
        || binding.branch_id != current.branch_id
        || binding.world_pack_digest != current.pack_digest
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let seq = current
        .seq
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let event_id = format!("open-event-{seq}");
    let previous = current.head_digest.clone();
    let mut resolved_refs: BTreeMap<String, String> = BTreeMap::new();
    let mut normalized = Vec::new();
    for change in validated.changes() {
        let mut refs = identifiers_for(change, seq);
        for (key, value) in &resolved_refs {
            if key.starts_with('$') {
                refs.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        for (key, value) in &refs {
            if key.starts_with('$') {
                resolved_refs.insert(key.clone(), value.clone());
            }
        }
        let (op, data) = normalized_data(change, seq, change.op_key(), &refs)?;
        let stored_refs: BTreeMap<String, String> = refs
            .iter()
            .filter(|(key, _)| !key.starts_with('$'))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        resolved_refs.extend(stored_refs.clone());
        normalized.push(OpenAcceptedChange {
            op_key: change.op_key().into(),
            op,
            data,
            resolved_refs: stored_refs,
        });
    }
    let event_resolved_refs: BTreeMap<String, String> = resolved_refs
        .iter()
        .filter(|(key, _)| !key.starts_with('$'))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let mut event = OpenAcceptedEvent {
        schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
        event_id: event_id.clone(),
        world_id: current.world_id.clone(),
        branch_id: current.branch_id.clone(),
        seq,
        sim_time_ms: current.sim_time_ms,
        origin_kind: "open_text_trusted".into(),
        actor_ref_or_none: binding.actor_id_or_none.clone(),
        parent_refs: if current.seq == 0 && current.head_digest == "genesis" {
            Vec::new()
        } else {
            vec![current.head_digest.clone()]
        },
        job_ref: binding.job_id.clone(),
        attempt_ref: binding.attempt_id.clone(),
        origin_command_digest: command_digest.into(),
        pack_digest: binding.world_pack_digest.clone(),
        semantic_verdict_ref: format!("verdict-{}", binding.attempt_id),
        source_refs: validated.source_refs().to_vec(),
        reducer_version: current.reducer_for_append(&normalized).into(),
        normalized_changes: normalized,
        resolved_refs: event_resolved_refs,
        visibility_receipts: Vec::new(),
        visibility_receipt_observers: BTreeMap::new(),
        expected_pre_state_digest: current.semantic_digest()?,
        post_state_digest: String::new(),
        previous_event_digest: previous,
        event_digest: String::new(),
    };
    let observers = visibility_observers(&event)?;
    event.visibility_receipts = observers
        .iter()
        .enumerate()
        .map(|(index, _)| format!("receipt-{}-{}", event.event_id, index))
        .collect();
    event.visibility_receipt_observers = event
        .visibility_receipts
        .iter()
        .cloned()
        .zip(observers)
        .collect();
    let mut after = current.clone();
    apply_writer_event(tx, &mut after, &event)?;
    event.post_state_digest = after.semantic_digest()?;
    event.event_digest = event_digest(&event)?;
    after.head_digest = event.event_digest.clone();
    let event_json = serde_json::to_string(&event).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    tx.execute(
        "INSERT INTO open_v1_events (seq,event_id,event_digest,previous_event_digest,json) VALUES (?1,?2,?3,?4,?5)",
        params![seq.to_string(), event.event_id, event.event_digest, event.previous_event_digest, event_json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    check_fault(fault, OpenFaultPoint::AfterEvent)?;
    let projection_json =
        serde_json::to_string(&after).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let state_digest = after.semantic_digest()?;
    tx.execute(
        "UPDATE open_v1_projections SET json=?1,state_digest=?2 WHERE id=0",
        params![projection_json, state_digest],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    check_fault(fault, OpenFaultPoint::AfterProjection)?;
    for visibility_id in &event.visibility_receipts {
        let receipt_json = serde_json::to_string(
            after
                .knowledge_receipts
                .get(visibility_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
        )
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_v1_visibility (id,event_id,json) VALUES (?1,?2,?3)",
            params![visibility_id, event.event_id, receipt_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    check_fault(fault, OpenFaultPoint::AfterReceipt)?;
    let outbox_json = serde_json::to_string(
        &serde_json::json!({"event_id": event.event_id, "status": "accepted"}),
    )
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    tx.execute(
        "INSERT INTO open_v1_outbox (id,event_id,json) VALUES (?1,?2,?3)",
        params![event.event_id, event.event_id, outbox_json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    check_fault(fault, OpenFaultPoint::AfterOutbox)?;
    let audit_json = serde_json::to_string(&serde_json::json!({
        "outcome_code": "ACCEPTED_TRUSTED",
        "job_id": binding.job_id,
        "attempt_id": binding.attempt_id,
        "event_id": event.event_id,
        "event_digest": event.event_digest,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    tx.execute(
        "INSERT INTO open_v1_audit (id,json) VALUES (?1,?2)",
        params![format!("audit-{}", event.event_id), audit_json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    tx.execute(
        "INSERT INTO open_v1_jobs (idempotency_key,request_digest,event_id,event_digest,seq) VALUES (?1,?2,?3,?4,?5)",
        params![binding.idempotency_key, validated.proposal_digest(), event.event_id, event.event_digest, seq.to_string()],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    tx.execute(
        "DELETE FROM open_v1_pending_jobs WHERE job_id=?1",
        params![binding.job_id],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(AcceptedOpenEventRef {
        event_id: event.event_id,
        seq,
        event_digest: event.event_digest,
        idempotent_replay: false,
    })
}

fn check_fault(fault: Option<OpenFaultPoint>, point: OpenFaultPoint) -> Result<()> {
    if fault == Some(point) {
        Err(Error::new("FAULT_INJECTED"))
    } else {
        Ok(())
    }
}

fn validate_mind_version(current: &str, before: &str, after: &str) -> Result<()> {
    let current = current
        .parse::<u64>()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let before = before
        .parse::<u64>()
        .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let after = after
        .parse::<u64>()
        .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if before != current
        || after
            != before
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?
    {
        return Err(Error::new("STALE_MIND_VERSION"));
    }
    Ok(())
}

fn trusted_dispatch_contains_job(tx: &rusqlite::Transaction<'_>, job_id: &str) -> Result<bool> {
    let trusted_schema_exists: i64 = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='open_v2_dispatch_sets')",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if trusted_schema_exists == 0 {
        return Ok(false);
    }
    let mut statement = tx
        .prepare("SELECT members_json FROM open_v2_dispatch_sets")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    for row in rows {
        let members_json = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
        if parse_members(&members_json)?
            .iter()
            .any(|member| member == job_id)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub struct OpenCommitter<'a> {
    store: &'a mut OpenStore,
}

impl<'a> OpenCommitter<'a> {
    pub fn new(store: &'a mut OpenStore) -> Self {
        Self { store }
    }
    pub fn commit(
        &mut self,
        validated: &ValidatedOpenChanges,
        binding: &TrustedJobBinding,
    ) -> Result<AcceptedOpenEventRef> {
        self.store.commit(validated, binding)
    }
}

fn verify_schema_version(conn: &Connection) -> Result<()> {
    if meta_value(conn, "schema_version")? != crate::open_wire::OPEN_SCHEMA_VERSION {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    Ok(())
}

fn verify_existing_identity(
    conn: &Connection,
    world_id: &str,
    branch_id: &str,
    pack_digest: &str,
) -> Result<()> {
    if meta_value(conn, "world_id")? != world_id
        || meta_value(conn, "branch_id")? != branch_id
        || meta_value(conn, "pack_digest")? != pack_digest
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    Ok(())
}

fn read_initial_projection(conn: &Connection) -> Result<OpenProjection> {
    let json = meta_value(conn, "initial_projection")?;
    let value = crate::wire::parse_json_persisted(json.as_bytes())?;
    serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
}

fn optional_meta_value(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM open_v1_meta WHERE key=?1",
        [key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|_| Error::new("CORRUPT_STATE"))
}

fn read_lineage_anchor(
    conn: &Connection,
    mut initial: OpenProjection,
    legacy_genesis: bool,
) -> Result<LegacyAnchor> {
    // Only an unbranched genesis may use the defaults already supplied by
    // ensure_lineage_meta. A fork must have its persisted lineage.
    let read = |key: &str, default: String| -> Result<String> {
        if legacy_genesis {
            Ok(optional_meta_value(conn, key)?.unwrap_or(default))
        } else {
            meta_value(conn, key)
        }
    };
    initial.seq = crate::parse_counter(&read("lineage_head_seq", initial.seq.to_string())?)?;
    initial.head_digest = read("lineage_head_digest", initial.head_digest.clone())?;
    Ok(LegacyAnchor {
        world_id: initial.world_id.clone(),
        branch_id: initial.branch_id.clone(),
        head_seq: initial.seq,
        head_digest: initial.head_digest.clone(),
        schema_version: read(
            "lineage_schema_version",
            crate::open_wire::OPEN_SCHEMA_VERSION.to_string(),
        )?,
        // A store missing lineage metadata predates v2. New stores always
        // persist the current reducer version at genesis.
        reducer_version: read(
            "lineage_reducer_version",
            V1_OPEN_REDUCER_VERSION.to_string(),
        )?,
        initial_projection: initial,
    })
}

/// Verify the persisted projection independently of deterministic replay.
/// Both writer reopen and the read-only observer use this same comparison.
fn verify_replayed_projection(conn: &Connection, anchor: &LegacyAnchor) -> Result<OpenProjection> {
    let mut projection = read_projection(conn)?;
    let state_digest: String = conn
        .query_row(
            "SELECT state_digest FROM open_v1_projections WHERE id=0",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    if projection.semantic_digest()? != state_digest {
        return Err(Error::new("CORRUPT_STATE"));
    }
    attach_pending_jobs(conn, &mut projection)?;
    let replayed = replay_from_conn(conn, anchor)?;
    if replayed != projection {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok(replayed)
}

fn read_replay_snapshot_from_conn(
    conn: &Connection,
    pack: &crate::WorldPackSnapshot,
    branch_id: &str,
) -> Result<OpenReplaySnapshot> {
    preflight_registry_access(conn, false)?;
    verify_schema_version(conn)?;
    verify_existing_identity(conn, &pack.world_id, branch_id, &pack.digest)?;
    let initial = read_initial_projection(conn)?;
    if initial.world_id != pack.world_id
        || initial.branch_id != branch_id
        || initial.pack_digest != pack.digest
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let branch_origin = read_branch_origin(conn)?;
    let legacy_genesis =
        branch_origin.is_none() && initial.seq == 0 && initial.head_digest == "genesis";
    let anchor = read_lineage_anchor(conn, initial, legacy_genesis)?;
    // The shared replay path validates the lineage and every event, even for an empty log.
    crate::parse_counter(&meta_value(conn, "run_epoch")?)?;
    crate::parse_counter(&meta_value(conn, "writer_generation")?)?;
    // ensure_control_meta historically supplies paused=0 when absent.
    parse_bool_meta(&optional_meta_value(conn, "paused")?.unwrap_or_else(|| "0".into()))?;
    parse_bool_meta(&meta_value(conn, "registry_managed")?)?;
    read_job_high_water(conn)?;
    let projection = verify_replayed_projection(conn, &anchor)?;
    Ok(OpenReplaySnapshot {
        projection,
        events: read_events(conn)?,
        initial_projection: anchor.initial_projection,
        branch_origin,
    })
}

fn read_branch_origin(conn: &Connection) -> Result<Option<serde_json::Value>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT value FROM open_v1_meta WHERE key='branch_origin'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    json.map(|value| {
        crate::wire::parse_json_persisted(value.as_bytes()).map_err(|_| Error::new("CORRUPT_STATE"))
    })
    .transpose()
}

fn meta_value(conn: &Connection, key: &str) -> Result<String> {
    conn.query_row(
        "SELECT value FROM open_v1_meta WHERE key=?1",
        [key],
        |row| row.get(0),
    )
    .map_err(|_| Error::new("CORRUPT_STATE"))
}

fn meta_value_tx(tx: &rusqlite::Transaction<'_>, key: &str) -> Result<String> {
    tx.query_row(
        "SELECT value FROM open_v1_meta WHERE key=?1",
        [key],
        |row| row.get(0),
    )
    .map_err(|_| Error::new("CORRUPT_STATE"))
}

fn parse_bool_meta(value: &str) -> Result<bool> {
    match value {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}

fn preflight_registry_access(conn: &Connection, allow_registry_managed: bool) -> Result<()> {
    let has_meta_table: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='open_v1_meta')",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if has_meta_table == 0 {
        return Ok(());
    }

    let registry_marker: Option<String> = conn
        .query_row(
            "SELECT value FROM open_v1_meta WHERE key='registry_managed'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    match registry_marker.as_deref() {
        None if allow_registry_managed => Ok(()),
        None => Err(Error::new("REGISTRY_MIGRATION_REQUIRED")),
        Some("0") => Ok(()),
        Some("1") if allow_registry_managed => Ok(()),
        Some("1") => Err(Error::new("REGISTRY_REQUIRED")),
        Some(_) => Err(Error::new("CORRUPT_STATE")),
    }
}

fn ensure_control_meta(conn: &Connection, allow_registry_managed: bool) -> Result<()> {
    let registry_marker: Option<String> = conn
        .query_row(
            "SELECT value FROM open_v1_meta WHERE key='registry_managed'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if registry_marker.is_none() {
        if !allow_registry_managed {
            return Err(Error::new("REGISTRY_MIGRATION_REQUIRED"));
        }
        conn.execute(
            "INSERT INTO open_v1_meta(key,value) VALUES ('registry_managed','1')",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    conn.execute(
        "INSERT OR IGNORE INTO open_v1_meta(key,value) VALUES ('paused','0')",
        [],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn candidate_group_id(base_head: u64, run_epoch: u64, writer_generation: u64) -> String {
    format!("open-group-{base_head}-{run_epoch}-{writer_generation}")
}

fn trusted_order(
    tx: &rusqlite::Transaction<'_>,
    members: &[String],
    group_id: &str,
) -> Result<(Vec<String>, serde_json::Value)> {
    let mut actors = BTreeMap::new();
    for job_id in members {
        let binding_json: String = tx
            .query_row(
                "SELECT binding_json FROM open_v1_pending_jobs WHERE job_id=?1",
                [job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let value = crate::wire::parse_json_strict(binding_json.as_bytes())?;
        let binding: TrustedJobBinding =
            serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?;
        actors.insert(job_id.clone(), binding.actor_id_or_none.unwrap_or_default());
    }
    let mut debt = BTreeMap::new();
    for actor in actors.values().filter(|actor| !actor.is_empty()) {
        let value: Option<String> = tx
            .query_row(
                "SELECT service_debt FROM open_v2_actor_fairness WHERE actor_id=?1",
                [actor],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        debt.insert(
            actor.clone(),
            value
                .map(|value| crate::parse_counter(&value))
                .transpose()?
                .unwrap_or(0),
        );
    }
    let initial_debt = debt.clone();
    let seed_bytes = Sha256::digest(group_id.as_bytes());
    let mut rng_state = u64::from_le_bytes(
        seed_bytes[..8]
            .try_into()
            .map_err(|_| Error::new("CORRUPT_STATE"))?,
    );
    let seed = rng_state;
    let mut remaining = members.to_vec();
    let mut ordered = Vec::new();
    let mut draws = Vec::new();
    while !remaining.is_empty() {
        let mut actor_set = BTreeSet::new();
        for job_id in &remaining {
            if let Some(actor) = actors.get(job_id).filter(|actor| !actor.is_empty()) {
                actor_set.insert(actor.clone());
            }
        }
        let selected_job = if actor_set.is_empty() {
            remaining.iter().min().cloned()
        } else {
            let highest = actor_set
                .iter()
                .map(|actor| debt.get(actor).copied().unwrap_or(0))
                .max()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let tied: Vec<String> = actor_set
                .iter()
                .filter(|actor| debt.get(*actor).copied().unwrap_or(0) == highest)
                .cloned()
                .collect();
            let selected_actor = if tied.len() == 1 {
                tied[0].clone()
            } else {
                let (draw, next_state) = crate::scheduler::splitmix64(rng_state);
                rng_state = next_state;
                draws.push(draw.to_string());
                tied[(draw % tied.len() as u64) as usize].clone()
            };
            remaining
                .iter()
                .filter(|job_id| actors.get(*job_id) == Some(&selected_actor))
                .min()
                .cloned()
        };
        let selected_job = selected_job.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let selected_actor = actors.get(&selected_job).cloned().unwrap_or_default();
        for actor in actor_set_for_jobs(&remaining, &actors) {
            if actor == selected_actor {
                debt.insert(actor, 0);
            } else {
                let next = debt
                    .get(&actor)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(1)
                    .ok_or_else(|| Error::new("OVERFLOW"))?;
                debt.insert(actor, next);
            }
        }
        remaining.retain(|job_id| job_id != &selected_job);
        ordered.push(selected_job);
    }
    let last_seq = read_projection(tx)?.seq.to_string();
    for (actor_id, service_debt) in &debt {
        tx.execute(
            "INSERT INTO open_v2_actor_fairness(actor_id,service_debt,last_seq,eligible_streak)
             VALUES (?1,?2,?3,'0')
             ON CONFLICT(actor_id) DO UPDATE SET service_debt=excluded.service_debt,last_seq=excluded.last_seq,eligible_streak=excluded.eligible_streak",
            params![actor_id, service_debt.to_string(), last_seq],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    let order_meta = serde_json::json!({
        "order_version": crate::open_trusted::OPEN_TRUSTED_ORDER_VERSION,
        "seed": seed.to_string(),
        "draws": draws,
        "initial_service_debt": initial_debt,
        "service_debt_snapshot": debt,
    });
    Ok((ordered, order_meta))
}

fn actor_set_for_jobs(jobs: &[String], actors: &BTreeMap<String, String>) -> BTreeSet<String> {
    jobs.iter()
        .filter_map(|job_id| actors.get(job_id))
        .filter(|actor| !actor.is_empty())
        .cloned()
        .collect()
}

fn parse_members(json: &str) -> Result<Vec<String>> {
    serde_json::from_str(json).map_err(|_| Error::new("CORRUPT_STATE"))
}

fn ensure_lineage_meta(conn: &Connection, initial: &OpenProjection) -> Result<()> {
    let defaults = [
        ("lineage_head_seq", initial.seq.to_string()),
        ("lineage_head_digest", initial.head_digest.clone()),
        (
            "lineage_schema_version",
            crate::open_wire::OPEN_SCHEMA_VERSION.to_string(),
        ),
        (
            "lineage_reducer_version",
            V1_OPEN_REDUCER_VERSION.to_string(),
        ),
        ("lineage_source_digest", initial.head_digest.clone()),
    ];
    for (key, value) in defaults {
        conn.execute(
            "INSERT OR IGNORE INTO open_v1_meta(key,value) VALUES (?1,?2)",
            params![key, value],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn records(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let sql = format!("SELECT json FROM {table} ORDER BY id");
    let mut statement = conn
        .prepare(&sql)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    rows.map(|row| row.map_err(|_| Error::new("STORAGE_ERROR")))
        .collect()
}

fn read_events(conn: &Connection) -> Result<Vec<OpenAcceptedEvent>> {
    let mut statement = conn
        .prepare("SELECT json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut events = Vec::new();
    for row in rows {
        let json = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
        let value = crate::wire::parse_json_persisted(json.as_bytes())?;
        events.push(serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?);
    }
    Ok(events)
}

/// Apply the first v2 event using exactly the assertion-time evidence that
/// cold replay will see. The caller pins the current projection with the
/// accepted prefix (or checks a read-only settlement preview against it).
fn apply_writer_event(
    conn: &Connection,
    projection: &mut OpenProjection,
    event: &OpenAcceptedEvent,
) -> Result<()> {
    let mut bindings = V1SubjectBindings::new();
    if projection.bound_fact_subjects.is_none() {
        let anchor = read_lineage_anchor(conn, read_initial_projection(conn)?, false)?;
        let (verified, v1_proof) =
            DeterministicOpenReplay.replay_with_v1_bindings(&anchor, &read_events(conn)?)?;
        if &verified != projection {
            return Err(Error::new("CORRUPT_STATE"));
        }
        bindings = v1_proof;
    }
    apply_event(projection, event, &mut bindings)
}

fn replay_from_conn(conn: &Connection, anchor: &LegacyAnchor) -> Result<OpenProjection> {
    let events = read_events(conn)?;
    let mut projection = DeterministicOpenReplay.replay_from(anchor, &events)?;
    attach_pending_jobs(conn, &mut projection)?;
    Ok(projection)
}

fn attach_pending_jobs(conn: &Connection, projection: &mut OpenProjection) -> Result<()> {
    let mut pending = conn
        .prepare("SELECT job_id,status FROM open_v1_pending_jobs ORDER BY job_id")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = pending
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    for row in rows {
        let (job_id, status) = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
        projection.pending_jobs.insert(job_id, status);
    }
    Ok(())
}

fn read_job_high_water(conn: &Connection) -> Result<u64> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT value FROM open_v1_meta WHERE key='job_high_water'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let mut high_water = existing
        .as_deref()
        .map(crate::parse_counter)
        .transpose()?
        .unwrap_or(0);
    for table in ["open_v1_jobs", "open_v1_pending_jobs"] {
        let column = if table == "open_v1_jobs" {
            "idempotency_key"
        } else {
            "job_id"
        };
        let mut statement = conn
            .prepare(&format!("SELECT {column} FROM {table}"))
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        for row in rows {
            let id = row.map_err(|_| Error::new("CORRUPT_STATE"))?;
            if let Some(number) = id.strip_prefix("open-job-") {
                high_water = high_water.max(crate::parse_counter(number)?);
            }
        }
    }
    Ok(high_water)
}

fn ensure_job_high_water(conn: &Connection) -> Result<()> {
    let high_water = read_job_high_water(conn)?;
    conn.execute(
        "INSERT OR REPLACE INTO open_v1_meta(key,value) VALUES ('job_high_water',?1)",
        params![high_water.to_string()],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn ensure_pending_candidate_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_v1_pending_jobs)")
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("CORRUPT_STATE"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    drop(statement);
    if !columns.iter().any(|column| column == "candidate_raw") {
        conn.execute(
            "ALTER TABLE open_v1_pending_jobs ADD COLUMN candidate_raw BLOB",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_pending_context_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_v1_pending_jobs)")
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("CORRUPT_STATE"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    drop(statement);
    if !columns
        .iter()
        .any(|column| column == "context_envelope_json")
    {
        conn.execute(
            "ALTER TABLE open_v1_pending_jobs ADD COLUMN context_envelope_json TEXT",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn read_projection(conn: &Connection) -> Result<OpenProjection> {
    let json: String = conn
        .query_row(
            "SELECT json FROM open_v1_projections WHERE id=0",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let value = crate::wire::parse_json_persisted(json.as_bytes())?;
    serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
}

fn reject_untrusted_action_facts(
    changes: &[OpenChange],
    trusted_mock_scenario: bool,
) -> Result<()> {
    for change in changes {
        if let OpenChange::FactAssert {
            predicate,
            object: _,
            qualifiers: _,
            ..
        } = change
            && matches!(
                predicate.as_str(),
                "owner"
                    | "ownership_transferred"
                    | "position"
                    | "position_changed"
                    | "affordance"
                    | "interaction_applied"
                    | "lock_state"
                    | "identity_authorization"
                    | "source_document_registered"
                    | "commitment_status"
                    | "identity_verified"
                    | "source_verified"
                    | "commitment_verified"
                    | "catalogue_checked"
                    | "source_dependency_applied"
                    | "commitment_dependency_applied"
            )
        {
            if !trusted_mock_scenario {
                return Err(Error::new("UNAUTHORIZED_ACTION_FACT"));
            }
        }
    }
    Ok(())
}

fn identifiers_for(change: &OpenChange, seq: u64) -> BTreeMap<String, String> {
    let suffix = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(change.op_key().as_bytes()))
    );
    let mut map = BTreeMap::new();
    match change {
        OpenChange::EntityCreate { local_ref, .. } => {
            map.insert("entity_id".into(), format!("entity-{seq}-{suffix}"));
            map.insert(local_ref.clone(), format!("entity-{seq}-{suffix}"));
        }
        OpenChange::FactAssert { .. } => {
            map.insert("fact_id".into(), format!("fact-{seq}-{suffix}"));
        }
        OpenChange::FactRetire { fact_ref, .. } => {
            map.insert("fact_id".into(), fact_ref.clone());
        }
        OpenChange::UtteranceRecord { .. } => {
            map.insert("utterance_id".into(), format!("utterance-{seq}-{suffix}"));
        }
        OpenChange::PrecedentAdd { .. } => {
            map.insert("precedent_id".into(), format!("precedent-{seq}-{suffix}"));
        }
        OpenChange::LocalRuleEnact { .. }
        | OpenChange::ActorActivate { .. }
        | OpenChange::ActionWait { .. } => {}
    }
    map
}

#[cfg(test)]
mod read_only_replay_tests {
    use super::*;
    use crate::product_demo::{ProductSession, init_session, replay_session};
    use crate::product_world::{PRODUCT_WORLD_ID, ProductWorldFixture};

    #[test]
    fn replay_snapshot_stays_at_one_head_when_writer_commits() {
        let root = std::env::temp_dir().join(format!(
            "realworld-replay-snapshot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        init_session(&root).unwrap();
        let path = root.join("open.sqlite");
        let setup = Connection::open(&path).unwrap();
        let mode: String = setup
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        drop(setup);
        let mut writer = ProductSession::open(&root, None).unwrap();
        let before = replay_session(&root).unwrap();
        let branch = before["branch_id"].as_str().unwrap();
        let fixture = ProductWorldFixture::for_world_id(PRODUCT_WORLD_ID).unwrap();
        let mut reader =
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert!(reader.execute("DELETE FROM open_v1_meta", []).is_err());
        let tx = reader.transaction().unwrap();
        // The first SELECT pins the WAL snapshot. Advance the real product
        // writer before reading the remaining replay inputs.
        verify_schema_version(&tx).unwrap();
        writer.handle_line("/wait");
        let after = replay_session(&root).unwrap();
        assert!(after["replayed_seq"].as_u64() > before["replayed_seq"].as_u64());
        let snapshot = read_replay_snapshot_from_conn(&tx, fixture.open_pack(), branch).unwrap();
        assert_eq!(
            snapshot.projection.seq,
            before["replayed_seq"].as_u64().unwrap()
        );
        let view = crate::product_view::read_replayed_player(&snapshot, &fixture).unwrap();
        assert_eq!(serde_json::to_value(view).unwrap(), before["player_view"]);
        tx.commit().unwrap();
        drop(reader);
        drop(writer);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod v15_authority_semantics_tests {
    // Retain the registered test paths used by the historical test ledger.
    use super::action_evaluation::authority_tests as cases;

    #[test]
    fn numeric_fact_sequence_controls_all_last_writer_maps_at_decimal_boundaries() {
        cases::numeric_fact_sequence_controls_all_last_writer_maps_at_decimal_boundaries();
    }

    #[test]
    fn identity_verification_requires_matching_authorization_record() {
        cases::identity_verification_requires_matching_authorization_record();
    }

    #[test]
    fn identity_handoff_changes_real_item_owner() {
        cases::identity_handoff_changes_real_item_owner();
    }

    #[test]
    fn source_verification_requires_resolvable_document_registration() {
        cases::source_verification_requires_resolvable_document_registration();
    }

    #[test]
    fn source_verification_accepts_exact_document_digest_and_version() {
        cases::source_verification_accepts_exact_document_digest_and_version();
    }

    #[test]
    fn source_verification_rejects_source_from_another_document() {
        cases::source_verification_rejects_source_from_another_document();
    }

    #[test]
    fn source_verification_rejects_wrong_digest_or_version() {
        cases::source_verification_rejects_wrong_digest_or_version();
    }

    #[test]
    fn source_verification_rejects_unseen_private_source() {
        cases::source_verification_rejects_unseen_private_source();
    }

    #[test]
    fn source_dependency_references_actual_document_and_source() {
        cases::source_dependency_references_actual_document_and_source();
    }

    #[test]
    fn source_dependency_fails_closed_when_registration_is_missing_after_verification() {
        cases::source_dependency_fails_closed_when_registration_is_missing_after_verification();
    }

    #[test]
    fn source_dependency_rejects_missing_scope_fields() {
        cases::source_dependency_rejects_missing_scope_fields();
    }

    #[test]
    fn source_verification_cannot_authorize_another_document_with_same_source_partner_item() {
        cases::source_verification_cannot_authorize_another_document_with_same_source_partner_item(
        );
    }

    #[test]
    fn source_dependency_requires_exact_material_document_digest_version() {
        cases::source_dependency_requires_exact_material_document_digest_version();
    }

    #[test]
    fn source_verification_cache_invalidates_when_registered_digest_changes() {
        cases::source_verification_cache_invalidates_when_registered_digest_changes();
    }

    #[test]
    fn source_verification_exact_binding_still_allows_matching_dependency() {
        cases::source_verification_exact_binding_still_allows_matching_dependency();
    }

    #[test]
    fn commitment_verification_reads_real_commitment_status() {
        cases::commitment_verification_reads_real_commitment_status();
    }

    #[test]
    fn commitment_verification_accepts_declared_commitment_id() {
        cases::commitment_verification_accepts_declared_commitment_id();
    }

    #[test]
    fn commitment_dependency_references_actual_commitment() {
        cases::commitment_dependency_references_actual_commitment();
    }

    #[test]
    fn generic_interaction_label_cannot_satisfy_domain_verification() {
        cases::generic_interaction_label_cannot_satisfy_domain_verification();
    }

    #[test]
    fn action_semantic_digest_includes_authority_ledgers_and_verified_results() {
        cases::action_semantic_digest_includes_authority_ledgers_and_verified_results();
    }

    #[test]
    fn projection_recovery_keeps_duplicate_labels_as_canonical_entities() {
        cases::projection_recovery_keeps_duplicate_labels_as_canonical_entities();
    }

    #[test]
    fn newly_created_unique_label_is_an_unambiguous_alias() {
        cases::newly_created_unique_label_is_an_unambiguous_alias();
    }

    #[test]
    fn newly_created_duplicate_labels_remain_unresolvable() {
        cases::newly_created_duplicate_labels_remain_unresolvable();
    }

    #[test]
    fn untrusted_commitment_status_fact_is_rejected_without_scenario_marker() {
        cases::untrusted_commitment_status_fact_is_rejected_without_scenario_marker();
    }

    #[test]
    fn untrusted_scenario_marker_cannot_write_commitment() {
        cases::untrusted_scenario_marker_cannot_write_commitment();
    }
}
