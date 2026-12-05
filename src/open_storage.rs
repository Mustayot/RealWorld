//! Separate WP4 SQLite store with atomic open event/projection side effects.

use crate::action::{ActionReplanner, MockActionReplanner, ReplanContext};
use crate::open_context::TrustedJobBinding;
use crate::open_context_envelope::HostContextEnvelopeV1;
use crate::open_domain::*;
use crate::open_jobs::OpenJobRecord;
use crate::open_reducer::{
    DeterministicOpenReplay, OpenReplay, apply_event, event_digest, normalized_data,
    visibility_observers,
};
use crate::open_research::ResearchCommitRequest;
use crate::open_semantics::ValidatedOpenChanges;
use crate::open_trusted::{
    DependencyCertificate, OPEN_TRUSTED_BATCH_VERSION, TrustedDispatchSetDraft,
    TrustedDispatchSetSeal, TrustedReadOnlyResult,
};
use crate::open_wire::{OpenChange, OpenObject, OpenObjectKind};
use crate::{Action, ActionIntent, Error, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::path::PathBuf;

#[path = "open_execution_storage.rs"]
mod execution;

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

#[derive(Debug, Clone, Default)]
struct ActionWorldSemantics {
    entities: BTreeMap<String, String>,
    positions: BTreeMap<String, String>,
    routes: BTreeMap<String, BTreeSet<String>>,
    owners: BTreeMap<String, String>,
    owner_prefixes: Vec<(String, String)>,
    affordances: BTreeMap<String, BTreeSet<String>>,
    lock_states: BTreeMap<String, String>,
    lock_keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionCheck {
    Accepted,
    Rejected(&'static str),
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
    action_world: ActionWorldSemantics,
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
        conn: Connection,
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
        preflight_registry_access(&conn, allow_registry_managed)?;
        if existing_only {
            // Check initialization on the same non-creating connection before
            // any schema maintenance; an empty file is not a valid save.
            verify_schema_version(&conn)?;
        }
        conn.execute_batch(OPEN_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        ensure_pending_candidate_column(&conn)?;
        ensure_pending_context_column(&conn)?;
        let existing_schema: Option<String> = conn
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
            ensure_control_meta(&conn, allow_registry_managed)?;
            verify_existing_identity(&conn, world_id, branch_id, pack_digest)?;
            let mut initial_projection = read_initial_projection(&conn)?;
            ensure_lineage_meta(&conn, &initial_projection)?;
            let anchor = read_lineage_anchor(&conn, initial_projection, false)?;
            initial_projection = anchor.initial_projection.clone();
            verify_replayed_projection(&conn, &anchor)?;
            let run_epoch = crate::parse_counter(&meta_value(&conn, "run_epoch")?)?;
            let writer_generation = crate::parse_counter(&meta_value(&conn, "writer_generation")?)?;
            let paused = parse_bool_meta(&meta_value(&conn, "paused")?)?;
            let registry_managed = parse_bool_meta(&meta_value(&conn, "registry_managed")?)?;
            if registry_managed && !allow_registry_managed {
                return Err(Error::new("REGISTRY_REQUIRED"));
            }
            ensure_job_high_water(&conn)?;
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
                action_world: action_world_semantics(pack),
            });
        }
        if existing_only {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let projection = OpenProjection::new(world_id, branch_id, pack_digest);
        let json = serde_json::to_string(&projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let digest = projection.semantic_digest()?;
        conn.execute(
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
            conn.execute(
                "INSERT OR REPLACE INTO open_v1_meta (key,value) VALUES (?1,?2)",
                params![key, value],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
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
            action_world: action_world_semantics(pack),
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
        let mut initial = anchor.initial_projection.clone();
        initial.seq = anchor.head_seq;
        initial.head_digest = anchor.head_digest.clone();
        let initial_json =
            serde_json::to_string(&initial).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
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
        let state = ActionSemanticState::from_projection(&projection, &self.action_world);
        if state.entities.get(lock_id).map(String::as_str) != Some("lock") {
            return Ok(None);
        }
        Ok(state.lock_states.get(lock_id).map(|lock_state| {
            serde_json::json!({
                "lock_id": lock_id,
                "lock_state": lock_state,
                "visibility": "public",
                "source": "persisted_core_typed_state"
            })
        }))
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
            normalized_changes: normalized,
            resolved_refs: event_resolved_refs,
            visibility_receipts: Vec::new(),
            visibility_receipt_observers: BTreeMap::new(),
            expected_pre_state_digest: current.semantic_digest()?,
            post_state_digest: String::new(),
            previous_event_digest: current.head_digest.clone(),
            event_digest: String::new(),
            reducer_version: OPEN_REDUCER_VERSION.into(),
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
        apply_event(&mut after, &event)?;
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
        if let Some(members_json) = tx
            .query_row(
                "SELECT members_json FROM open_v1_candidate_groups WHERE group_id=?1",
                params![group_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        {
            let members = parse_members(&members_json)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(fence) = fence {
                fence.release()?;
            }
            return Ok(members);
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
        let mut action_state = ActionSemanticState::from_projection(&current, &self.action_world);
        let previous = current.head_digest.clone();
        let mut action_changes = Vec::new();
        let mut action_step_results = Vec::new();
        let mut action_wait_total_ms = 0u64;
        let mut stopped_after_rejection = false;
        let mut replan_status = "none";
        let mut replan_attempts = 0usize;
        let mut replan_plans: Vec<(String, String, u64, Vec<String>)> = Vec::new();
        if action_intent.is_some() {
            reject_untrusted_action_facts(validated.changes(), trusted_mock_scenario)?;
            let actor_identity_changes = validated
                .changes()
                .iter()
                .filter(|change| {
                    matches!(
                        change,
                        OpenChange::EntityCreate { semantic_kind, .. }
                            if semantic_kind == "actor"
                    )
                })
                .cloned()
                .collect::<Vec<_>>();
            action_state.apply_changes(&actor_identity_changes, seq)?;
        }
        if let (Some(intent), Some(actor_ref)) =
            (action_intent.as_ref(), binding.actor_id_or_none.as_deref())
        {
            let replanner = MockActionReplanner;
            let mut pending_steps = intent
                .topological_order()
                .into_iter()
                .map(|step_id| {
                    intent
                        .step(&step_id)
                        .cloned()
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))
                })
                .collect::<Result<Vec<_>>>()?;
            let mut accepted_step_ids = Vec::new();
            loop {
                let mut rejected = None;
                for (step_index, step) in pending_steps.iter().enumerate() {
                    if matches!(step.action, Action::Clarify { .. }) {
                        return Err(Error::new("NEEDS_CLARIFICATION"));
                    }
                    if matches!(step.action, Action::Unknown) {
                        return Err(Error::new("UNSUPPORTED_ACTION"));
                    }
                    match action_state.check_and_apply(actor_ref, &step.action) {
                        ActionCheck::Accepted => {}
                        ActionCheck::Rejected(reason_code) => {
                            action_step_results.push((
                                step.step_id.clone(),
                                "rejected".to_string(),
                                reason_code.to_string(),
                                0,
                            ));
                            stopped_after_rejection = true;
                            rejected = Some((step_index, step.clone(), reason_code.to_string()));
                            break;
                        }
                    }
                    match &step.action {
                        Action::Wait { duration_ms } => {
                            action_wait_total_ms = action_wait_total_ms
                                .checked_add(*duration_ms)
                                .ok_or_else(|| Error::new("OVERFLOW"))?;
                            action_changes.push(OpenChange::ActionWait {
                                op_key: format!("action-step-{}", step.step_id),
                                source_refs: validated.source_refs().to_vec(),
                                actor_ref: actor_ref.into(),
                                duration_ms: *duration_ms,
                            });
                            action_step_results.push((
                                step.step_id.clone(),
                                "accepted".to_string(),
                                "WAIT_APPLIED".to_string(),
                                *duration_ms,
                            ));
                        }
                        Action::Communicate {
                            recipient_ids,
                            channel,
                            speech_text,
                        } => {
                            action_changes.push(OpenChange::UtteranceRecord {
                                op_key: format!("action-step-{}", step.step_id),
                                source_refs: validated.source_refs().to_vec(),
                                speaker_ref: actor_ref.into(),
                                speaker_job_ref: binding.job_id.clone(),
                                listener_refs: recipient_ids.clone(),
                                channel: channel.clone(),
                                exact_text: speech_text.clone(),
                            });
                            action_step_results.push((
                                step.step_id.clone(),
                                "accepted".to_string(),
                                "COMMUNICATE_APPLIED".to_string(),
                                0,
                            ));
                        }
                        Action::Move { destination_id } => {
                            // A move is a scheduled world action, not an
                            // instantaneous database rewrite.  Keep the
                            // authoritative reducer as the only writer, but
                            // advance product simulation time by the same
                            // one-minute action envelope used by the live
                            // product route.
                            action_wait_total_ms = action_wait_total_ms
                                .checked_add(60_000)
                                .ok_or_else(|| Error::new("OVERFLOW"))?;
                            action_changes.push(OpenChange::FactAssert {
                                op_key: format!("action-step-{}", step.step_id),
                                source_refs: validated.source_refs().to_vec(),
                                subject_ref: actor_ref.into(),
                                predicate: "position_changed".into(),
                                object: OpenObject {
                                    kind: OpenObjectKind::Ref,
                                    value: destination_id.clone(),
                                },
                                qualifiers: BTreeMap::from([(
                                    "action_step".into(),
                                    step.step_id.clone(),
                                )]),
                            });
                            action_step_results.push((
                                step.step_id.clone(),
                                "accepted".to_string(),
                                "MOVE_APPLIED".to_string(),
                                0,
                            ));
                        }
                        Action::Transfer {
                            item_id,
                            to_actor_id,
                        } => {
                            let mut qualifiers =
                                BTreeMap::from([("action_step".into(), step.step_id.clone())]);
                            if action_state.verified_identities.contains(&(
                                actor_ref.to_string(),
                                to_actor_id.clone(),
                                item_id.clone(),
                            )) {
                                qualifiers.extend([
                                    ("domain_result".into(), "identity_handoff".into()),
                                    ("partner_id".into(), to_actor_id.clone()),
                                    ("critical_item_id".into(), item_id.clone()),
                                ]);
                            }
                            action_changes.push(OpenChange::FactAssert {
                                op_key: format!("action-step-{}", step.step_id),
                                source_refs: validated.source_refs().to_vec(),
                                subject_ref: item_id.clone(),
                                predicate: "ownership_transferred".into(),
                                object: OpenObject {
                                    kind: OpenObjectKind::Ref,
                                    value: to_actor_id.clone(),
                                },
                                qualifiers,
                            });
                            action_step_results.push((
                                step.step_id.clone(),
                                "accepted".to_string(),
                                "TRANSFER_APPLIED".to_string(),
                                0,
                            ));
                        }
                        Action::Interact { target_id, .. } => {
                            let (predicate, object, qualifiers) = action_state.action_fact(
                                actor_ref,
                                step.step_id.as_str(),
                                &step.action,
                            );
                            let reason_code = if predicate == "lock_state" {
                                "LOCK_UNLOCKED"
                            } else {
                                "INTERACT_APPLIED"
                            };
                            action_changes.push(OpenChange::FactAssert {
                                op_key: format!("action-step-{}", step.step_id),
                                source_refs: validated.source_refs().to_vec(),
                                subject_ref: target_id.clone(),
                                predicate,
                                object,
                                qualifiers,
                            });
                            action_step_results.push((
                                step.step_id.clone(),
                                "accepted".to_string(),
                                reason_code.to_string(),
                                0,
                            ));
                        }
                        Action::Clarify { .. } | Action::Unknown => unreachable!("checked above"),
                    }
                    accepted_step_ids.push(step.step_id.clone());
                }
                let Some((rejected_index, rejected_step, rejection_code)) = rejected else {
                    if replan_attempts > 0 {
                        replan_status = "partial_replanned";
                    }
                    break;
                };
                if replan_attempts >= 2 {
                    replan_status = "max_attempts";
                    break;
                }
                let context = ReplanContext {
                    actor_id: actor_ref.into(),
                    current_state_digest: action_state.digest()?,
                    accepted_step_ids: accepted_step_ids.clone(),
                    rejected_step_id: rejected_step.step_id.clone(),
                    rejection_code,
                    remaining_goal: format!("complete action intent {}", intent.intent_id),
                    remaining_steps: pending_steps
                        .iter()
                        .skip(rejected_index + 1)
                        .cloned()
                        .collect(),
                };
                replan_attempts += 1;
                let Some(new_steps) = replanner.propose(&context)? else {
                    replan_status = "no_alternative";
                    break;
                };
                validate_replan_steps(&new_steps, &accepted_step_ids)?;
                let plan_id = format!("replan-{}-{}", intent.intent_id, replan_attempts);
                replan_plans.push((
                    plan_id,
                    rejected_step.step_id,
                    replan_attempts as u64,
                    new_steps.iter().map(|step| step.step_id.clone()).collect(),
                ));
                pending_steps = new_steps;
            }
        }
        let action_sim_time_after = current
            .sim_time_ms
            .checked_add(action_wait_total_ms)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let mut resolved_refs: BTreeMap<String, String> = BTreeMap::new();
        let mut normalized = Vec::new();
        for change in validated.changes().iter().chain(action_changes.iter()) {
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
            normalized_changes: normalized,
            resolved_refs: event_resolved_refs,
            visibility_receipts: Vec::new(),
            visibility_receipt_observers: BTreeMap::new(),
            expected_pre_state_digest: current.semantic_digest()?,
            post_state_digest: String::new(),
            previous_event_digest: previous,
            event_digest: String::new(),
            reducer_version: OPEN_REDUCER_VERSION.into(),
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
        apply_event(&mut after, &event)?;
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
                let semantic_lock_id = intent.topological_order().into_iter().find_map(|step_id| {
                    intent.step(&step_id).and_then(|step| match &step.action {
                        Action::Interact { target_id, .. } => Some(target_id.clone()),
                        _ => None,
                    })
                });
                let typed_lock_state = semantic_lock_id
                    .as_deref()
                    .and_then(|lock_id| action_state.lock_states.get(lock_id))
                    .cloned();
                let typed_lock_transition = action_state.last_lock_transition.as_ref().map(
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
                let execution_status = if !action_step_results.is_empty()
                    && action_step_results
                        .iter()
                        .all(|(_, status, _, _)| status == "accepted")
                {
                    "executed"
                } else if replan_status == "partial_replanned"
                    && action_step_results
                        .iter()
                        .any(|(_, status, _, _)| status == "accepted")
                {
                    "partial_replanned"
                } else if stopped_after_rejection
                    && action_step_results
                        .iter()
                        .any(|(_, status, _, _)| status == "accepted")
                {
                    "partial"
                } else {
                    "rejected"
                };
                let step_results = action_step_results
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
                let replans = replan_plans
                    .iter()
                    .map(|(plan_id, source_rejected_step, attempt, step_ids)| {
                        let step_id_set: BTreeSet<&str> =
                            step_ids.iter().map(String::as_str).collect();
                        let step_results = action_step_results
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
                    "replan_status": replan_status,
                    "stopped_after_rejection": stopped_after_rejection,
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
        normalized_changes: normalized,
        resolved_refs: event_resolved_refs,
        visibility_receipts: Vec::new(),
        visibility_receipt_observers: BTreeMap::new(),
        expected_pre_state_digest: current.semantic_digest()?,
        post_state_digest: String::new(),
        previous_event_digest: previous,
        event_digest: String::new(),
        reducer_version: OPEN_REDUCER_VERSION.into(),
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
    apply_event(&mut after, &event)?;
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
        reducer_version: read("lineage_reducer_version", OPEN_REDUCER_VERSION.to_string())?,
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
    if anchor.schema_version != crate::open_wire::OPEN_SCHEMA_VERSION
        || anchor.reducer_version != OPEN_REDUCER_VERSION
    {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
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
        ("lineage_reducer_version", OPEN_REDUCER_VERSION.to_string()),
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

fn action_world_semantics(pack: &crate::WorldPackSnapshot) -> ActionWorldSemantics {
    let mut semantics = ActionWorldSemantics::default();
    for rule in &pack.rules {
        if let Some(value) = rule.rule_ref.strip_prefix("entity:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(kind), Some(entity_id)) = (parts.next(), parts.next()) {
                if !kind.is_empty() && !entity_id.is_empty() {
                    semantics
                        .entities
                        .insert(entity_id.to_string(), kind.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("position:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(actor_id), Some(location_id)) = (parts.next(), parts.next()) {
                if !actor_id.is_empty() && !location_id.is_empty() {
                    semantics
                        .positions
                        .insert(actor_id.to_string(), location_id.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("route:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(from), Some(to)) = (parts.next(), parts.next()) {
                if !from.is_empty() && !to.is_empty() {
                    semantics
                        .routes
                        .entry(from.to_string())
                        .or_default()
                        .insert(to.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("owner:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(item_id), Some(owner_id)) = (parts.next(), parts.next()) {
                if !item_id.is_empty() && !owner_id.is_empty() {
                    semantics
                        .entities
                        .insert(item_id.to_string(), "item".into());
                    semantics
                        .owners
                        .insert(item_id.to_string(), owner_id.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("owner-prefix:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(prefix), Some(owner_id)) = (parts.next(), parts.next()) {
                if !prefix.is_empty() && !owner_id.is_empty() {
                    semantics
                        .owner_prefixes
                        .push((prefix.to_string(), owner_id.to_string()));
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("affordance:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(target_id), Some(affordance_id)) = (parts.next(), parts.next()) {
                if !target_id.is_empty() && !affordance_id.is_empty() {
                    semantics
                        .affordances
                        .entry(target_id.to_string())
                        .or_default()
                        .insert(affordance_id.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("lock-state:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(lock_id), Some(state)) = (parts.next(), parts.next()) {
                if !lock_id.is_empty() && matches!(state, "locked" | "unlocked") {
                    semantics
                        .entities
                        .entry(lock_id.to_string())
                        .or_insert_with(|| "lock".into());
                    semantics
                        .lock_states
                        .insert(lock_id.to_string(), state.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("lock-key:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(lock_id), Some(key_id)) = (parts.next(), parts.next()) {
                if !lock_id.is_empty() && !key_id.is_empty() {
                    semantics
                        .lock_keys
                        .insert(lock_id.to_string(), key_id.to_string());
                }
            }
        }
    }
    semantics
}

#[derive(Debug, Clone)]
struct ActionSemanticState {
    entities: BTreeMap<String, String>,
    entity_aliases: BTreeMap<String, String>,
    positions: BTreeMap<String, String>,
    routes: BTreeMap<String, BTreeSet<String>>,
    owners: BTreeMap<String, String>,
    owner_prefixes: Vec<(String, String)>,
    affordances: BTreeMap<String, BTreeSet<String>>,
    lock_states: BTreeMap<String, String>,
    lock_keys: BTreeMap<String, String>,
    last_lock_transition: Option<(String, String, String, String)>,
    identity_authorizations: BTreeSet<(String, String, String)>,
    source_documents: BTreeMap<(String, String, String), SourceDocumentRegistration>,
    commitments: BTreeMap<String, CommitmentRegistration>,
    verified_identities: BTreeSet<(String, String, String)>,
    verified_sources: BTreeSet<SourceVerificationKey>,
    verified_commitments: BTreeSet<(String, String, String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SourceDocumentRegistration {
    document_id: String,
    material_id: String,
    critical_item_id: String,
    material_digest: String,
    probe_domain: String,
    version: String,
    visibility: String,
    digest: String,
}

type SourceVerificationKey = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
);

fn source_verification_key_from_qualifiers(
    subject: &str,
    qualifiers: &BTreeMap<String, String>,
) -> Option<SourceVerificationKey> {
    Some((
        qualifiers
            .get("actor_id")
            .map(String::as_str)
            .unwrap_or(subject)
            .to_string(),
        qualifiers.get("partner_id")?.clone(),
        qualifiers.get("item_id")?.clone(),
        qualifiers.get("source_ref")?.clone(),
        qualifiers.get("probe_domain")?.clone(),
        qualifiers.get("document_id")?.clone(),
        qualifiers.get("material_id")?.clone(),
        qualifiers.get("material_digest")?.clone(),
        qualifiers.get("source_version")?.clone(),
        qualifiers.get("source_digest")?.clone(),
    ))
}

fn source_verification_key_from_arguments(
    actor_id: &str,
    arguments: &BTreeMap<String, String>,
) -> Option<SourceVerificationKey> {
    if actor_id.trim().is_empty() {
        return None;
    }
    let argument = |name: &str| {
        arguments
            .get(name)
            .filter(|value| !value.trim().is_empty())
            .cloned()
    };
    Some((
        actor_id.to_string(),
        argument("partner_id")?,
        argument("critical_item_id")?,
        argument("source_ref")?,
        argument("probe_domain")?,
        argument("document_id")?,
        argument("material_id")?,
        argument("material_digest")?,
        argument("source_version")?,
        argument("source_digest")?,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CommitmentRegistration {
    actor_id: String,
    recipient_id: String,
    unit_id: String,
    status: String,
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

fn validate_replan_steps(steps: &[crate::ActionStep], accepted_step_ids: &[String]) -> Result<()> {
    if steps.is_empty() || steps.len() > 4 {
        return Err(Error::new("INVALID_REPLAN"));
    }
    let accepted: BTreeSet<&str> = accepted_step_ids.iter().map(String::as_str).collect();
    let mut ids = BTreeSet::new();
    for step in steps {
        if !ids.insert(step.step_id.as_str()) || accepted.contains(step.step_id.as_str()) {
            return Err(Error::new("INVALID_REPLAN"));
        }
        if matches!(step.action, Action::Clarify { .. } | Action::Unknown) {
            return Err(Error::new("INVALID_REPLAN"));
        }
    }
    ActionIntent::with_id("mock-replan-validation", steps.to_vec())
        .map(|_| ())
        .map_err(|_| Error::new("INVALID_REPLAN"))
}

fn fact_event_order(fact: &OpenFact) -> (u64, &str) {
    let sequence = fact
        .fact_id
        .strip_prefix("fact-")
        .and_then(|rest| rest.split_once('-'))
        .and_then(|(sequence, _)| sequence.parse::<u64>().ok())
        .unwrap_or(0);
    (sequence, fact.fact_id.as_str())
}

impl ActionSemanticState {
    fn from_projection(projection: &OpenProjection, world: &ActionWorldSemantics) -> Self {
        let mut state = Self {
            entities: world.entities.clone(),
            entity_aliases: BTreeMap::new(),
            positions: world.positions.clone(),
            routes: world.routes.clone(),
            owners: world.owners.clone(),
            owner_prefixes: world.owner_prefixes.clone(),
            affordances: world.affordances.clone(),
            lock_states: world.lock_states.clone(),
            lock_keys: world.lock_keys.clone(),
            last_lock_transition: None,
            identity_authorizations: BTreeSet::new(),
            source_documents: BTreeMap::new(),
            commitments: BTreeMap::new(),
            verified_identities: BTreeSet::new(),
            verified_sources: BTreeSet::new(),
            verified_commitments: BTreeSet::new(),
        };
        for (entity_id, entity) in &projection.entities {
            state
                .entities
                .insert(entity_id.clone(), entity.semantic_kind.clone());
        }
        let mut label_counts = BTreeMap::<&str, usize>::new();
        for entity in projection.entities.values() {
            if !entity.label.is_empty() {
                *label_counts.entry(entity.label.as_str()).or_default() += 1;
            }
        }
        for (entity_id, entity) in &projection.entities {
            if label_counts.get(entity.label.as_str()) == Some(&1)
                && !entity.label.is_empty()
                && !state.entities.contains_key(&entity.label)
            {
                state
                    .entity_aliases
                    .insert(entity.label.clone(), entity_id.clone());
            }
        }
        // `current_facts` is persisted as a BTreeMap keyed by fact_id, while
        // fact_id embeds the authoritative accepted-event sequence as a
        // decimal string (`fact-{seq}-{digest}`).  Iterating the map directly
        // therefore makes `fact-9-*` overwrite `fact-10-*`.  Materialize every
        // mutable predicate in numeric event order; the historical facts and
        // their IDs remain unchanged on disk.
        let mut facts = projection
            .current_facts
            .values()
            .filter(|fact| !fact.retired)
            .collect::<Vec<_>>();
        facts.sort_by(|left, right| {
            fact_event_order(left)
                .cmp(&fact_event_order(right))
                .then_with(|| left.fact_id.cmp(&right.fact_id))
        });
        for fact in facts {
            let subject = state.canonical_entity_ref(&fact.subject_ref).to_string();
            state.absorb_fact(
                &fact.fact_id,
                &subject,
                &fact.predicate,
                &fact.object.kind,
                &fact.object.value,
                &fact.qualifiers,
            );
        }
        state
    }

    fn canonical_entity_ref<'a>(&'a self, reference: &'a str) -> &'a str {
        self.entity_aliases
            .get(reference)
            .map(String::as_str)
            .unwrap_or(reference)
    }

    fn digest(&self) -> Result<String> {
        let source_documents = self
            .source_documents
            .iter()
            .map(|((source_ref, probe_domain, document_id), registration)| {
                serde_json::json!({
                    "source_ref": source_ref,
                    "probe_domain": probe_domain,
                    "document_id": document_id,
                    "registration": registration,
                })
            })
            .collect::<Vec<_>>();
        let value = serde_json::json!({
            "entities": self.entities,
            "positions": self.positions,
            "owners": self.owners,
            "owner_prefixes": self.owner_prefixes,
            "affordances": self.affordances,
            "lock_states": self.lock_states,
            "lock_keys": self.lock_keys,
            "identity_authorizations": self.identity_authorizations,
            "source_documents": source_documents,
            "commitments": self.commitments,
            "verified_identities": self.verified_identities,
            "verified_sources": self.verified_sources,
            "verified_commitments": self.verified_commitments,
        });
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&value)?))
        ))
    }

    fn apply_changes(&mut self, changes: &[OpenChange], seq: u64) -> Result<()> {
        let mut resolved = BTreeMap::new();
        let mut created_labels: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for change in changes {
            let refs = identifiers_for(change, seq);
            for (key, value) in refs {
                if key.starts_with('$') {
                    resolved.insert(key, value);
                }
            }
            match change {
                OpenChange::EntityCreate {
                    local_ref,
                    semantic_kind,
                    label,
                    ..
                } => {
                    let entity_id = resolved
                        .get(local_ref)
                        .cloned()
                        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                    self.entities
                        .insert(entity_id.clone(), semantic_kind.clone());
                    if !label.is_empty() {
                        created_labels
                            .entry(label.clone())
                            .or_default()
                            .push(entity_id);
                    }
                }
                OpenChange::FactAssert {
                    subject_ref,
                    predicate,
                    object,
                    qualifiers,
                    ..
                } => {
                    let subject = resolve_action_ref(subject_ref, &resolved)?;
                    let subject = self.canonical_entity_ref(&subject).to_string();
                    let object_value = resolve_action_ref(&object.value, &resolved)?;
                    let fact_id = resolved
                        .get("fact_id")
                        .map(String::as_str)
                        .unwrap_or_default();
                    self.absorb_fact(
                        fact_id,
                        &subject,
                        predicate,
                        &object.kind,
                        &object_value,
                        qualifiers,
                    );
                }
                OpenChange::FactRetire { .. }
                | OpenChange::UtteranceRecord { .. }
                | OpenChange::PrecedentAdd { .. }
                | OpenChange::ActorActivate { .. }
                | OpenChange::ActionWait { .. } => {}
            }
        }
        for (label, entity_ids) in created_labels {
            self.entity_aliases.remove(&label);
            if entity_ids.len() == 1
                && !self.entities.contains_key(&label)
                && !self.entity_aliases.contains_key(&label)
            {
                self.entity_aliases
                    .insert(label, entity_ids.into_iter().next().unwrap());
            }
        }
        Ok(())
    }

    fn absorb_fact(
        &mut self,
        fact_id: &str,
        subject: &str,
        predicate: &str,
        _object_kind: &OpenObjectKind,
        object: &str,
        qualifiers: &BTreeMap<String, String>,
    ) {
        match predicate {
            "position" | "position_changed" => {
                self.positions
                    .insert(subject.to_string(), object.to_string());
            }
            "owner" | "ownership_transferred" => {
                let owner = object
                    .split_once("->")
                    .map(|(_, owner)| owner)
                    .unwrap_or(object);
                self.owners.insert(subject.to_string(), owner.to_string());
            }
            "affordance" | "interaction_applied" => {
                self.affordances
                    .entry(subject.to_string())
                    .or_default()
                    .insert(object.to_string());
            }
            "lock_state" => {
                if matches!(object, "locked" | "unlocked") {
                    self.lock_states
                        .insert(subject.to_string(), object.to_string());
                }
            }
            "identity_authorization"
                if qualifiers.get("status").map(String::as_str) == Some("authorized") =>
            {
                if let Some(item_id) = qualifiers.get("item_id") {
                    self.identity_authorizations.insert((
                        qualifiers
                            .get("partner_id")
                            .map(String::as_str)
                            .unwrap_or(subject)
                            .to_string(),
                        object.to_string(),
                        self.canonical_entity_ref(item_id).to_string(),
                    ));
                }
            }
            "source_document_registered" => {
                if let (
                    Some(document_id),
                    Some(material_id),
                    Some(critical_item_id),
                    Some(material_digest),
                    Some(probe_domain),
                    Some(version),
                    Some(visibility),
                ) = (
                    qualifiers.get("document_id"),
                    qualifiers.get("material_id"),
                    qualifiers.get("critical_item_id"),
                    qualifiers.get("material_digest"),
                    qualifiers.get("probe_domain"),
                    qualifiers.get("version"),
                    qualifiers.get("visibility"),
                ) {
                    let source_ref = qualifiers
                        .get("source_ref")
                        .map(String::as_str)
                        .unwrap_or(subject);
                    self.source_documents.insert(
                        (
                            source_ref.to_string(),
                            probe_domain.clone(),
                            document_id.clone(),
                        ),
                        SourceDocumentRegistration {
                            document_id: document_id.clone(),
                            material_id: material_id.clone(),
                            critical_item_id: critical_item_id.clone(),
                            material_digest: material_digest.clone(),
                            probe_domain: probe_domain.clone(),
                            version: version.clone(),
                            visibility: visibility.clone(),
                            digest: object.to_string(),
                        },
                    );
                }
            }
            "commitment_status" => {
                if let (Some(actor_id), Some(recipient_id), Some(unit_id)) = (
                    qualifiers.get("actor_id"),
                    qualifiers.get("recipient_id"),
                    qualifiers.get("unit_id"),
                ) {
                    let registration = CommitmentRegistration {
                        actor_id: actor_id.clone(),
                        recipient_id: recipient_id.clone(),
                        unit_id: unit_id.clone(),
                        status: object.to_string(),
                    };
                    self.commitments
                        .insert(fact_id.to_string(), registration.clone());
                    if let Some(commitment_id) = qualifiers.get("commitment_id") {
                        self.commitments.insert(commitment_id.clone(), registration);
                    }
                }
            }
            "identity_verified" => {
                if let (Some(partner_id), Some(item_id)) =
                    (qualifiers.get("partner_id"), qualifiers.get("item_id"))
                {
                    self.verified_identities.insert((
                        qualifiers
                            .get("actor_id")
                            .map(String::as_str)
                            .unwrap_or(subject)
                            .to_string(),
                        partner_id.clone(),
                        self.canonical_entity_ref(item_id).to_string(),
                    ));
                }
            }
            "source_verified" => {
                if let Some(key) = source_verification_key_from_qualifiers(subject, qualifiers) {
                    self.verified_sources.insert(key);
                }
            }
            "commitment_verified" => {
                if let (Some(partner_id), Some(item_id), Some(commitment_id)) = (
                    qualifiers.get("partner_id"),
                    qualifiers.get("item_id"),
                    qualifiers.get("commitment_id"),
                ) {
                    self.verified_commitments.insert((
                        qualifiers
                            .get("actor_id")
                            .map(String::as_str)
                            .unwrap_or(subject)
                            .to_string(),
                        partner_id.clone(),
                        item_id.clone(),
                        commitment_id.clone(),
                    ));
                }
            }
            _ => {}
        }
    }

    fn check_and_apply(&mut self, actor_id: &str, action: &Action) -> ActionCheck {
        self.last_lock_transition = None;
        match action {
            Action::Move { destination_id } => {
                if self
                    .entities
                    .get(destination_id)
                    .is_none_or(|kind| kind != "location")
                {
                    return ActionCheck::Rejected("INVALID_MOVE_TARGET");
                }
                if let Some(source) = self.positions.get(actor_id)
                    && let Some(destinations) = self.routes.get(source)
                    && !destinations.contains(destination_id)
                {
                    return ActionCheck::Rejected("INVALID_ROUTE");
                }
                self.positions
                    .insert(actor_id.to_string(), destination_id.clone());
                ActionCheck::Accepted
            }
            Action::Transfer {
                item_id,
                to_actor_id,
            } => {
                let canonical_item_id = self.canonical_entity_ref(item_id);
                let canonical_to_actor_id = self.canonical_entity_ref(to_actor_id);
                let is_registered_item = self
                    .entities
                    .get(canonical_item_id)
                    .is_some_and(|kind| kind == "item")
                    || self.owner_prefixes.iter().any(|(prefix, _)| {
                        canonical_item_id.starts_with(prefix) || item_id.starts_with(prefix)
                    });
                if !is_registered_item {
                    return ActionCheck::Rejected("INVALID_TRANSFER_ITEM");
                }
                if self
                    .entities
                    .get(canonical_to_actor_id)
                    .is_none_or(|kind| kind != "actor")
                {
                    return ActionCheck::Rejected("INVALID_TRANSFER_RECIPIENT");
                }
                let owner = self
                    .owners
                    .get(canonical_item_id)
                    .map(String::as_str)
                    .or_else(|| {
                        self.owner_prefixes
                            .iter()
                            .find(|(prefix, _)| {
                                canonical_item_id.starts_with(prefix) || item_id.starts_with(prefix)
                            })
                            .map(|(_, owner)| owner.as_str())
                    });
                if owner != Some(actor_id) {
                    return ActionCheck::Rejected("UNAUTHORIZED_TRANSFER");
                }
                if self
                    .identity_authorizations
                    .iter()
                    .any(|(_, _, authorized_item)| {
                        self.canonical_entity_ref(authorized_item) == canonical_item_id
                    })
                    && !self.verified_identities.contains(&(
                        actor_id.to_string(),
                        canonical_to_actor_id.to_string(),
                        canonical_item_id.to_string(),
                    ))
                {
                    return ActionCheck::Rejected("UNVERIFIED_IDENTITY_HANDOFF");
                }
                self.owners.insert(
                    canonical_item_id.to_string(),
                    canonical_to_actor_id.to_string(),
                );
                ActionCheck::Accepted
            }
            Action::Interact {
                target_id,
                affordance_id,
                arguments,
            } => {
                if !self.entities.contains_key(target_id) {
                    return ActionCheck::Rejected("INVALID_INTERACTION_TARGET");
                }
                if !self
                    .affordances
                    .get(target_id)
                    .is_some_and(|ids| ids.contains(affordance_id))
                {
                    return ActionCheck::Rejected("INVALID_AFFORDANCE");
                }
                match affordance_id.as_str() {
                    "use_lawful_key_on_established_lock" => {
                        if self.entities.get(target_id).map(String::as_str) != Some("lock") {
                            // Preserve the frozen WL-A plumbing probe, whose
                            // historical action targets the archive location
                            // and intentionally has no typed lock fixture.
                            return ActionCheck::Accepted;
                        }
                        let Some(lock_state) = self.lock_states.get(target_id).cloned() else {
                            return ActionCheck::Rejected("LOCK_STATE_NOT_REGISTERED");
                        };
                        if lock_state != "locked" {
                            return ActionCheck::Rejected("LOCK_ALREADY_UNLOCKED");
                        }
                        let Some(key_id) = self.lock_keys.get(target_id).cloned() else {
                            return ActionCheck::Rejected("KEY_NOT_REGISTERED");
                        };
                        if self.entities.get(&key_id).map(String::as_str) != Some("item")
                            || !self.owners.contains_key(&key_id)
                        {
                            return ActionCheck::Rejected("KEY_NOT_REGISTERED");
                        }
                        if self.owners.get(&key_id).map(String::as_str) != Some(actor_id) {
                            return ActionCheck::Rejected("KEY_NOT_OWNED");
                        }
                        self.lock_states
                            .insert(target_id.clone(), "unlocked".into());
                        self.last_lock_transition =
                            Some((target_id.clone(), key_id, lock_state, "unlocked".into()));
                    }
                    "verify_identity" => {
                        let partner_id = arguments.get("partner_id");
                        let item_id = arguments.get("critical_item_id");
                        if partner_id.is_none_or(String::is_empty)
                            || item_id.is_none_or(String::is_empty)
                            || !self.identity_authorizations.contains(&(
                                partner_id.cloned().unwrap_or_default(),
                                actor_id.to_string(),
                                item_id.cloned().unwrap_or_default(),
                            ))
                        {
                            return ActionCheck::Rejected("IDENTITY_AUTHORIZATION_NOT_FOUND");
                        }
                    }
                    "verify_source" => {
                        let Some(source_ref) = arguments.get("source_ref") else {
                            return ActionCheck::Rejected("SOURCE_REFERENCE_REQUIRED");
                        };
                        let Some(document_id) = arguments.get("document_id") else {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_REQUIRED");
                        };
                        let probe_domain =
                            arguments.get("probe_domain").cloned().unwrap_or_default();
                        let Some(document) = self.source_documents.get(&(
                            source_ref.clone(),
                            probe_domain.clone(),
                            document_id.clone(),
                        )) else {
                            return ActionCheck::Rejected(
                                if self.source_documents.keys().any(
                                    |(registered_source, registered_domain, _)| {
                                        registered_source == source_ref
                                            && registered_domain == &probe_domain
                                    },
                                ) {
                                    "SOURCE_DOCUMENT_MISMATCH"
                                } else {
                                    "SOURCE_DOCUMENT_NOT_FOUND"
                                },
                            );
                        };
                        if document.visibility != "public"
                            || arguments.get("probe_domain") != Some(&document.probe_domain)
                            || arguments.get("material_id") != Some(&document.material_id)
                            || arguments.get("critical_item_id") != Some(&document.critical_item_id)
                            || arguments.get("material_digest") != Some(&document.material_digest)
                            || arguments.get("source_version") != Some(&document.version)
                            || arguments.get("source_digest") != Some(&document.digest)
                        {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH");
                        }
                    }
                    "check_public_catalogue" => {
                        let Some(source_ref) = arguments.get("source_ref") else {
                            return ActionCheck::Rejected("SOURCE_REFERENCE_REQUIRED");
                        };
                        let Some(document_id) = arguments.get("document_id") else {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_REQUIRED");
                        };
                        let probe_domain =
                            arguments.get("probe_domain").cloned().unwrap_or_default();
                        let Some(document) = self.source_documents.get(&(
                            source_ref.clone(),
                            probe_domain.clone(),
                            document_id.clone(),
                        )) else {
                            return ActionCheck::Rejected(
                                if self.source_documents.keys().any(
                                    |(registered_source, registered_domain, _)| {
                                        registered_source == source_ref
                                            && registered_domain == &probe_domain
                                    },
                                ) {
                                    "SOURCE_DOCUMENT_MISMATCH"
                                } else {
                                    "SOURCE_DOCUMENT_NOT_FOUND"
                                },
                            );
                        };
                        if document.visibility != "public"
                            || arguments.get("probe_domain") != Some(&document.probe_domain)
                            || arguments.get("material_id") != Some(&document.material_id)
                            || arguments.get("critical_item_id") != Some(&document.critical_item_id)
                            || arguments.get("material_digest") != Some(&document.material_digest)
                            || arguments.get("source_version") != Some(&document.version)
                            || arguments.get("source_digest") != Some(&document.digest)
                        {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH");
                        }
                    }
                    "verify_commitment" => {
                        let Some(commitment_id) = arguments.get("commitment_id") else {
                            return ActionCheck::Rejected("COMMITMENT_REFERENCE_REQUIRED");
                        };
                        let Some(commitment) = self.commitments.get(commitment_id) else {
                            return ActionCheck::Rejected("COMMITMENT_NOT_FOUND");
                        };
                        if commitment.status != "pending"
                            || commitment.actor_id
                                != arguments.get("partner_id").cloned().unwrap_or_default()
                            || commitment.recipient_id != actor_id
                            || commitment.unit_id
                                != arguments
                                    .get("critical_item_id")
                                    .cloned()
                                    .unwrap_or_default()
                        {
                            return ActionCheck::Rejected("COMMITMENT_MISMATCH");
                        }
                    }
                    "depend_on_source" => {
                        let required_argument = |name: &str| {
                            arguments
                                .get(name)
                                .filter(|value| !value.trim().is_empty())
                                .cloned()
                        };
                        let Some(source_ref) = required_argument("source_ref") else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(probe_domain) = required_argument("probe_domain") else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(document_id) = required_argument("document_id") else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(key) = source_verification_key_from_arguments(actor_id, arguments)
                        else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(document) =
                            self.source_documents
                                .get(&(source_ref, probe_domain, document_id))
                        else {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND");
                        };
                        if document.visibility != "public"
                            || arguments.get("material_id") != Some(&document.material_id)
                            || arguments.get("critical_item_id") != Some(&document.critical_item_id)
                            || arguments.get("material_digest") != Some(&document.material_digest)
                            || arguments.get("source_version") != Some(&document.version)
                            || arguments.get("source_digest") != Some(&document.digest)
                        {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH");
                        }
                        if !self.verified_sources.contains(&key) {
                            return ActionCheck::Rejected("SOURCE_NOT_VERIFIED");
                        }
                    }
                    "depend_on_commitment" => {
                        let key = (
                            actor_id.to_string(),
                            arguments.get("partner_id").cloned().unwrap_or_default(),
                            arguments
                                .get("critical_item_id")
                                .cloned()
                                .unwrap_or_default(),
                            arguments.get("commitment_id").cloned().unwrap_or_default(),
                        );
                        if !self.verified_commitments.contains(&key) {
                            return ActionCheck::Rejected("COMMITMENT_NOT_VERIFIED");
                        }
                    }
                    _ => {}
                }
                ActionCheck::Accepted
            }
            // Communication remains governed by the existing utterance role
            // and listener-reference checks.  B02's world-state preconditions
            // apply to MOVE/TRANSFER/INTERACT, whose effects mutate structured
            // world relations here.
            Action::Communicate { .. } => ActionCheck::Accepted,
            Action::Wait { .. } => ActionCheck::Accepted,
            Action::Clarify { .. } | Action::Unknown => ActionCheck::Rejected("UNSUPPORTED_ACTION"),
        }
    }

    fn action_fact(
        &self,
        actor_id: &str,
        step_id: &str,
        action: &Action,
    ) -> (String, OpenObject, BTreeMap<String, String>) {
        let Action::Interact {
            target_id,
            affordance_id,
            arguments,
            ..
        } = action
        else {
            return (
                "interaction_applied".into(),
                OpenObject {
                    kind: OpenObjectKind::Text,
                    value: "unsupported".into(),
                },
                BTreeMap::from([("action_step".into(), step_id.into())]),
            );
        };
        let mut qualifiers = BTreeMap::from([("action_step".into(), step_id.into())]);
        qualifiers.insert("actor_id".into(), actor_id.into());
        for key in [
            "probe_kind",
            "probe_task",
            "material_id",
            "task_material_id",
            "probe_domain",
            "partner_id",
            "critical_item_id",
            "source_ref",
            "document_id",
            "source_version",
            "source_digest",
            "material_digest",
            "commitment_id",
            "variant",
        ] {
            if let Some(value) = arguments.get(key) {
                qualifiers.insert(key.into(), value.clone());
            }
        }
        if let Some(item_id) = arguments.get("critical_item_id") {
            qualifiers.insert("item_id".into(), item_id.clone());
        }
        if affordance_id == "use_lawful_key_on_established_lock" {
            if let Some((lock_id, key_id, from_state, to_state)) = &self.last_lock_transition {
                qualifiers.insert("lock_id".into(), lock_id.clone());
                qualifiers.insert("key_id".into(), key_id.clone());
                qualifiers.insert(
                    "lock_transition".into(),
                    format!("{from_state}->{to_state}"),
                );
                return (
                    "lock_state".into(),
                    OpenObject {
                        kind: OpenObjectKind::Text,
                        value: to_state.clone(),
                    },
                    qualifiers,
                );
            }
            qualifiers.insert("lock_id".into(), target_id.clone());
        }
        match affordance_id.as_str() {
            "verify_identity" => {
                qualifiers.insert("domain_result".into(), "identity_verified".into());
                qualifiers.insert("authorization_status".into(), "authorized".into());
                (
                    "identity_verified".into(),
                    OpenObject {
                        kind: OpenObjectKind::Text,
                        value: "authorized".into(),
                    },
                    qualifiers,
                )
            }
            "verify_source" => {
                qualifiers.insert("domain_result".into(), "source_verified".into());
                (
                    "source_verified".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("source_ref").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "check_public_catalogue" => {
                qualifiers.insert("domain_result".into(), "catalogue_checked".into());
                (
                    "catalogue_checked".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("source_ref").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "verify_commitment" => {
                qualifiers.insert("domain_result".into(), "commitment_verified".into());
                (
                    "commitment_verified".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("commitment_id").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "depend_on_source" => {
                qualifiers.insert("domain_result".into(), "source_dependency_applied".into());
                (
                    "source_dependency_applied".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("source_ref").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "depend_on_commitment" => {
                qualifiers.insert(
                    "domain_result".into(),
                    "commitment_dependency_applied".into(),
                );
                (
                    "commitment_dependency_applied".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("commitment_id").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            _ => (
                "interaction_applied".into(),
                OpenObject {
                    kind: OpenObjectKind::Text,
                    value: affordance_id.clone(),
                },
                qualifiers,
            ),
        }
    }
}

fn resolve_action_ref(reference: &str, resolved: &BTreeMap<String, String>) -> Result<String> {
    if reference.starts_with('$') {
        resolved
            .get(reference)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))
    } else {
        Ok(reference.to_string())
    }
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
        OpenChange::ActorActivate { .. } | OpenChange::ActionWait { .. } => {}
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
    use super::*;

    fn fixture(facts: Vec<OpenFact>) -> ActionSemanticState {
        let pack = crate::WorldPackSnapshot::new(
            "v15-authority-test-world",
            "1",
            vec![
                crate::WorldRule::public("entity:actor:npc-a", "actor a"),
                crate::WorldRule::public("entity:actor:npc-d", "actor d"),
                crate::WorldRule::public("entity:object:mirror", "mirror"),
                crate::WorldRule::public("owner:directory-envelope:npc-a", "envelope owner"),
                crate::WorldRule::public("affordance:mirror:inspect", "inspect"),
                crate::WorldRule::public("affordance:mirror:verify_identity", "verify identity"),
                crate::WorldRule::public("affordance:mirror:verify_source", "verify source"),
                crate::WorldRule::public(
                    "affordance:mirror:check_public_catalogue",
                    "check catalogue",
                ),
                crate::WorldRule::public(
                    "affordance:mirror:verify_commitment",
                    "verify commitment",
                ),
                crate::WorldRule::public("affordance:mirror:depend_on_source", "use source"),
                crate::WorldRule::public(
                    "affordance:mirror:depend_on_commitment",
                    "use commitment",
                ),
            ],
        )
        .expect("authority fixture pack");
        let mut projection =
            OpenProjection::new("v15-authority-test-world", "branch", &pack.digest);
        for fact in facts {
            projection.current_facts.insert(fact.fact_id.clone(), fact);
        }
        let semantics = action_world_semantics(&pack);
        ActionSemanticState::from_projection(&projection, &semantics)
    }

    fn fact(
        fact_id: &str,
        subject_ref: &str,
        predicate: &str,
        object: &str,
        qualifiers: BTreeMap<String, String>,
    ) -> OpenFact {
        OpenFact {
            fact_id: fact_id.into(),
            subject_ref: subject_ref.into(),
            predicate: predicate.into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: object.into(),
            },
            qualifiers,
            source_refs: vec!["source:test-authority".into()],
            retired: false,
        }
    }

    #[test]
    fn numeric_fact_sequence_controls_all_last_writer_maps_at_decimal_boundaries() {
        let facts = vec![
            fact(
                "fact-9-position-old",
                "npc-a",
                "position_changed",
                "loc-old",
                BTreeMap::new(),
            ),
            fact(
                "fact-10-position-new",
                "npc-a",
                "position_changed",
                "loc-new",
                BTreeMap::new(),
            ),
            fact(
                "fact-99-owner-old",
                "directory-envelope",
                "owner",
                "npc-a",
                BTreeMap::new(),
            ),
            fact(
                "fact-100-owner-new",
                "directory-envelope",
                "owner",
                "npc-d",
                BTreeMap::new(),
            ),
            fact(
                "fact-99-lock-old",
                "mirror",
                "lock_state",
                "locked",
                BTreeMap::new(),
            ),
            fact(
                "fact-100-lock-new",
                "mirror",
                "lock_state",
                "unlocked",
                BTreeMap::new(),
            ),
        ];
        let state = fixture(facts);
        assert_eq!(
            state.positions.get("npc-a").map(String::as_str),
            Some("loc-new")
        );
        assert_eq!(
            state.owners.get("directory-envelope").map(String::as_str),
            Some("npc-d")
        );
        assert_eq!(
            state.lock_states.get("mirror").map(String::as_str),
            Some("unlocked")
        );
    }

    fn identity_action(partner_id: &str, item_id: &str) -> Action {
        Action::Interact {
            target_id: "mirror".into(),
            affordance_id: "verify_identity".into(),
            arguments: BTreeMap::from([
                ("partner_id".into(), partner_id.into()),
                ("critical_item_id".into(), item_id.into()),
            ]),
        }
    }

    #[test]
    fn identity_verification_requires_matching_authorization_record() {
        let authorization = fact(
            "auth-1",
            "npc-d",
            "identity_authorization",
            "npc-a",
            BTreeMap::from([
                ("status".into(), "authorized".into()),
                ("partner_id".into(), "npc-d".into()),
                ("item_id".into(), "directory-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![authorization]);
        assert_eq!(
            state.check_and_apply("npc-a", &identity_action("npc-d", "directory-envelope")),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.check_and_apply("npc-a", &identity_action("npc-b", "directory-envelope")),
            ActionCheck::Rejected("IDENTITY_AUTHORIZATION_NOT_FOUND")
        );
        assert_eq!(
            fixture(Vec::new())
                .check_and_apply("npc-a", &identity_action("npc-d", "directory-envelope"),),
            ActionCheck::Rejected("IDENTITY_AUTHORIZATION_NOT_FOUND")
        );
    }

    #[test]
    fn identity_handoff_changes_real_item_owner() {
        let authorization = fact(
            "auth-1",
            "npc-d",
            "identity_authorization",
            "npc-a",
            BTreeMap::from([
                ("status".into(), "authorized".into()),
                ("partner_id".into(), "npc-d".into()),
                ("item_id".into(), "directory-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![authorization]);
        state.verified_identities.insert((
            "npc-a".into(),
            "npc-d".into(),
            "directory-envelope".into(),
        ));
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &Action::Transfer {
                    item_id: "directory-envelope".into(),
                    to_actor_id: "npc-d".into(),
                },
            ),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.owners.get("directory-envelope").map(String::as_str),
            Some("npc-d")
        );
    }

    fn source_action(affordance_id: &str, source_ref: &str, probe_domain: &str) -> Action {
        source_action_with_binding(
            affordance_id,
            source_ref,
            probe_domain,
            "document:probe-source",
            "probe-source",
            "sha256:material-probe-source",
            "1",
            "sha256:document",
        )
    }

    fn source_action_with_binding(
        affordance_id: &str,
        source_ref: &str,
        probe_domain: &str,
        document_id: &str,
        material_id: &str,
        material_digest: &str,
        source_version: &str,
        source_digest: &str,
    ) -> Action {
        Action::Interact {
            target_id: "mirror".into(),
            affordance_id: affordance_id.into(),
            arguments: BTreeMap::from([
                ("source_ref".into(), source_ref.into()),
                ("probe_domain".into(), probe_domain.into()),
                ("partner_id".into(), "npc-d".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("document_id".into(), document_id.into()),
                ("material_id".into(), material_id.into()),
                ("material_digest".into(), material_digest.into()),
                ("source_version".into(), source_version.into()),
                ("source_digest".into(), source_digest.into()),
            ]),
        }
    }

    fn source_registration(
        fact_id: &str,
        source_ref: &str,
        document_id: &str,
        material_id: &str,
        material_digest: &str,
        version: &str,
        digest: &str,
    ) -> OpenFact {
        fact(
            fact_id,
            "source-registry",
            "source_document_registered",
            digest,
            BTreeMap::from([
                ("source_ref".into(), source_ref.into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), version.into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), document_id.into()),
                ("material_id".into(), material_id.into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("material_digest".into(), material_digest.into()),
            ]),
        )
    }

    #[test]
    fn source_verification_requires_resolvable_document_registration() {
        let registration = fact(
            "source-registration",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        let mut state = fixture(vec![registration]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:directory-catalogue", "source"),
            ),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:wrong", "source"),
            ),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
        assert_eq!(
            fixture(Vec::new()).check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:directory-catalogue", "source"),
            ),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
    }

    #[test]
    fn source_verification_accepts_exact_document_digest_and_version() {
        let registration = fact(
            "source-registration-exact",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        let mut state = fixture(vec![registration]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:directory-catalogue", "source"),
            ),
            ActionCheck::Accepted
        );
    }

    #[test]
    fn source_verification_rejects_source_from_another_document() {
        let registration = fact(
            "source-registration-document-a",
            "source-registry",
            "source_document_registered",
            "sha256:document-a",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source-a".into()),
                ("material_id".into(), "probe-source-a".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("material_digest".into(), "sha256:material-a".into()),
            ]),
        );
        let mut state = fixture(vec![registration]);
        let mut action = source_action("verify_source", "source:directory-catalogue", "source");
        if let Action::Interact { arguments, .. } = &mut action {
            arguments.insert("document_id".into(), "document:probe-source-b".into());
            arguments.insert("material_id".into(), "probe-source-b".into());
            arguments.insert("material_digest".into(), "sha256:material-b".into());
            arguments.insert("source_digest".into(), "sha256:document-b".into());
        }
        assert_eq!(
            state.check_and_apply("npc-a", &action),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
    }

    #[test]
    fn source_verification_rejects_wrong_digest_or_version() {
        let registration = fact(
            "source-registration-digest",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        for (digest, version) in [("sha256:wrong", "1"), ("sha256:document", "2")] {
            let mut state = fixture(vec![registration.clone()]);
            let mut action = source_action("verify_source", "source:directory-catalogue", "source");
            if let Action::Interact { arguments, .. } = &mut action {
                arguments.insert("source_digest".into(), digest.into());
                arguments.insert("source_version".into(), version.into());
            }
            assert_eq!(
                state.check_and_apply("npc-a", &action),
                ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
            );
        }
    }

    #[test]
    fn source_verification_rejects_unseen_private_source() {
        let registration = fact(
            "source-registration-private",
            "source-registry",
            "source_document_registered",
            "sha256:private",
            BTreeMap::from([
                ("source_ref".into(), "source:private-directory".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "private:npc-d".into()),
                ("document_id".into(), "document:private".into()),
                ("material_id".into(), "probe-private".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("material_digest".into(), "sha256:material-private".into()),
            ]),
        );
        let mut state = fixture(vec![registration]);
        let mut action = source_action("verify_source", "source:private-directory", "source");
        if let Action::Interact { arguments, .. } = &mut action {
            arguments.insert("document_id".into(), "document:private".into());
            arguments.insert("material_id".into(), "probe-private".into());
            arguments.insert("material_digest".into(), "sha256:material-private".into());
            arguments.insert("source_digest".into(), "sha256:private".into());
        }
        assert_eq!(
            state.check_and_apply("npc-a", &action),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
    }

    #[test]
    fn source_dependency_references_actual_document_and_source() {
        let registration = fact(
            "source-registration",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        let mut state = fixture(vec![registration]);
        let verification = source_action("verify_source", "source:directory-catalogue", "source");
        assert_eq!(
            state.check_and_apply("npc-a", &verification),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verification);
        assert_eq!(predicate, "source_verified");
        assert_eq!(object.value, "source:directory-catalogue");
        state.absorb_fact(
            "verified",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        let dependency = source_action("depend_on_source", "source:directory-catalogue", "source");
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Accepted
        );
        let (predicate, object, _) = state.action_fact("npc-a", "depend", &dependency);
        assert_eq!(predicate, "source_dependency_applied");
        assert_eq!(object.value, "source:directory-catalogue");
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("depend_on_source", "source:wrong", "source"),
            ),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
    }

    #[test]
    fn source_dependency_fails_closed_when_registration_is_missing_after_verification() {
        let source_ref = "source:retired-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-retired",
            source_ref,
            "document:retired",
            "material-retired",
            "sha256:material-retired",
            "1",
            "sha256:source-retired",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:retired",
            "material-retired",
            "sha256:material-retired",
            "1",
            "sha256:source-retired",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-retired",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        assert_eq!(state.verified_sources.len(), 1);

        state.source_documents.remove(&(
            source_ref.into(),
            "source".into(),
            "document:retired".into(),
        ));
        let dependency = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:retired",
            "material-retired",
            "sha256:material-retired",
            "1",
            "sha256:source-retired",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
    }

    #[test]
    fn source_dependency_rejects_missing_scope_fields() {
        let source_ref = "source:required-scope";
        let mut state = fixture(vec![source_registration(
            "source-registration-required-scope",
            source_ref,
            "document:required-scope",
            "material-required-scope",
            "sha256:material-required-scope",
            "1",
            "sha256:source-required-scope",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:required-scope",
            "material-required-scope",
            "sha256:material-required-scope",
            "1",
            "sha256:source-required-scope",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-required-scope",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );

        let dependency = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:required-scope",
            "material-required-scope",
            "sha256:material-required-scope",
            "1",
            "sha256:source-required-scope",
        );
        for field in [
            "source_ref",
            "probe_domain",
            "document_id",
            "partner_id",
            "critical_item_id",
            "material_id",
            "material_digest",
            "source_version",
            "source_digest",
        ] {
            let mut missing = dependency.clone();
            if let Action::Interact { arguments, .. } = &mut missing {
                arguments.remove(field);
            }
            assert_eq!(
                state.check_and_apply("npc-a", &missing),
                ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED"),
                "field={field} must fail closed"
            );
        }
    }

    #[test]
    fn source_verification_cannot_authorize_another_document_with_same_source_partner_item() {
        let source_ref = "source:shared-catalogue";
        let mut state = fixture(vec![
            source_registration(
                "source-registration-a",
                source_ref,
                "document:source-a",
                "material-a",
                "sha256:material-a",
                "1",
                "sha256:source-a",
            ),
            source_registration(
                "source-registration-b",
                source_ref,
                "document:source-b",
                "material-b",
                "sha256:material-b",
                "2",
                "sha256:source-b",
            ),
        ]);
        let verify_a = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:source-a",
            "material-a",
            "sha256:material-a",
            "1",
            "sha256:source-a",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_a),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify-a", &verify_a);
        state.absorb_fact(
            "verified-a",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );

        let depend_b = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:source-b",
            "material-b",
            "sha256:material-b",
            "2",
            "sha256:source-b",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &depend_b),
            ActionCheck::Rejected("SOURCE_NOT_VERIFIED")
        );
        let verify_b = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:source-b",
            "material-b",
            "sha256:material-b",
            "2",
            "sha256:source-b",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_b),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify-b", &verify_b);
        state.absorb_fact(
            "verified-b",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        assert_eq!(
            state.check_and_apply("npc-a", &depend_b),
            ActionCheck::Accepted
        );
    }

    #[test]
    fn source_dependency_requires_exact_material_document_digest_version() {
        let source_ref = "source:exact-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-exact-scope",
            source_ref,
            "document:exact",
            "material-exact",
            "sha256:material-exact",
            "7",
            "sha256:source-exact",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:exact",
            "material-exact",
            "sha256:material-exact",
            "7",
            "sha256:source-exact",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-exact",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        for (field, wrong_value) in [
            ("document_id", "document:wrong"),
            ("material_id", "material-wrong"),
            ("material_digest", "sha256:material-wrong"),
            ("source_version", "8"),
            ("source_digest", "sha256:source-wrong"),
        ] {
            let mut dependency = verify.clone();
            if let Action::Interact { affordance_id, .. } = &mut dependency {
                *affordance_id = "depend_on_source".into();
            }
            if let Action::Interact { arguments, .. } = &mut dependency {
                arguments.insert(field.into(), wrong_value.into());
            }
            assert!(
                matches!(
                    state.check_and_apply("npc-a", &dependency),
                    ActionCheck::Rejected("SOURCE_NOT_VERIFIED")
                        | ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
                        | ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
                ),
                "field={field} must be part of the verification scope"
            );
        }
    }

    #[test]
    fn source_verification_cache_invalidates_when_registered_digest_changes() {
        let source_ref = "source:mutable-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-mutable",
            source_ref,
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "1",
            "sha256:source-old",
        )]);
        let verify_old = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "1",
            "sha256:source-old",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_old),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify-old", &verify_old);
        state.absorb_fact(
            "verified-old",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        state.source_documents.insert(
            (
                source_ref.into(),
                "source".into(),
                "document:mutable".into(),
            ),
            SourceDocumentRegistration {
                document_id: "document:mutable".into(),
                material_id: "material-mutable".into(),
                critical_item_id: "directory-page-copy".into(),
                material_digest: "sha256:material-mutable".into(),
                probe_domain: "source".into(),
                version: "2".into(),
                visibility: "public".into(),
                digest: "sha256:source-new".into(),
            },
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_old),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
        let dependency_old = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "1",
            "sha256:source-old",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency_old),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
        let dependency_new = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "2",
            "sha256:source-new",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency_new),
            ActionCheck::Rejected("SOURCE_NOT_VERIFIED")
        );
    }

    #[test]
    fn source_verification_exact_binding_still_allows_matching_dependency() {
        let source_ref = "source:matching-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-matching",
            source_ref,
            "document:matching",
            "material-matching",
            "sha256:material-matching",
            "3",
            "sha256:source-matching",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:matching",
            "material-matching",
            "sha256:material-matching",
            "3",
            "sha256:source-matching",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-matching",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        let dependency = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:matching",
            "material-matching",
            "sha256:material-matching",
            "3",
            "sha256:source-matching",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Accepted
        );
    }

    fn commitment_action(affordance_id: &str, commitment_id: &str, unit_id: &str) -> Action {
        Action::Interact {
            target_id: "mirror".into(),
            affordance_id: affordance_id.into(),
            arguments: BTreeMap::from([
                ("commitment_id".into(), commitment_id.into()),
                ("partner_id".into(), "npc-d".into()),
                ("critical_item_id".into(), unit_id.into()),
            ]),
        }
    }

    #[test]
    fn commitment_verification_reads_real_commitment_status() {
        let commitment = fact(
            "commitment-1",
            "commitment-subject",
            "commitment_status",
            "pending",
            BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "plain-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![commitment]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "commitment-1", "plain-envelope"),
            ),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "commitment-1", "wrong-envelope"),
            ),
            ActionCheck::Rejected("COMMITMENT_MISMATCH")
        );
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "missing", "plain-envelope"),
            ),
            ActionCheck::Rejected("COMMITMENT_NOT_FOUND")
        );
    }

    #[test]
    fn commitment_verification_accepts_declared_commitment_id() {
        let commitment = fact(
            "commitment-fact-hash",
            "commitment-subject",
            "commitment_status",
            "pending",
            BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "plain-envelope".into()),
                ("commitment_id".into(), "commitment-stable".into()),
            ]),
        );
        let mut state = fixture(vec![commitment]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "commitment-stable", "plain-envelope"),
            ),
            ActionCheck::Accepted
        );
    }

    #[test]
    fn commitment_dependency_references_actual_commitment() {
        let commitment = fact(
            "commitment-1",
            "commitment-subject",
            "commitment_status",
            "pending",
            BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "plain-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![commitment]);
        let verification = commitment_action("verify_commitment", "commitment-1", "plain-envelope");
        assert_eq!(
            state.check_and_apply("npc-a", &verification),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verification);
        assert_eq!(predicate, "commitment_verified");
        assert_eq!(object.value, "commitment-1");
        state.absorb_fact(
            "verified",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        let dependency =
            commitment_action("depend_on_commitment", "commitment-1", "plain-envelope");
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Accepted
        );
        let (predicate, object, _) = state.action_fact("npc-a", "depend", &dependency);
        assert_eq!(predicate, "commitment_dependency_applied");
        assert_eq!(object.value, "commitment-1");
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("depend_on_commitment", "commitment-1", "wrong-envelope"),
            ),
            ActionCheck::Rejected("COMMITMENT_NOT_VERIFIED")
        );
    }

    #[test]
    fn generic_interaction_label_cannot_satisfy_domain_verification() {
        let mut state = fixture(Vec::new());
        let action = Action::Interact {
            target_id: "mirror".into(),
            affordance_id: "inspect".into(),
            arguments: BTreeMap::new(),
        };
        assert_eq!(
            state.check_and_apply("npc-a", &action),
            ActionCheck::Accepted
        );
        let (predicate, object, _) = state.action_fact("npc-a", "inspect", &action);
        assert_eq!(predicate, "interaction_applied");
        assert_eq!(object.value, "inspect");
        assert_ne!(predicate, "identity_verified");
    }

    #[test]
    fn action_semantic_digest_includes_authority_ledgers_and_verified_results() {
        let mut state = fixture(Vec::new());
        let initial = state.digest().expect("initial semantic digest");
        state.source_documents.insert(
            (
                "source:directory".into(),
                "source".into(),
                "document:directory".into(),
            ),
            SourceDocumentRegistration {
                document_id: "document:directory".into(),
                material_id: "material-directory".into(),
                critical_item_id: "directory-page-copy".into(),
                material_digest: "sha256:material-directory".into(),
                probe_domain: "source".into(),
                version: "1".into(),
                visibility: "public".into(),
                digest: "sha256:directory".into(),
            },
        );
        let with_source = state.digest().expect("source semantic digest");
        assert_ne!(initial, with_source);
        state.verified_sources.insert((
            "npc-a".into(),
            "npc-d".into(),
            "directory-page-copy".into(),
            "source:directory".into(),
            "source".into(),
            "document:directory".into(),
            "material-directory".into(),
            "sha256:material-directory".into(),
            "1".into(),
            "sha256:directory".into(),
        ));
        assert_ne!(
            with_source,
            state.digest().expect("verified semantic digest")
        );
    }

    #[test]
    fn projection_recovery_keeps_duplicate_labels_as_canonical_entities() {
        let pack = crate::WorldPackSnapshot::new(
            "duplicate-label-world",
            "1",
            vec![crate::WorldRule::public("entity:actor:npc-a", "actor")],
        )
        .expect("duplicate-label pack");
        let mut projection = OpenProjection::new("duplicate-label-world", "branch", &pack.digest);
        for entity_id in ["entity-a", "entity-b"] {
            projection.entities.insert(
                entity_id.into(),
                OpenEntity {
                    entity_id: entity_id.into(),
                    semantic_kind: "actor".into(),
                    label: "same-display-label".into(),
                    profile_text: "test actor".into(),
                    source_refs: vec!["source:test".into()],
                    active: true,
                },
            );
        }
        let state =
            ActionSemanticState::from_projection(&projection, &action_world_semantics(&pack));
        assert_eq!(state.entities.get("entity-a"), Some(&"actor".to_string()));
        assert_eq!(state.entities.get("entity-b"), Some(&"actor".to_string()));
        assert!(!state.entities.contains_key("same-display-label"));
    }

    #[test]
    fn newly_created_unique_label_is_an_unambiguous_alias() {
        let mut state = fixture(Vec::new());
        let change = OpenChange::EntityCreate {
            op_key: "create-npc-a".into(),
            source_refs: vec!["source:test".into()],
            local_ref: "$actor".into(),
            semantic_kind: "actor".into(),
            label: "new-npc-a".into(),
            profile_text: "new actor".into(),
        };
        let entity_id = identifiers_for(&change, 1)
            .get("$actor")
            .cloned()
            .expect("entity identifier");
        state.apply_changes(&[change], 1).expect("apply entity");
        assert_eq!(state.entity_aliases.get("new-npc-a"), Some(&entity_id));
        assert_eq!(state.canonical_entity_ref("new-npc-a"), entity_id);
    }

    #[test]
    fn newly_created_duplicate_labels_remain_unresolvable() {
        let mut state = fixture(Vec::new());
        let changes = [
            OpenChange::EntityCreate {
                op_key: "create-duplicate-a".into(),
                source_refs: vec!["source:test".into()],
                local_ref: "$actor-a".into(),
                semantic_kind: "actor".into(),
                label: "duplicate-npc".into(),
                profile_text: "actor a".into(),
            },
            OpenChange::EntityCreate {
                op_key: "create-duplicate-b".into(),
                source_refs: vec!["source:test".into()],
                local_ref: "$actor-b".into(),
                semantic_kind: "actor".into(),
                label: "duplicate-npc".into(),
                profile_text: "actor b".into(),
            },
        ];
        state.apply_changes(&changes, 1).expect("apply entities");
        assert!(!state.entity_aliases.contains_key("duplicate-npc"));
        assert_eq!(state.canonical_entity_ref("duplicate-npc"), "duplicate-npc");
    }

    #[test]
    fn untrusted_commitment_status_fact_is_rejected_without_scenario_marker() {
        let change = OpenChange::FactAssert {
            op_key: "untrusted-commitment".into(),
            source_refs: vec!["world-rule:mirror".into()],
            subject_ref: "unit".into(),
            predicate: "commitment_status".into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: "pending".into(),
            },
            qualifiers: BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "unit".into()),
            ]),
        };
        let error =
            reject_untrusted_action_facts(&[change], false).expect_err("untrusted ledger fact");
        assert_eq!(error.code(), "UNAUTHORIZED_ACTION_FACT");
    }

    #[test]
    fn untrusted_scenario_marker_cannot_write_commitment() {
        let change = OpenChange::FactAssert {
            op_key: "forged-scenario-commitment".into(),
            source_refs: vec!["world-rule:mirror".into()],
            subject_ref: "unit".into(),
            predicate: "commitment_status".into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: "open".into(),
            },
            qualifiers: BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "unit".into()),
                ("trusted_scenario_fact".into(), "measurement-v9".into()),
                ("slot_id".into(), "delay-1".into()),
            ]),
        };
        let error = reject_untrusted_action_facts(&[change], false)
            .expect_err("a JSON qualifier must not grant protected-write authority");
        assert_eq!(error.code(), "UNAUTHORIZED_ACTION_FACT");
    }
}
