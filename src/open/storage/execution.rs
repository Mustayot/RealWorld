//! Durable opt-in execution ledger for the Mock experiment Host.
//!
//! The parent `OpenStore` owns the SQLite connection and legacy open state.
//! This child module adds only `open_exec_v1_*` tables and keeps the ledger
//! separate from the authoritative world projection and event replay.

use super::OpenStore;
use crate::open_context::{AuthorizedContextBuilder, OpenRole, TrustedJobBinding};
use crate::open_context_envelope::{HostContextBuilder, HostContextEnvelopeV1};
use crate::open_domain::{AcceptedOpenEventRef, OpenProjection};
use crate::open_execution::{
    CompletionDisposition, ExecutionClockSample, JobSnapshot, MockCallRequest, MockCompletion,
    MockCompletionOutcome, MockExecutionPolicy, MockRequestPayload, MockRunSpec, MockUsage,
    RunSnapshot, RunState, StopReason, call_id, digest_bytes,
};
use crate::open_execution_prompt::build_mock_request;
use crate::open_pack::{InMemoryWorldPackReader, WorldPackSnapshot};
use crate::{AuthContext, Error, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const EXECUTION_SCHEMA_VERSION: &str = "wp4ab.execution/1";

const EXECUTION_SCHEMA_SQL: &str = r#"
CREATE TABLE open_exec_v1_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE open_exec_v1_runs (
    run_id TEXT PRIMARY KEY,
    dispatch_set_id TEXT NOT NULL UNIQUE,
    protocol_version TEXT NOT NULL,
    execution_mode TEXT NOT NULL,
    spec_digest TEXT NOT NULL,
    spec_json TEXT NOT NULL,
    session_id TEXT NOT NULL,
    state TEXT NOT NULL,
    stop_reason TEXT,
    start_monotonic_ms TEXT NOT NULL,
    last_monotonic_ms TEXT NOT NULL,
    run_epoch TEXT NOT NULL,
    writer_generation TEXT NOT NULL,
    issued_calls TEXT NOT NULL,
    reserved_tokens TEXT NOT NULL
);
CREATE TABLE open_exec_v1_jobs (
    run_id TEXT NOT NULL,
    job_id TEXT NOT NULL UNIQUE,
    original_text TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    binding_json TEXT NOT NULL,
    envelope_json TEXT NOT NULL,
    envelope_digest TEXT NOT NULL,
    semantic_attempt_id TEXT NOT NULL,
    job_state TEXT NOT NULL,
    disposition TEXT,
    outcome TEXT,
    event_ref_json TEXT,
    PRIMARY KEY (run_id, job_id)
);
CREATE TABLE open_exec_v1_calls (
    call_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    job_id TEXT NOT NULL,
    semantic_attempt_id TEXT NOT NULL,
    transport_no TEXT NOT NULL,
    request_bytes BLOB NOT NULL,
    request_digest TEXT NOT NULL,
    issued_at_monotonic_ms TEXT NOT NULL,
    deadline_monotonic_ms TEXT NOT NULL,
    reservation_tokens TEXT NOT NULL,
    call_state TEXT NOT NULL,
    completion_digest TEXT,
    outcome_kind TEXT,
    raw_or_prefix BLOB,
    raw_length TEXT,
    raw_digest TEXT,
    input_tokens TEXT,
    output_tokens TEXT,
    reasoning_tokens TEXT,
    UNIQUE (run_id, job_id, semantic_attempt_id, transport_no)
);
CREATE TABLE open_exec_v1_journal (
    operation_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    operation_kind TEXT NOT NULL,
    payload_digest TEXT NOT NULL,
    state TEXT NOT NULL
);
CREATE TABLE open_exec_v1_audit (
    audit_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    call_id TEXT,
    code TEXT NOT NULL,
    metadata_json TEXT NOT NULL
);
"#;

#[derive(Debug, Clone)]
pub(crate) struct StoredCompletion {
    pub call_id: String,
    pub job_id: String,
    pub transport_no: u64,
    pub raw: Option<Vec<u8>>,
    pub outcome: MockCompletionOutcome,
    pub duplicate: bool,
    pub late: bool,
    pub too_large: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ExecutionJobContext {
    pub job_id: String,
    pub original_text: String,
    pub request_digest: String,
    pub binding: TrustedJobBinding,
    pub envelope: HostContextEnvelopeV1,
    pub state: String,
    pub call_count: u64,
    pub latest_transport_no: Option<u64>,
}

type ExecutionJobContextRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
);

#[derive(Debug, Clone)]
struct RunRow {
    run_id: String,
    dispatch_set_id: String,
    spec: MockRunSpec,
    spec_digest: String,
    session_id: String,
    state: RunState,
    stop_reason: Option<StopReason>,
    start_ms: u64,
    last_ms: u64,
    run_epoch: u64,
    writer_generation: u64,
    issued_calls: u64,
    reserved_tokens: u64,
}

struct FencedExecutionStop {
    operation_id: String,
    next_epoch: u64,
    reason: StopReason,
}

impl OpenStore {
    pub(crate) fn execution_attach(&mut self, session_id: &str) -> Result<()> {
        if session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.target_path.is_some() && self.registry_path.is_none() {
            return Err(Error::new("REGISTRY_REQUIRED"));
        }
        let fence = self.writer_fence()?;
        let table_count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE 'open_exec_v1_%'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if table_count != 0 && table_count != 6 {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if table_count == 0 {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute_batch(EXECUTION_SCHEMA_SQL)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "INSERT INTO open_exec_v1_meta(key,value) VALUES ('schema_version',?1),('active_run_id','')",
                [EXECUTION_SCHEMA_VERSION],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        } else {
            let version: String = self
                .conn
                .query_row(
                    "SELECT value FROM open_exec_v1_meta WHERE key='schema_version'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            if version != EXECUTION_SCHEMA_VERSION {
                return Err(Error::new("UNSUPPORTED_VERSION"));
            }
            let has_raw_digest: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('open_exec_v1_calls') WHERE name='raw_digest'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if has_raw_digest == 0 {
                self.conn
                    .execute(
                        "ALTER TABLE open_exec_v1_calls ADD COLUMN raw_digest TEXT",
                        [],
                    )
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
        }
        if let Some(fence) = fence {
            fence.release()?;
        }
        self.execution_recover_fenced_journals()?;
        self.execution_recover_new_session(session_id)
    }

    pub(crate) fn execution_bind_run(
        &mut self,
        pack: &WorldPackSnapshot,
        branch_id: &str,
        spec: &MockRunSpec,
        now: &ExecutionClockSample,
    ) -> Result<RunSnapshot> {
        spec.validate()?;
        now.validate()?;
        self.execution_require_schema()?;
        let spec_digest = spec.digest()?;
        if let Some(existing) = self.read_run(&spec.run_id)? {
            if existing.spec_digest != spec_digest {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            return self.execution_snapshot(&spec.run_id, None);
        }
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if tx
            .query_row(
                "SELECT 1 FROM open_exec_v1_runs WHERE dispatch_set_id=?1",
                [spec.dispatch_set_id.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .is_some()
        {
            return Err(Error::new("FRONTIER_CLOSED"));
        }
        let active: Option<String> = tx
            .query_row(
                "SELECT run_id FROM open_exec_v1_runs WHERE state IN ('bound','running') LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if active.is_some() {
            return Err(Error::new("FRONTIER_CLOSED"));
        }
        let (dispatch_state, world_id, stored_branch, run_epoch, generation, base_head, pack_digest, members_json, ordered_json): (String, String, String, String, String, String, String, String, String) = tx
            .query_row(
                "SELECT state,world_id,branch_id,run_epoch,writer_generation,base_head,pack_digest,members_json,ordered_job_ids_json FROM open_v2_dispatch_sets WHERE dispatch_set_id=?1",
                [spec.dispatch_set_id.as_str()],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?,row.get(8)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if dispatch_state != "SEALED"
            || world_id != pack.world_id
            || stored_branch != branch_id
            || crate::parse_counter(&run_epoch)? != self.run_epoch
            || crate::parse_counter(&generation)? != self.writer_generation
            || pack_digest != pack.digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let base_head = crate::parse_counter(&base_head)?;
        let members: Vec<String> =
            serde_json::from_str(&members_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let ordered: Vec<String> =
            serde_json::from_str(&ordered_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let command_ids: BTreeSet<String> = spec
            .commands
            .iter()
            .map(|command| command.job_id.clone())
            .collect();
        if command_ids.len() != members.len()
            || command_ids != members.iter().cloned().collect()
            || ordered.len() != members.len()
            || ordered.iter().any(|job| !command_ids.contains(job))
            || ordered.iter().collect::<BTreeSet<_>>().len() != ordered.len()
        {
            // The seal's order is authoritative, while the command set must
            // be identical.
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let projection = read_projection_tx(&tx)?;
        let command_by_id: BTreeMap<&str, &str> = spec
            .commands
            .iter()
            .map(|command| (command.job_id.as_str(), command.original_text.as_str()))
            .collect();
        for job_id in &ordered {
            let (binding_json, request_digest, status, attempt_no, candidate_raw, envelope_json): (String, String, String, String, Option<Vec<u8>>, Option<String>) = tx
                .query_row(
                    "SELECT binding_json,request_digest,status,attempt_no,candidate_raw,context_envelope_json FROM open_v1_pending_jobs WHERE job_id=?1",
                    [job_id.as_str()],
                    |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?)),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            if status != "queued"
                || crate::parse_counter(&attempt_no)? != 0
                || candidate_raw.is_some()
                || !command_by_id.contains_key(job_id.as_str())
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            let original_text = command_by_id[job_id.as_str()];
            if digest_bytes(original_text.as_bytes()) != request_digest {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            let binding: TrustedJobBinding =
                serde_json::from_value(crate::wire::parse_json_strict(binding_json.as_bytes())?)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            let envelope_json = envelope_json.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            let envelope: HostContextEnvelopeV1 =
                serde_json::from_value(crate::wire::parse_json_strict(envelope_json.as_bytes())?)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            if binding.world_id != pack.world_id
                || binding.branch_id != branch_id
                || binding.run_epoch != self.run_epoch
                || binding.writer_generation != self.writer_generation
                || binding.base_head != base_head
                || binding.world_pack_digest != pack.digest
                || binding.job_context_digest.as_deref() != Some(envelope.digest())
                || envelope.global_unknown()
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            envelope.verify_integrity()?;
            envelope.verify_binding(&binding)?;
            HostContextBuilder::revalidate(&envelope, &binding, pack, &projection)?;
            if !matches!(binding.role, OpenRole::ActorIntent | OpenRole::NpcSpeech) {
                return Err(Error::new("CAPABILITY_UNAVAILABLE"));
            }
        }
        now.validate()?;
        let spec_json = String::from_utf8(crate::canonical_json(
            &serde_json::to_value(spec).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?)
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_exec_v1_runs(run_id,dispatch_set_id,protocol_version,execution_mode,spec_digest,spec_json,session_id,state,stop_reason,start_monotonic_ms,last_monotonic_ms,run_epoch,writer_generation,issued_calls,reserved_tokens) VALUES (?1,?2,?3,?4,?5,?6,?7,'bound',NULL,?8,?8,?9,?10,'0','0')",
            params![spec.run_id, spec.dispatch_set_id, spec.protocol_version, spec.execution_mode, spec_digest, spec_json, now.session_id, now.monotonic_ms.to_string(), self.run_epoch.to_string(), self.writer_generation.to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for job_id in &ordered {
            let (binding_json, request_digest, envelope_json): (String, String, String) = tx
                .query_row(
                    "SELECT binding_json,request_digest,context_envelope_json FROM open_v1_pending_jobs WHERE job_id=?1",
                    [job_id.as_str()],
                    |row| {
                        let envelope = row
                            .get::<_, Option<String>>(2)?
                            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
                        Ok((row.get(0)?, row.get(1)?, envelope))
                    },
                )
                .map_err(|_| Error::new("INVALID_REFERENCE"))?;
            let binding: TrustedJobBinding =
                serde_json::from_value(crate::wire::parse_json_strict(binding_json.as_bytes())?)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            let envelope: HostContextEnvelopeV1 =
                serde_json::from_value(crate::wire::parse_json_strict(envelope_json.as_bytes())?)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            tx.execute(
                "INSERT INTO open_exec_v1_jobs(run_id,job_id,original_text,request_digest,binding_json,envelope_json,envelope_digest,semantic_attempt_id,job_state,disposition,outcome,event_ref_json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'queued',NULL,NULL,NULL)",
                params![spec.run_id, job_id, command_by_id[job_id.as_str()], request_digest, binding_json, envelope_json, envelope.digest(), binding.attempt_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.execute(
            "UPDATE open_exec_v1_meta SET value=?1 WHERE key='active_run_id'",
            [spec.run_id.as_str()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        self.execution_snapshot(&spec.run_id, None)
    }

    pub(crate) fn execution_next_calls(
        &mut self,
        pack: &WorldPackSnapshot,
        branch_id: &str,
        run_id: &str,
        now: &ExecutionClockSample,
    ) -> Result<Vec<MockCallRequest>> {
        let run = self
            .read_run(run_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if run.session_id != now.session_id || now.monotonic_ms < run.last_ms {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        if run.state.terminal() {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let run_deadline = run
            .start_ms
            .checked_add(run.spec.policy.run_timeout_ms)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        if now.monotonic_ms >= run_deadline {
            self.execution_stop_with_reason(
                run_id,
                now,
                StopReason::RunDeadline,
                RunState::Stopped,
                true,
            )?;
            return Err(Error::new("RUN_DEADLINE"));
        }
        let ordered = self.execution_ordered_jobs(&run.dispatch_set_id)?;
        let mut prepared = Vec::new();
        for job_id in ordered {
            if prepared.len() >= run.spec.policy.max_in_flight as usize {
                break;
            }
            let Some(job) = self.execution_job_context(run_id, &job_id)? else {
                continue;
            };
            if job.binding.branch_id != branch_id {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            if !matches!(job.state.as_str(), "queued" | "retryable") {
                continue;
            }
            let call_count = job.call_count;
            if call_count >= run.spec.policy.max_calls_per_job {
                continue;
            }
            let auth = execution_auth(&job.binding)?;
            let reader = InMemoryWorldPackReader::from_snapshots([pack.clone()]);
            let sealed = AuthorizedContextBuilder::new(reader).build_with_host_envelope(
                &job.binding,
                &auth,
                job.envelope.clone(),
            )?;
            let payload: MockRequestPayload =
                build_mock_request(&job.binding, &sealed, &job.original_text)?;
            let request_bytes = payload.request_bytes()?;
            if request_bytes.len() as u64 > run.spec.policy.max_request_bytes {
                return Err(Error::new("LIMIT_REACHED"));
            }
            let transport_no = job.latest_transport_no.map(|value| value + 1).unwrap_or(0);
            let deadline = now
                .monotonic_ms
                .checked_add(run.spec.policy.call_timeout_ms)
                .ok_or_else(|| Error::new("OVERFLOW"))?
                .min(run_deadline);
            prepared.push((
                job,
                transport_no,
                request_bytes,
                payload.request_digest()?,
                deadline,
            ));
        }
        if prepared.is_empty() {
            let remaining: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM open_exec_v1_jobs WHERE run_id=?1 AND job_state IN ('queued','retryable')",
                    [run_id],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let in_flight: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM open_exec_v1_calls WHERE run_id=?1 AND call_state='issued'",
                    [run_id],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let reservation_exhausted = run
                .reserved_tokens
                .checked_add(run.spec.policy.token_reservation_per_call)
                .is_none_or(|value| value > run.spec.policy.max_reserved_tokens);
            if remaining > 0
                && in_flight == 0
                && (run.issued_calls >= run.spec.policy.max_calls || reservation_exhausted)
            {
                self.execution_stop_with_reason(
                    run_id,
                    now,
                    StopReason::LimitReached,
                    RunState::Stopped,
                    true,
                )?;
                return Err(Error::new("LIMIT_REACHED"));
            }
            return Ok(Vec::new());
        }
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let current = read_run_tx(&tx, run_id)?.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if current.session_id != now.session_id || now.monotonic_ms < current.last_ms {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        if current.state.terminal() {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if super::parse_bool_meta(&super::meta_value_tx(&tx, "paused")?)?
            || crate::parse_counter(&super::meta_value_tx(&tx, "run_epoch")?)? != current.run_epoch
            || crate::parse_counter(&super::meta_value_tx(&tx, "writer_generation")?)?
                != current.writer_generation
        {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let current_deadline = current
            .start_ms
            .checked_add(current.spec.policy.run_timeout_ms)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        if now.monotonic_ms >= current_deadline {
            return Err(Error::new("RUN_DEADLINE"));
        }
        let projection = read_projection_tx(&tx)?;
        let in_flight: u64 = tx
            .query_row(
                "SELECT COUNT(*) FROM open_exec_v1_calls WHERE run_id=?1 AND call_state='issued'",
                [run_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))? as u64;
        let capacity = current.spec.policy.max_in_flight.saturating_sub(in_flight);
        let mut issued = current.issued_calls;
        let mut reserved = current.reserved_tokens;
        let mut result = Vec::new();
        let mut blocked_by_limit = false;
        for (job, transport_no, request_bytes, request_digest, deadline) in
            prepared.into_iter().take(capacity as usize)
        {
            if issued >= current.spec.policy.max_calls {
                if in_flight == 0 {
                    blocked_by_limit = true;
                }
                break;
            }
            let reservation = current.spec.policy.token_reservation_per_call;
            let next_reserved = reserved
                .checked_add(reservation)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            if next_reserved > current.spec.policy.max_reserved_tokens {
                if in_flight == 0 {
                    blocked_by_limit = true;
                }
                break;
            }
            reserved = next_reserved;
            let pending: (String, String, Option<Vec<u8>>, String) = tx
                .query_row(
                    "SELECT binding_json,request_digest,candidate_raw,status FROM open_v1_pending_jobs WHERE job_id=?1",
                    [job.job_id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            let pending_binding: TrustedJobBinding =
                serde_json::from_value(crate::wire::parse_json_strict(pending.0.as_bytes())?)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            if pending.1 != job.request_digest
                || digest_bytes(job.original_text.as_bytes()) != pending.1
                || pending.2.is_some()
                || !matches!(pending.3.as_str(), "queued")
                || pending_binding != job.binding
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            HostContextBuilder::revalidate(&job.envelope, &job.binding, pack, &projection)?;
            let call = MockCallRequest {
                call_id: call_id(run_id, &job.job_id, &job.binding.attempt_id, transport_no),
                run_id: run_id.into(),
                job_id: job.job_id.clone(),
                semantic_attempt_id: job.binding.attempt_id.clone(),
                transport_no,
                request_digest,
                request_bytes,
                deadline_monotonic_ms: deadline,
            };
            if tx
                .query_row(
                    "SELECT 1 FROM open_exec_v1_calls WHERE call_id=?1",
                    [call.call_id.as_str()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
                .is_some()
            {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            tx.execute(
                "INSERT INTO open_exec_v1_calls(call_id,run_id,job_id,semantic_attempt_id,transport_no,request_bytes,request_digest,issued_at_monotonic_ms,deadline_monotonic_ms,reservation_tokens,call_state,completion_digest,outcome_kind,raw_or_prefix,raw_length,input_tokens,output_tokens,reasoning_tokens) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'issued',NULL,NULL,NULL,NULL,NULL,NULL,NULL)",
                params![call.call_id, run_id, job.job_id, job.binding.attempt_id, transport_no.to_string(), call.request_bytes, call.request_digest, now.monotonic_ms.to_string(), deadline.to_string(), reservation.to_string()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "UPDATE open_exec_v1_jobs SET job_state='in_flight' WHERE run_id=?1 AND job_id=?2 AND job_state IN ('queued','retryable')",
                params![run_id, job.job_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            issued = issued
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            result.push(call);
        }
        let state = if result.is_empty() {
            current.state
        } else {
            RunState::Running
        };
        tx.execute(
            "UPDATE open_exec_v1_runs SET state=?2,last_monotonic_ms=?3,issued_calls=?4,reserved_tokens=?5 WHERE run_id=?1",
            params![run_id, run_state_str(state), now.monotonic_ms.to_string(), issued.to_string(), reserved.to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        if result.is_empty() && blocked_by_limit {
            self.execution_stop_with_reason(
                run_id,
                now,
                StopReason::LimitReached,
                RunState::Stopped,
                true,
            )?;
            return Err(Error::new("LIMIT_REACHED"));
        }
        Ok(result)
    }

    pub(crate) fn execution_store_completion(
        &mut self,
        run_id: &str,
        completion: &MockCompletion,
        now: &ExecutionClockSample,
    ) -> Result<StoredCompletion> {
        completion.outcome.validate_transport()?;
        let completion_digest = completion.digest()?;
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let run = read_run_tx(&tx, run_id)?.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if run.session_id != now.session_id || now.monotonic_ms < run.last_ms {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        let (call_run, job_id, _semantic_attempt_id, transport_no, request_bytes, request_digest, deadline, call_state, existing_digest, reservation): (String, String, String, String, Vec<u8>, String, String, String, Option<String>, String) = tx
            .query_row(
                "SELECT run_id,job_id,semantic_attempt_id,transport_no,request_bytes,request_digest,deadline_monotonic_ms,call_state,completion_digest,reservation_tokens FROM open_exec_v1_calls WHERE call_id=?1",
                [completion.call_id.as_str()],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?,row.get(8)?,row.get(9)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if call_run != run_id
            || completion.request_digest != request_digest
            || digest_bytes(&request_bytes) != request_digest
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if call_run != run_id || completion.request_digest != request_digest {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if let Some(existing_digest) = existing_digest {
            if existing_digest == completion_digest {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                if let Some(fence) = fence {
                    fence.release()?;
                }
                return Ok(StoredCompletion {
                    call_id: completion.call_id.clone(),
                    job_id,
                    transport_no: crate::parse_counter(&transport_no)?,
                    raw: response_bytes(&completion.outcome),
                    outcome: completion.outcome.clone(),
                    duplicate: true,
                    late: false,
                    too_large: false,
                });
            }
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        if call_state != "issued" && call_state != "outcome_unknown" && call_state != "timed_out" {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let deadline = crate::parse_counter(&deadline)?;
        if run.state.terminal() || now.monotonic_ms >= deadline {
            // A callback can be the first observer of expiry. Settle the
            // identical set of issued deadlines as the timer, including the
            // retry limit. A previously timed-out call cannot alter a newer job.
            let stop_reason = if !run.state.terminal() && call_state == "issued" {
                expire_due_calls(&tx, &run, now)?
            } else {
                None
            };
            tx.execute(
                "UPDATE open_exec_v1_calls SET call_state='timed_out',completion_digest=?2,outcome_kind='late' WHERE call_id=?1",
                params![completion.call_id, completion_digest],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let stop = stop_reason
                .map(|reason| Self::execution_fence_stop(&tx, &run, now, reason, RunState::Stopped))
                .transpose()?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(fence) = fence {
                fence.release()?;
            }
            if let Some(stop) = stop {
                self.execution_finish_stop(run_id, stop, true)?;
            }
            return Ok(StoredCompletion {
                call_id: completion.call_id.clone(),
                job_id,
                transport_no: crate::parse_counter(&transport_no)?,
                raw: response_bytes(&completion.outcome),
                outcome: completion.outcome.clone(),
                duplicate: false,
                late: true,
                too_large: false,
            });
        }
        let max_response = run.spec.policy.max_response_bytes as usize;
        let response = response_bytes(&completion.outcome);
        let too_large = response
            .as_ref()
            .is_some_and(|bytes| bytes.len() > max_response);
        let stored_response = response
            .as_ref()
            .map(|bytes| bytes[..bytes.len().min(max_response)].to_vec());
        let raw_digest = stored_response.as_deref().map(digest_bytes);
        let outcome_kind = match &completion.outcome {
            MockCompletionOutcome::Response { .. } => {
                if too_large {
                    "response_too_large"
                } else {
                    "response"
                }
            }
            MockCompletionOutcome::TransportError { code } => code.as_str(),
        };
        let total_length = response.as_ref().map(|bytes| bytes.len().to_string());
        let input_tokens = completion.usage.input_tokens.map(|value| value.to_string());
        let output_tokens = completion
            .usage
            .output_tokens
            .map(|value| value.to_string());
        let reasoning_tokens = completion
            .usage
            .reasoning_tokens
            .map(|value| value.to_string());
        let known_sum = completion.usage.known_sum()?;
        let usage_exceeded = known_sum > crate::parse_counter(&reservation)?;
        let next_state = "response_stored";
        tx.execute(
            "UPDATE open_exec_v1_calls SET call_state=?2,completion_digest=?3,outcome_kind=?4,raw_or_prefix=?5,raw_length=?6,raw_digest=?7,input_tokens=?8,output_tokens=?9,reasoning_tokens=?10 WHERE call_id=?1",
            params![completion.call_id, next_state, completion_digest, outcome_kind, stored_response, total_length, raw_digest, input_tokens, output_tokens, reasoning_tokens],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_exec_v1_jobs SET job_state='response_stored' WHERE run_id=?1 AND job_id=?2",
            params![run_id, job_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_exec_v1_runs SET last_monotonic_ms=?2 WHERE run_id=?1",
            params![run_id, now.monotonic_ms.to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        if usage_exceeded {
            self.execution_stop_with_reason(
                run_id,
                now,
                StopReason::UsageReservationExceeded,
                RunState::Stopped,
                true,
            )?;
            return Err(Error::new("USAGE_RESERVATION_EXCEEDED"));
        }
        Ok(StoredCompletion {
            call_id: completion.call_id.clone(),
            job_id,
            transport_no: crate::parse_counter(&transport_no)?,
            raw: stored_response,
            outcome: completion.outcome.clone(),
            duplicate: false,
            late: false,
            too_large,
        })
    }

    pub(crate) fn execution_run_id_for_call(&self, call_id: &str) -> Result<String> {
        self.conn
            .query_row(
                "SELECT run_id FROM open_exec_v1_calls WHERE call_id=?1",
                [call_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))
    }

    pub(crate) fn execution_policy(&self, run_id: &str) -> Result<MockExecutionPolicy> {
        let run = self
            .read_run(run_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        Ok(run.spec.policy)
    }

    pub(crate) fn execution_stop_current(
        &mut self,
        run_id: &str,
        session_id: &str,
        reason: StopReason,
    ) -> Result<RunSnapshot> {
        let run = self
            .read_run(run_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if run.session_id != session_id {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        let now = ExecutionClockSample {
            session_id: session_id.into(),
            monotonic_ms: run.last_ms,
        };
        self.execution_stop(run_id, &now, reason)
    }

    pub(crate) fn execution_stop_current_before_cleanup(
        &mut self,
        run_id: &str,
        session_id: &str,
        reason: StopReason,
    ) -> Result<RunSnapshot> {
        let run = self
            .read_run(run_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if run.session_id != session_id {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        let now = ExecutionClockSample {
            session_id: session_id.into(),
            monotonic_ms: run.last_ms,
        };
        self.execution_stop_with_reason(run_id, &now, reason, RunState::Stopped, false)?;
        self.execution_snapshot(run_id, None)
    }

    pub(crate) fn execution_finalize_call(
        &mut self,
        run_id: &str,
        call_id: &str,
        disposition: CompletionDisposition,
        job_state: &str,
        outcome: Option<&str>,
        event_ref: Option<&AcceptedOpenEventRef>,
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let event_json = event_ref.map(|event| {
            serde_json::json!({"event_id":event.event_id,"seq":event.seq,"event_digest":event.event_digest})
        });
        let state = match disposition {
            CompletionDisposition::Applied => "applied",
            CompletionDisposition::Staged => "staged",
            CompletionDisposition::TechnicalStop => "technical_error",
            CompletionDisposition::IgnoredLate => "timed_out",
            CompletionDisposition::Stored
            | CompletionDisposition::Duplicate
            | CompletionDisposition::RejectedBinding => "response_stored",
        };
        let updated = tx
            .execute(
                "UPDATE open_exec_v1_calls SET call_state=?3 WHERE call_id=?1 AND run_id=?2",
                params![call_id, run_id, state],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if updated != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.execute(
            "UPDATE open_exec_v1_jobs SET job_state=?3,disposition=?4,outcome=?5,event_ref_json=?6 WHERE run_id=?1 AND job_id=(SELECT job_id FROM open_exec_v1_calls WHERE call_id=?2)",
            params![run_id, call_id, job_state, disposition_str(disposition), outcome, event_json.map(|value| value.to_string())],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let audit_id = format!("exec-{run_id}-{call_id}-{state}");
        tx.execute(
            "INSERT OR IGNORE INTO open_exec_v1_audit(audit_id,run_id,call_id,code,metadata_json) VALUES (?1,?2,?3,?4,?5)",
            params![audit_id, run_id, call_id, disposition_str(disposition), serde_json::json!({"job_state":job_state,"outcome":outcome}).to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn execution_reconcile_after_admission(&mut self, run_id: &str) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let job_ids: Vec<String> = {
            let mut statement = tx
                .prepare("SELECT job_id FROM open_exec_v1_jobs WHERE run_id=?1 ORDER BY job_id")
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let rows = statement
                .query_map([run_id], |row| row.get::<_, String>(0))
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
        };
        for job_id in job_ids {
            if let Some((event_id, event_digest, seq)) = tx
                .query_row(
                    "SELECT event_id,event_digest,seq FROM open_v1_jobs WHERE idempotency_key=?1",
                    [job_id.as_str()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
            {
                let event_ref = serde_json::json!({
                    "event_id": event_id,
                    "seq": seq,
                    "event_digest": event_digest,
                })
                .to_string();
                tx.execute(
                    "UPDATE open_exec_v1_jobs SET job_state='applied',disposition='applied',outcome='accepted',event_ref_json=?3 WHERE run_id=?1 AND job_id=?2 AND job_state NOT IN ('applied','domain_rejected','clarified','rejected')",
                    params![run_id, job_id, event_ref],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                    "UPDATE open_exec_v1_calls SET call_state='applied' WHERE run_id=?1 AND job_id=?2 AND call_state IN ('response_stored','staged')",
                    params![run_id, job_id],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                continue;
            }
            let status: Option<String> = tx
                .query_row(
                    "SELECT status FROM open_v1_pending_jobs WHERE job_id=?1",
                    [job_id.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let Some(status) = status else { continue };
            let (job_state, disposition, outcome) = match status.as_str() {
                "clarified" => ("clarified", "stored", "clarified"),
                "rejected" => ("domain_rejected", "stored", "rejected"),
                _ => continue,
            };
            tx.execute(
                "UPDATE open_exec_v1_jobs SET job_state=?3,disposition=?4,outcome=?5 WHERE run_id=?1 AND job_id=?2 AND job_state NOT IN ('applied','domain_rejected','clarified','rejected')",
                params![run_id, job_id, job_state, disposition, outcome],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "UPDATE open_exec_v1_calls SET call_state='response_stored' WHERE run_id=?1 AND job_id=?2 AND call_state IN ('response_stored','staged')",
                params![run_id, job_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn execution_mark_retryable(
        &mut self,
        run_id: &str,
        call_id: &str,
        code: &str,
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_exec_v1_calls SET call_state='technical_error',outcome_kind=?3 WHERE call_id=?1 AND run_id=?2",
            params![call_id, run_id, code],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_exec_v1_jobs SET job_state='retryable',outcome=?3 WHERE run_id=?1 AND job_id=(SELECT job_id FROM open_exec_v1_calls WHERE call_id=?2)",
            params![run_id, call_id, code],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn execution_advance_deadlines(
        &mut self,
        run_id: &str,
        now: &ExecutionClockSample,
    ) -> Result<RunSnapshot> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let run = read_run_tx(&tx, run_id)?.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if run.session_id != now.session_id || now.monotonic_ms < run.last_ms {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        let stop = expire_due_calls(&tx, &run, now)?
            .map(|reason| Self::execution_fence_stop(&tx, &run, now, reason, RunState::Stopped))
            .transpose()?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        if let Some(stop) = stop {
            self.execution_finish_stop(run_id, stop, true)?;
        }
        self.execution_snapshot(run_id, None)
    }

    pub(crate) fn execution_stop(
        &mut self,
        run_id: &str,
        now: &ExecutionClockSample,
        reason: StopReason,
    ) -> Result<RunSnapshot> {
        self.execution_stop_with_reason(run_id, now, reason, RunState::Stopped, true)?;
        self.execution_snapshot(run_id, None)
    }

    pub(crate) fn execution_complete_if_terminal(&mut self, run_id: &str) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let run = read_run_tx(&tx, run_id)?.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if run.state.terminal() {
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(fence) = fence {
                fence.release()?;
            }
            return Ok(());
        }
        let unresolved: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM open_exec_v1_jobs WHERE run_id=?1 AND job_state NOT IN ('applied','domain_rejected','clarified','rejected','invalidated')",
                [run_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let in_flight: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM open_exec_v1_calls WHERE run_id=?1 AND call_state='issued'",
                [run_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if unresolved == 0 && in_flight == 0 {
            tx.execute(
                "UPDATE open_exec_v1_runs SET state='completed',stop_reason=NULL WHERE run_id=?1",
                [run_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "UPDATE open_exec_v1_meta SET value='' WHERE key='active_run_id' AND value=?1",
                [run_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    fn execution_stop_with_reason(
        &mut self,
        run_id: &str,
        now: &ExecutionClockSample,
        reason: StopReason,
        final_state: RunState,
        cleanup: bool,
    ) -> Result<()> {
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some(current) = read_run_tx(&tx, run_id)? else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        let stop = if current.state.terminal() {
            None
        } else {
            Some(Self::execution_fence_stop(
                &tx,
                &current,
                now,
                reason,
                final_state,
            )?)
        };
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        if let Some(stop) = stop {
            self.execution_finish_stop(run_id, stop, cleanup)?;
        }
        Ok(())
    }

    // Deadline settlement and its fence are one durable decision. Dispatch
    // cleanup remains separately resumable from the journal written here.
    fn execution_fence_stop(
        tx: &Transaction<'_>,
        current: &RunRow,
        now: &ExecutionClockSample,
        reason: StopReason,
        final_state: RunState,
    ) -> Result<FencedExecutionStop> {
        if (current.session_id != now.session_id && final_state != RunState::PausedRecovery)
            || now.monotonic_ms < current.last_ms
        {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        let authoritative_epoch = crate::parse_counter(&super::meta_value_tx(tx, "run_epoch")?)?;
        let authoritative_generation =
            crate::parse_counter(&super::meta_value_tx(tx, "writer_generation")?)?;
        if current.run_epoch != authoritative_epoch
            || current.writer_generation != authoritative_generation
        {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let next_epoch = authoritative_epoch
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let run_id = &current.run_id;
        let operation_id = format!("stop-{run_id}-{next_epoch}");
        tx.execute("INSERT OR IGNORE INTO open_exec_v1_journal(operation_id,run_id,operation_kind,payload_digest,state) VALUES (?1,?2,'stop',?3,'fenced')", params![operation_id,run_id,digest_bytes(format!("{run_id}:{next_epoch}").as_bytes())]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_v1_meta SET value=?1 WHERE key='run_epoch'",
            [next_epoch.to_string()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute("UPDATE open_v1_meta SET value='1' WHERE key='paused'", [])
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute("UPDATE open_exec_v1_runs SET state=?2,stop_reason=?3,last_monotonic_ms=?4,run_epoch=?5 WHERE run_id=?1", params![run_id,run_state_str(final_state),stop_reason_str(reason),now.monotonic_ms.to_string(),next_epoch.to_string()]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute("UPDATE open_exec_v1_calls SET call_state='outcome_unknown' WHERE run_id=?1 AND call_state='issued'", [run_id]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        // A response that reached durable storage without a trusted domain
        // admission is not an accepted effect.  Recovery must close that
        // call together with its invalidated job; leaving it as
        // response_stored would make the ledger claim a still-deliverable
        // result after the run has been fenced.
        tx.execute("UPDATE open_exec_v1_calls SET call_state='invalidated',outcome_kind='recovery' WHERE run_id=?1 AND call_state IN ('response_stored','staged')", [run_id]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute("UPDATE open_exec_v1_jobs SET job_state='invalidated',outcome=?2 WHERE run_id=?1 AND job_state NOT IN ('applied','domain_rejected','clarified')", params![run_id,stop_reason_str(reason)]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(FencedExecutionStop {
            operation_id,
            next_epoch,
            reason,
        })
    }

    fn execution_finish_stop(
        &mut self,
        run_id: &str,
        stop: FencedExecutionStop,
        cleanup: bool,
    ) -> Result<()> {
        self.run_epoch = stop.next_epoch;
        self.paused = true;
        if cleanup {
            self.execution_cleanup_stop_journal(
                run_id,
                &stop.operation_id,
                stop_reason_str(stop.reason),
            )?;
        }
        Ok(())
    }

    fn execution_recover_new_session(&mut self, session_id: &str) -> Result<()> {
        let ids: Vec<String> = {
            let mut statement = self.conn.prepare("SELECT run_id FROM open_exec_v1_runs WHERE state IN ('bound','running') AND session_id<>?1 ORDER BY run_id").map_err(|_| Error::new("STORAGE_ERROR"))?;
            let rows = statement
                .query_map([session_id], |row| row.get::<_, String>(0))
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| Error::new("STORAGE_ERROR"))?
        };
        for run_id in ids {
            // Reconcile any already-admitted trusted event before fencing the
            // old session.  This is the only path that may turn a stored
            // response into an applied call during recovery.
            self.execution_reconcile_after_admission(&run_id)?;
            let last_ms = self.read_run(&run_id)?.map(|run| run.last_ms).unwrap_or(0);
            self.execution_stop_with_reason(
                &run_id,
                &ExecutionClockSample {
                    session_id: session_id.into(),
                    monotonic_ms: last_ms,
                },
                StopReason::Recovery,
                RunState::PausedRecovery,
                true,
            )?;
        }
        Ok(())
    }

    fn execution_recover_fenced_journals(&mut self) -> Result<()> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT operation_id,run_id FROM open_exec_v1_journal WHERE operation_kind='stop' AND state='fenced' ORDER BY operation_id",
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
        for (operation_id, run_id) in journals {
            let reason = self
                .read_run(&run_id)?
                .and_then(|run| run.stop_reason)
                .unwrap_or(StopReason::Recovery);
            self.execution_cleanup_stop_journal(&run_id, &operation_id, stop_reason_str(reason))?;
        }
        Ok(())
    }

    fn execution_cleanup_stop_journal(
        &mut self,
        run_id: &str,
        operation_id: &str,
        outcome_code: &str,
    ) -> Result<()> {
        // Reconcile already committed trusted effects before removing
        // uncommitted dispatches.  This ordering is the recovery contract.
        self.recover_trusted_settlements()?;
        self.execution_reconcile_after_admission(run_id)?;
        self.invalidate_trusted_dispatches(outcome_code)?;
        let fence = self.writer_fence()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_exec_v1_journal SET state='cleaned' WHERE operation_id=?1 AND run_id=?2 AND state='fenced'",
            params![operation_id, run_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(fence) = fence {
            fence.release()?;
        }
        Ok(())
    }

    pub(crate) fn execution_snapshot(
        &self,
        run_id: &str,
        mock_invocations: Option<u64>,
    ) -> Result<RunSnapshot> {
        let run = self
            .read_run(run_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        self.execution_validate_integrity(run_id)?;
        let mut jobs = Vec::new();
        let mut statement = self.conn.prepare("SELECT job_id,job_state,semantic_attempt_id,disposition,outcome FROM open_exec_v1_jobs WHERE run_id=?1 ORDER BY job_id").map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([run_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for row in rows {
            let (job_id, state, attempt, disposition, outcome) =
                row.map_err(|_| Error::new("STORAGE_ERROR"))?;
            let mut calls = Vec::new();
            let mut transport = 0;
            let mut call_stmt=self.conn.prepare("SELECT call_id,transport_no FROM open_exec_v1_calls WHERE run_id=?1 AND job_id=?2 ORDER BY CAST(transport_no AS INTEGER)").map_err(|_| Error::new("STORAGE_ERROR"))?;
            let call_rows = call_stmt
                .query_map(params![run_id, job_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            for call in call_rows {
                let (id, no) = call.map_err(|_| Error::new("STORAGE_ERROR"))?;
                calls.push(id);
                transport = crate::parse_counter(&no)?;
            }
            jobs.push(JobSnapshot {
                job_id,
                state,
                semantic_attempt_id: attempt,
                transport_no: transport,
                call_ids: calls,
                disposition: disposition.and_then(|value| parse_disposition(&value)),
                outcome,
            });
        }
        let mut known_usage = BTreeMap::new();
        let mut unknown_call_ids = Vec::new();
        let mut usage_stmt=self.conn.prepare("SELECT call_id,input_tokens,output_tokens,reasoning_tokens FROM open_exec_v1_calls WHERE run_id=?1 ORDER BY call_id").map_err(|_| Error::new("STORAGE_ERROR"))?;
        let usage_rows = usage_stmt
            .query_map([run_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for row in usage_rows {
            let (id, a, b, c) = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
            let usage = MockUsage {
                input_tokens: a.as_deref().map(crate::parse_counter).transpose()?,
                output_tokens: b.as_deref().map(crate::parse_counter).transpose()?,
                reasoning_tokens: c.as_deref().map(crate::parse_counter).transpose()?,
            };
            if usage.input_tokens.is_some()
                || usage.output_tokens.is_some()
                || usage.reasoning_tokens.is_some()
            {
                known_usage.insert(id, usage);
            } else {
                unknown_call_ids.push(id);
            }
        }
        let in_flight: u64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM open_exec_v1_calls WHERE run_id=?1 AND call_state='issued'",
                [run_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))? as u64;
        let accepted_event_refs: Vec<String> = self.conn.prepare("SELECT event_ref_json FROM open_exec_v1_jobs WHERE run_id=?1 AND event_ref_json IS NOT NULL ORDER BY job_id").map_err(|_| Error::new("STORAGE_ERROR"))?.query_map([run_id],|row|row.get::<_,String>(0)).map_err(|_| Error::new("STORAGE_ERROR"))?.collect::<std::result::Result<Vec<_>,_>>().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(RunSnapshot {
            protocol_version: run.spec.protocol_version.clone(),
            run_id: run.run_id,
            dispatch_set_id: run.dispatch_set_id,
            execution_mode: run.spec.execution_mode.clone(),
            state: run.state,
            stop_reason: run.stop_reason,
            jobs,
            issued_calls: run.issued_calls,
            reserved_tokens: run.reserved_tokens,
            in_flight,
            known_usage,
            unknown_call_ids,
            accepted_event_refs,
            real_model_calls: 0,
            mock_invocations,
            billing: "mock_zero".into(),
            ledger_digest: self.execution_ledger_digest()?,
            projection_digest: self.projection()?.semantic_digest()?,
            replay_digest: self.execution_replay_digest()?,
        })
    }

    fn execution_validate_integrity(&self, run_id: &str) -> Result<()> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT request_bytes,request_digest,raw_or_prefix,raw_length,raw_digest FROM open_exec_v1_calls WHERE run_id=?1 ORDER BY call_id",
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = statement
            .query_map([run_id], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for row in rows {
            let (request_bytes, request_digest, raw_or_prefix, raw_length, raw_digest) =
                row.map_err(|_| Error::new("CORRUPT_STATE"))?;
            if digest_bytes(&request_bytes) != request_digest {
                return Err(Error::new("CORRUPT_STATE"));
            }
            match (raw_or_prefix, raw_length, raw_digest) {
                (Some(prefix), Some(length), Some(digest)) => {
                    if crate::parse_counter(&length)? < prefix.len() as u64
                        || digest_bytes(&prefix) != digest
                    {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                }
                (None, None, None) => {}
                _ => return Err(Error::new("CORRUPT_STATE")),
            }
        }
        Ok(())
    }

    pub(crate) fn execution_evidence_summary(&self, run_id: &str) -> Result<Value> {
        let run = self
            .read_run(run_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        self.execution_validate_integrity(run_id)?;
        let snapshot = self.execution_snapshot(run_id, None)?;
        let count = |table: &str| -> Result<u64> {
            self.conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .map(|value| value as u64)
                .map_err(|_| Error::new("STORAGE_ERROR"))
        };
        let scoped_count = |table: &str, column: &str| -> Result<u64> {
            self.conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE {column}=?1"),
                    [run_id],
                    |row| row.get::<_, i64>(0),
                )
                .map(|value| value as u64)
                .map_err(|_| Error::new("STORAGE_ERROR"))
        };
        let meta = serde_json::json!({
            "paused": super::meta_value(&self.conn, "paused")?,
            "run_epoch": super::meta_value(&self.conn, "run_epoch")?,
            "writer_generation": super::meta_value(&self.conn, "writer_generation")?,
            "active_run_id": self
                .conn
                .query_row(
                    "SELECT value FROM open_exec_v1_meta WHERE key='active_run_id'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .map_err(|_| Error::new("CORRUPT_STATE"))?
        });
        let dispatch = self
            .conn
            .query_row(
                "SELECT dispatch_set_id,state,run_epoch,writer_generation,base_head,pack_digest,members_json,ordered_job_ids_json FROM open_v2_dispatch_sets WHERE dispatch_set_id=?1",
                [run.dispatch_set_id.as_str()],
                |row| {
                    Ok(serde_json::json!({
                        "dispatch_set_id": row.get::<_, String>(0)?,
                        "state": row.get::<_, String>(1)?,
                        "run_epoch": row.get::<_, String>(2)?,
                        "writer_generation": row.get::<_, String>(3)?,
                        "base_head": row.get::<_, String>(4)?,
                        "pack_digest": row.get::<_, String>(5)?,
                        "members_json": row.get::<_, String>(6)?,
                        "ordered_job_ids_json": row.get::<_, String>(7)?
                    }))
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut calls = Vec::new();
        let mut call_statement = self
            .conn
            .prepare("SELECT call_id,job_id,transport_no,call_state,request_digest,outcome_kind,raw_length,input_tokens,output_tokens,reasoning_tokens FROM open_exec_v1_calls WHERE run_id=?1 ORDER BY CAST(transport_no AS INTEGER),call_id")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let call_rows = call_statement
            .query_map([run_id], |row| {
                Ok(serde_json::json!({
                    "call_id": row.get::<_, String>(0)?,
                    "job_id": row.get::<_, String>(1)?,
                    "transport_no": row.get::<_, String>(2)?,
                    "call_state": row.get::<_, String>(3)?,
                    "request_digest": row.get::<_, String>(4)?,
                    "outcome_kind": row.get::<_, Option<String>>(5)?,
                    "raw_length": row.get::<_, Option<String>>(6)?,
                    "input_tokens": row.get::<_, Option<String>>(7)?,
                    "output_tokens": row.get::<_, Option<String>>(8)?,
                    "reasoning_tokens": row.get::<_, Option<String>>(9)?
                }))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for row in call_rows {
            calls.push(row.map_err(|_| Error::new("STORAGE_ERROR"))?);
        }
        let mut journal = Vec::new();
        let mut journal_statement = self
            .conn
            .prepare("SELECT operation_id,run_id,operation_kind,payload_digest,state FROM open_exec_v1_journal WHERE run_id=?1 ORDER BY operation_id")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let journal_rows = journal_statement
            .query_map([run_id], |row| {
                Ok(serde_json::json!({
                    "operation_id": row.get::<_, String>(0)?,
                    "run_id": row.get::<_, String>(1)?,
                    "operation_kind": row.get::<_, String>(2)?,
                    "payload_digest": row.get::<_, String>(3)?,
                    "state": row.get::<_, String>(4)?
                }))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        for row in journal_rows {
            journal.push(row.map_err(|_| Error::new("STORAGE_ERROR"))?);
        }
        Ok(serde_json::json!({
            "run": {
                "run_id": snapshot.run_id,
                "state": run_state_str(snapshot.state),
                "stop_reason": snapshot.stop_reason.map(stop_reason_str),
                "run_epoch": run.run_epoch,
                "writer_generation": run.writer_generation,
                "issued_calls": snapshot.issued_calls,
                "reserved_tokens": snapshot.reserved_tokens,
                "in_flight": snapshot.in_flight,
                "ledger_digest": snapshot.ledger_digest,
                "projection_digest": snapshot.projection_digest,
                "replay_digest": snapshot.replay_digest
            },
            "meta": meta,
            "dispatch": dispatch,
            "rows": {
                "execution_runs": count("open_exec_v1_runs")?,
                "execution_jobs": scoped_count("open_exec_v1_jobs", "run_id")?,
                "execution_calls": scoped_count("open_exec_v1_calls", "run_id")?,
                "execution_journal": scoped_count("open_exec_v1_journal", "run_id")?,
                "execution_audit": scoped_count("open_exec_v1_audit", "run_id")?,
                "events": count("open_v1_events")?,
                "receipts": count("open_v1_visibility")?,
                "outbox": count("open_v1_outbox")?,
                "narration": count("open_v1_narration")?,
                "pending_jobs": count("open_v1_pending_jobs")?,
                "candidates": count("open_v2_candidates")?
            },
            "calls": calls,
            "journal": journal
        }))
    }

    pub(crate) fn execution_require_schema(&self) -> Result<()> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE 'open_exec_v1_%'", [], |row|row.get(0)).map_err(|_| Error::new("STORAGE_ERROR"))?;
        if count != 6 {
            return Err(Error::new("REGISTRY_REQUIRED"));
        }
        let version: String = self
            .conn
            .query_row(
                "SELECT value FROM open_exec_v1_meta WHERE key='schema_version'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if version != EXECUTION_SCHEMA_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        Ok(())
    }

    fn read_run(&self, run_id: &str) -> Result<Option<RunRow>> {
        read_run_conn(&self.conn, run_id)
    }

    fn execution_ordered_jobs(&self, dispatch_set_id: &str) -> Result<Vec<String>> {
        self.conn
            .query_row(
                "SELECT ordered_job_ids_json FROM open_v2_dispatch_sets WHERE dispatch_set_id=?1",
                [dispatch_set_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .map(|json| serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")))
            .transpose()?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))
    }

    fn execution_job_context(
        &self,
        run_id: &str,
        job_id: &str,
    ) -> Result<Option<ExecutionJobContext>> {
        let row: Option<ExecutionJobContextRow> = self.conn.query_row("SELECT job_id,original_text,request_digest,binding_json,envelope_json,job_state,semantic_attempt_id,(SELECT MAX(transport_no) FROM open_exec_v1_calls WHERE run_id=?1 AND job_id=?2) FROM open_exec_v1_jobs WHERE run_id=?1 AND job_id=?2",params![run_id,job_id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?))).optional().map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some((
            job_id,
            original_text,
            request_digest,
            binding_json,
            envelope_json,
            state,
            _attempt,
            latest,
        )) = row
        else {
            return Ok(None);
        };
        let binding: TrustedJobBinding =
            serde_json::from_value(crate::wire::parse_json_strict(binding_json.as_bytes())?)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let envelope: HostContextEnvelopeV1 =
            serde_json::from_value(crate::wire::parse_json_strict(envelope_json.as_bytes())?)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let call_count: u64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM open_exec_v1_calls WHERE run_id=?1 AND job_id=?2",
                params![run_id, job_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))? as u64;
        Ok(Some(ExecutionJobContext {
            job_id,
            original_text,
            request_digest,
            binding,
            envelope,
            state,
            call_count,
            latest_transport_no: latest.as_deref().map(crate::parse_counter).transpose()?,
        }))
    }

    fn execution_ledger_digest(&self) -> Result<String> {
        let mut all = Vec::new();
        for (table, order) in [
            ("open_exec_v1_meta", "key"),
            ("open_exec_v1_runs", "run_id"),
            ("open_exec_v1_jobs", "run_id,job_id"),
            ("open_exec_v1_calls", "call_id"),
            ("open_exec_v1_journal", "operation_id"),
            ("open_exec_v1_audit", "audit_id"),
        ] {
            let mut statement = self
                .conn
                .prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let column_count = statement.column_count();
            let rows = statement
                .query_map([], |row| {
                    let mut values = Vec::new();
                    for index in 0..column_count {
                        let value: rusqlite::types::Value = row.get(index)?;
                        values.push(sql_value(value));
                    }
                    Ok(values)
                })
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let mut table_rows = Vec::new();
            for row in rows {
                table_rows.push(row.map_err(|_| Error::new("STORAGE_ERROR"))?);
            }
            all.push(serde_json::json!({"table":table,"rows":table_rows}));
        }
        Ok(digest_bytes(&crate::canonical_json(&Value::Array(all))?))
    }

    fn execution_replay_digest(&self) -> Result<String> {
        let events = self.events()?;
        let value = serde_json::to_value(events).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        Ok(digest_bytes(&crate::canonical_json(&value)?))
    }
}

fn read_run_conn(conn: &Connection, run_id: &str) -> Result<Option<RunRow>> {
    conn.query_row("SELECT run_id,dispatch_set_id,spec_digest,spec_json,session_id,state,stop_reason,start_monotonic_ms,last_monotonic_ms,run_epoch,writer_generation,issued_calls,reserved_tokens FROM open_exec_v1_runs WHERE run_id=?1",[run_id],|row|Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?,row.get::<_,String>(4)?,row.get::<_,String>(5)?,row.get::<_,Option<String>>(6)?,row.get::<_,String>(7)?,row.get::<_,String>(8)?,row.get::<_,String>(9)?,row.get::<_,String>(10)?,row.get::<_,String>(11)?,row.get::<_,String>(12)?))).optional().map_err(|_| Error::new("STORAGE_ERROR"))?.map(|(run_id,dispatch_set_id,spec_digest,spec_json,session_id,state,stop_reason,start,last,epoch,generation,issued,reserved)|{let spec:MockRunSpec=serde_json::from_value(crate::wire::parse_json_strict(spec_json.as_bytes())?).map_err(|_| Error::new("CORRUPT_STATE"))?;Ok(RunRow{run_id,dispatch_set_id,spec,spec_digest,session_id,state:parse_run_state(&state)?,stop_reason:stop_reason.as_deref().map(parse_stop_reason).transpose()?,start_ms:crate::parse_counter(&start)?,last_ms:crate::parse_counter(&last)?,run_epoch:crate::parse_counter(&epoch)?,writer_generation:crate::parse_counter(&generation)?,issued_calls:crate::parse_counter(&issued)?,reserved_tokens:crate::parse_counter(&reserved)?})}).transpose()
}

/// Settle all call deadlines against the same transaction and clock sample.
fn expire_due_calls(
    tx: &Transaction<'_>,
    run: &RunRow,
    now: &ExecutionClockSample,
) -> Result<Option<StopReason>> {
    if run.state.terminal() {
        return Ok(None);
    }
    let run_id = &run.run_id;
    let run_deadline = run
        .start_ms
        .checked_add(run.spec.policy.run_timeout_ms)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    if now.monotonic_ms >= run_deadline {
        return Ok(Some(StopReason::RunDeadline));
    }
    let mut statement = tx.prepare("SELECT call_id,job_id,transport_no,deadline_monotonic_ms FROM open_exec_v1_calls WHERE run_id=?1 AND call_state='issued'").map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([run_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let expired: Vec<_> = rows
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    drop(statement);
    let mut retry_budget_exhausted = false;
    for (call_id, job_id, transport_no, deadline) in expired {
        if now.monotonic_ms >= crate::parse_counter(&deadline)? {
            tx.execute("UPDATE open_exec_v1_calls SET call_state='timed_out',outcome_kind='call_timeout' WHERE call_id=?1", [call_id.as_str()]).map_err(|_| Error::new("STORAGE_ERROR"))?;
            if crate::parse_counter(&transport_no)?.saturating_add(1)
                >= run.spec.policy.max_calls_per_job
            {
                retry_budget_exhausted = true;
                tx.execute("UPDATE open_exec_v1_jobs SET job_state='invalidated',outcome='transport_exhausted' WHERE run_id=?1 AND job_id=?2", params![run_id,job_id]).map_err(|_| Error::new("STORAGE_ERROR"))?;
            } else {
                tx.execute("UPDATE open_exec_v1_jobs SET job_state='retryable',outcome='call_timeout' WHERE run_id=?1 AND job_id=?2", params![run_id,job_id]).map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
        }
    }
    tx.execute(
        "UPDATE open_exec_v1_runs SET last_monotonic_ms=?2 WHERE run_id=?1",
        params![run_id, now.monotonic_ms.to_string()],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(retry_budget_exhausted.then_some(StopReason::TransportExhausted))
}

fn read_run_tx(tx: &Transaction<'_>, run_id: &str) -> Result<Option<RunRow>> {
    // The transaction has the same shape as the connection query; materialize
    // through a temporary connection-independent row tuple.
    tx.query_row("SELECT run_id,dispatch_set_id,spec_digest,spec_json,session_id,state,stop_reason,start_monotonic_ms,last_monotonic_ms,run_epoch,writer_generation,issued_calls,reserved_tokens FROM open_exec_v1_runs WHERE run_id=?1",[run_id],|row|Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?,row.get::<_,String>(4)?,row.get::<_,String>(5)?,row.get::<_,Option<String>>(6)?,row.get::<_,String>(7)?,row.get::<_,String>(8)?,row.get::<_,String>(9)?,row.get::<_,String>(10)?,row.get::<_,String>(11)?,row.get::<_,String>(12)?))).optional().map_err(|_| Error::new("STORAGE_ERROR"))?.map(|(run_id,dispatch_set_id,spec_digest,spec_json,session_id,state,stop_reason,start,last,epoch,generation,issued,reserved)|{let spec:MockRunSpec=serde_json::from_value(crate::wire::parse_json_strict(spec_json.as_bytes())?).map_err(|_| Error::new("CORRUPT_STATE"))?;Ok(RunRow{run_id,dispatch_set_id,spec,spec_digest,session_id,state:parse_run_state(&state)?,stop_reason:stop_reason.as_deref().map(parse_stop_reason).transpose()?,start_ms:crate::parse_counter(&start)?,last_ms:crate::parse_counter(&last)?,run_epoch:crate::parse_counter(&epoch)?,writer_generation:crate::parse_counter(&generation)?,issued_calls:crate::parse_counter(&issued)?,reserved_tokens:crate::parse_counter(&reserved)?})}).transpose()
}

fn read_projection_tx(tx: &Transaction<'_>) -> Result<OpenProjection> {
    let json: String = tx
        .query_row(
            "SELECT json FROM open_v1_projections WHERE id=0",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let value = crate::wire::parse_json_strict(json.as_bytes())?;
    serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
}

fn execution_auth(binding: &TrustedJobBinding) -> Result<AuthContext> {
    match (&binding.role, binding.actor_id_or_none.as_deref()) {
        (OpenRole::ActorIntent | OpenRole::NpcSpeech, Some("player")) => Ok(AuthContext::Player),
        (OpenRole::ActorIntent | OpenRole::NpcSpeech, Some(actor)) if !actor.is_empty() => {
            Ok(AuthContext::Npc(actor.into()))
        }
        _ => Err(Error::new("UNAUTHORIZED")),
    }
}

fn response_bytes(outcome: &MockCompletionOutcome) -> Option<Vec<u8>> {
    match outcome {
        MockCompletionOutcome::Response { raw_bytes } => Some(raw_bytes.clone()),
        MockCompletionOutcome::TransportError { .. } => None,
    }
}
fn run_state_str(value: RunState) -> &'static str {
    match value {
        RunState::Bound => "bound",
        RunState::Running => "running",
        RunState::Completed => "completed",
        RunState::Stopped => "stopped",
        RunState::PausedRecovery => "paused_recovery",
    }
}
fn parse_run_state(value: &str) -> Result<RunState> {
    match value {
        "bound" => Ok(RunState::Bound),
        "running" => Ok(RunState::Running),
        "completed" => Ok(RunState::Completed),
        "stopped" => Ok(RunState::Stopped),
        "paused_recovery" => Ok(RunState::PausedRecovery),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}
fn stop_reason_str(value: StopReason) -> &'static str {
    match value {
        StopReason::ManualStop => "manual_stop",
        StopReason::LimitReached => "limit_reached",
        StopReason::RunDeadline => "run_deadline",
        StopReason::ClockRegression => "clock_regression",
        StopReason::TransportExhausted => "transport_exhausted",
        StopReason::InvalidBinding => "invalid_binding",
        StopReason::UnauthorizedSource => "unauthorized_source",
        StopReason::GlobalUnknown => "global_unknown",
        StopReason::SemanticRejudgeRequiresNewContext => "semantic_rejudge_requires_new_context",
        StopReason::UsageReservationExceeded => "usage_reservation_exceeded",
        StopReason::StorageIntegrity => "storage_integrity",
        StopReason::Recovery => "recovery",
        StopReason::NoProgress => "no_progress",
        StopReason::ScriptMissing => "script_missing",
    }
}
fn parse_stop_reason(value: &str) -> Result<StopReason> {
    match value {
        "manual_stop" => Ok(StopReason::ManualStop),
        "limit_reached" => Ok(StopReason::LimitReached),
        "run_deadline" => Ok(StopReason::RunDeadline),
        "clock_regression" => Ok(StopReason::ClockRegression),
        "transport_exhausted" => Ok(StopReason::TransportExhausted),
        "invalid_binding" => Ok(StopReason::InvalidBinding),
        "unauthorized_source" => Ok(StopReason::UnauthorizedSource),
        "global_unknown" => Ok(StopReason::GlobalUnknown),
        "semantic_rejudge_requires_new_context" => {
            Ok(StopReason::SemanticRejudgeRequiresNewContext)
        }
        "usage_reservation_exceeded" => Ok(StopReason::UsageReservationExceeded),
        "storage_integrity" => Ok(StopReason::StorageIntegrity),
        "recovery" => Ok(StopReason::Recovery),
        "no_progress" => Ok(StopReason::NoProgress),
        "script_missing" => Ok(StopReason::ScriptMissing),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}
fn disposition_str(value: CompletionDisposition) -> &'static str {
    match value {
        CompletionDisposition::Stored => "stored",
        CompletionDisposition::Duplicate => "duplicate",
        CompletionDisposition::IgnoredLate => "ignored_late",
        CompletionDisposition::RejectedBinding => "rejected_binding",
        CompletionDisposition::Applied => "applied",
        CompletionDisposition::Staged => "staged",
        CompletionDisposition::TechnicalStop => "technical_stop",
    }
}
fn parse_disposition(value: &str) -> Option<CompletionDisposition> {
    match value {
        "stored" => Some(CompletionDisposition::Stored),
        "duplicate" => Some(CompletionDisposition::Duplicate),
        "ignored_late" => Some(CompletionDisposition::IgnoredLate),
        "rejected_binding" => Some(CompletionDisposition::RejectedBinding),
        "applied" => Some(CompletionDisposition::Applied),
        "staged" => Some(CompletionDisposition::Staged),
        "technical_stop" => Some(CompletionDisposition::TechnicalStop),
        _ => None,
    }
}
fn sql_value(value: rusqlite::types::Value) -> Value {
    match value {
        rusqlite::types::Value::Null => Value::Null,
        rusqlite::types::Value::Integer(v) => Value::String(v.to_string()),
        rusqlite::types::Value::Real(v) => Value::String(v.to_string()),
        rusqlite::types::Value::Text(v) => Value::String(v),
        rusqlite::types::Value::Blob(v) => Value::Array(v.into_iter().map(Value::from).collect()),
    }
}
