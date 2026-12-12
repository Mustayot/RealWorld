//! Persistent v2 research ledger.  The tables are deliberately separate from
//! the legacy execution ledger and use one immediate transaction per record.

use crate::research_domain::{
    CheckpointRef, ProviderCommitTicket, ResearchHead, ResearchRecord, ResearchWorldPack,
    research_projection_digest,
};
use crate::trusted_single_send::{
    OwnerCapabilityPayload, TrustedSendLedgerEntry, TrustedSendReservation,
};
use crate::{Error, Result, canonical_json};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

mod product_call_evidence;

const MOCK_MEASUREMENT_ORIGIN: &str = "mock.measurement";
const RECONCILIATION_REQUIRED: &str = "RECONCILIATION_REQUIRED";

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS open_research_v2_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_records(record_id TEXT PRIMARY KEY,seq TEXT NOT NULL UNIQUE,json TEXT NOT NULL,digest TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_jobs(job_id TEXT PRIMARY KEY,role TEXT NOT NULL,state TEXT NOT NULL,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_calls(call_id TEXT PRIMARY KEY,job_id TEXT NOT NULL,role TEXT NOT NULL,attempt_id TEXT NOT NULL,request_digest TEXT NOT NULL,request_bytes BLOB NOT NULL,state TEXT NOT NULL,provider_request_digest TEXT,provider_request_bytes BLOB,material_digest TEXT,response_digest TEXT,raw_body BLOB,content_digest TEXT,content_body BLOB);
CREATE TABLE IF NOT EXISTS open_research_v2_commit_tickets(ticket_id TEXT PRIMARY KEY,operation_id TEXT NOT NULL UNIQUE,json TEXT NOT NULL,consumed TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_checkpoints(checkpoint_id TEXT PRIMARY KEY,head_json TEXT NOT NULL,digest TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_mind_items(item_id TEXT PRIMARY KEY,owner TEXT NOT NULL,layer TEXT NOT NULL,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_receipts(receipt_id TEXT PRIMARY KEY,owner TEXT NOT NULL,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_workflows(workflow_id TEXT PRIMARY KEY,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_tasks(task_id TEXT PRIMARY KEY,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_observations(observation_id TEXT PRIMARY KEY,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_outbox(outbox_id TEXT PRIMARY KEY,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_projection(id INTEGER PRIMARY KEY CHECK(id=0),json TEXT NOT NULL,digest TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_branch_origins(branch_id TEXT PRIMARY KEY,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_audit(audit_id TEXT PRIMARY KEY,json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS open_research_v2_trusted_single_sends(approval_id TEXT PRIMARY KEY,nonce TEXT NOT NULL UNIQUE,fixture_raw_sha256 TEXT NOT NULL,fixture_canonical_sha256 TEXT NOT NULL,world_id TEXT NOT NULL,branch_id TEXT NOT NULL,actor_id TEXT NOT NULL,job_id TEXT NOT NULL,attempt_id TEXT NOT NULL,request_sha256 TEXT NOT NULL,request_length_bytes INTEGER NOT NULL,provider_id TEXT NOT NULL,https_origin TEXT NOT NULL,https_path TEXT NOT NULL,model_id TEXT NOT NULL,status TEXT NOT NULL,created_at INTEGER NOT NULL,provider_trace_id TEXT);
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCall {
    pub job_id: String,
    pub role: String,
    pub attempt_id: String,
    pub request_digest: String,
    pub request_bytes: Vec<u8>,
    pub state: String,
    pub provider_request_digest: Option<String>,
    pub provider_request_bytes: Option<Vec<u8>>,
    pub material_digest: Option<String>,
    pub response_digest: Option<String>,
    pub raw_body: Option<Vec<u8>>,
    pub content_digest: Option<String>,
    pub content_body: Option<Vec<u8>>,
}

pub(crate) struct ResearchControlSnapshot {
    pub pack: ResearchWorldPack,
    pub head: ResearchHead,
    pub session_id: String,
    pub paused: bool,
    pub closed: bool,
    pub reason: Option<String>,
    pub pending_reconciliation: bool,
}

pub struct ResearchStore {
    conn: Connection,
    path: Option<PathBuf>,
    world_pack: ResearchWorldPack,
    head: ResearchHead,
    session_id: String,
    records: Vec<ResearchRecord>,
    projection: Value,
    lineage_projection: Value,
    lineage_head_digest: String,
    paused: bool,
    closed: bool,
    pause_reason: Option<String>,
}

impl ResearchStore {
    pub(crate) fn new_mock(pack: &ResearchWorldPack, branch_id: &str) -> Result<Self> {
        pack.validate()?;
        let conn = Connection::open_in_memory().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::initialize(conn, None, pack, branch_id)
    }

    pub(crate) fn create(
        path: impl AsRef<Path>,
        pack: &ResearchWorldPack,
        branch_id: &str,
    ) -> Result<Self> {
        pack.validate_for_ledger()?;
        let path = path.as_ref().to_path_buf();
        let conn = Connection::open(&path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::initialize(conn, Some(path), pack, branch_id)
    }

    pub(crate) fn open(path: impl AsRef<Path>, session_id: &str) -> Result<Self> {
        Self::open_internal(path, session_id, None, None)
    }

    /// Independent cold reader for the offline consequence checker. No
    /// migration, writer acquisition, ticket recovery or network entry.
    #[cfg(test)]
    pub(crate) fn replay_test_ledger(path: impl AsRef<Path>) -> String {
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let tx = conn.transaction().unwrap();
        let meta = |key: &str| -> String {
            tx.query_row(
                "SELECT value FROM open_research_v2_meta WHERE key=?1",
                [key],
                |r| r.get(0),
            )
            .unwrap()
        };
        let head: ResearchHead = serde_json::from_str(&meta("head_json")).unwrap();
        let base: Value = serde_json::from_str(&meta("lineage_projection")).unwrap();
        let mut digest = meta("lineage_head_digest");
        let mut seq: u64 = meta("lineage_record_seq").parse().unwrap();
        let mut statement = tx.prepare("SELECT seq,json,digest FROM open_research_v2_records ORDER BY CAST(seq AS INTEGER)").unwrap();
        let mut rows = statement.query([]).unwrap();
        let mut records = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let record: ResearchRecord =
                serde_json::from_str(&row.get::<_, String>(1).unwrap()).unwrap();
            seq += 1;
            record.verify_digest().unwrap();
            assert_eq!(record.previous_digest, digest);
            assert_eq!(record.seq, seq.to_string());
            assert_eq!(record.seq, row.get::<_, String>(0).unwrap());
            assert_eq!(record.digest, row.get::<_, String>(2).unwrap());
            assert_eq!(record.world_id, head.world_id);
            assert_eq!(record.branch_id, head.branch_id);
            digest = record.digest.clone();
            records.push(record);
        }
        let replay = replay_projection_from(&base, &records).unwrap();
        let (json, stored): (String, String) = tx
            .query_row(
                "SELECT json,digest FROM open_research_v2_projection WHERE id=0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(replay, serde_json::from_str::<Value>(&json).unwrap());
        assert_eq!(research_projection_digest(&replay).unwrap(), stored);
        assert_eq!(head.projection_digest, stored);
        assert_eq!(head.record_seq, seq.to_string());
        assert_eq!(head.record_digest, digest);
        digest
    }

    /// Read control metadata without claiming a session or recovering sends.
    /// The regular open path still validates the complete research history.
    pub(crate) fn inspect_product_control(
        path: impl AsRef<Path>,
    ) -> Result<ResearchControlSnapshot> {
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let tx = conn
            .transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let read = |key: &str| -> Result<Option<String>> {
            tx.query_row(
                "SELECT value FROM open_research_v2_meta WHERE key=?1",
                [key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("CORRUPT_STATE"))
        };
        let required =
            |key: &str| -> Result<String> { read(key)?.ok_or_else(|| Error::new("CORRUPT_STATE")) };
        let head: ResearchHead = serde_json::from_str(&required("head_json")?)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if required("run_epoch")? != head.run_epoch {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let parse_flag = |value: &str| -> Result<bool> {
            match value {
                "0" => Ok(false),
                "1" => Ok(true),
                _ => Err(Error::new("CORRUPT_STATE")),
            }
        };
        let paused = parse_flag(&required("paused")?)?;
        let closed = parse_flag(&read("closed")?.unwrap_or_else(|| "0".into()))?;
        if closed && !paused {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let session_id = required("session_id")?;
        let reason = read("pause_reason")?.filter(|value| !value.is_empty());
        let tickets = load_unconsumed_provider_tickets(&tx)?;
        validate_reconciliation_tickets(&tx, &head, &tickets)?;
        let pending_reconciliation =
            !tickets.is_empty() || reason.as_deref() == Some(RECONCILIATION_REQUIRED);
        let pack_json = required("pack_json")?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ResearchControlSnapshot {
            pack: serde_json::from_str(&pack_json).map_err(|_| Error::new("CORRUPT_STATE"))?,
            head,
            session_id,
            paused,
            closed,
            reason,
            pending_reconciliation,
        })
    }

    /// For a validated product control intent, ordinary crash recovery still
    /// invalidates uncertain sends, but its stop is explicitly resumable.
    pub(crate) fn open_for_product_stop(
        path: impl AsRef<Path>,
        session_id: &str,
        reason: &str,
    ) -> Result<Self> {
        if !matches!(
            reason,
            "product_pause" | "product_quit" | "product_interrupted_resume"
        ) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Self::open_internal(path, session_id, None, Some(reason))
    }

    /// Open a store for an explicitly named, already captured response. This
    /// is the narrow crash-recovery path: it preserves `response_stored` only
    /// after confirming that exact call has durable raw and interpreted bytes.
    /// It never creates a transport attempt and never applies a world effect.
    pub(crate) fn open_response_recovery(
        path: impl AsRef<Path>,
        session_id: &str,
        call_id: &str,
    ) -> Result<Self> {
        if call_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Self::open_internal(path, session_id, Some(call_id), None)
    }

    fn open_internal(
        path: impl AsRef<Path>,
        session_id: &str,
        response_recovery_call_id: Option<&str>,
        product_stop_reason: Option<&str>,
    ) -> Result<Self> {
        if session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let path = path.as_ref().to_path_buf();
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let head_json: String = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let mut head: ResearchHead =
            serde_json::from_str(&head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let pack_json: String = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='pack_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let world_pack: ResearchWorldPack =
            serde_json::from_str(&pack_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        world_pack.validate_for_ledger()?;
        if head.world_id != world_pack.pack.world_id || head.pack_digest != world_pack.pack.digest {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let paused: String = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='paused'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_session_id: String = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='session_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if product_stop_reason.is_some() && persisted_session_id != session_id {
            return Err(Error::new("STALE_SESSION"));
        }
        let closed: String = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='closed'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .unwrap_or_else(|| "0".into());
        let persisted_epoch: String = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='run_epoch'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_epoch != head.run_epoch {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let pause_reason = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='pause_reason'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .filter(|v: &String| !v.is_empty());
        let pending_provider_tickets = load_unconsumed_provider_tickets(&conn)?;
        validate_reconciliation_tickets(&conn, &head, &pending_provider_tickets)?;
        let (projection_json, projection_digest): (String, String) = conn
            .query_row(
                "SELECT json,digest FROM open_research_v2_projection WHERE id=0",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let projection: Value =
            serde_json::from_str(&projection_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if research_projection_digest(&projection)? != projection_digest
            || head.projection_digest != projection_digest
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let lineage_projection = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='lineage_projection'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .map(|json| serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")))
            .transpose()?
            .unwrap_or_else(|| ResearchHead::genesis_projection(&world_pack));
        let lineage_head_digest = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='lineage_head_digest'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .unwrap_or_else(|| digest_bytes(b"research-genesis-record"));
        let lineage_record_seq = conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='lineage_record_seq'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .unwrap_or_else(|| "0".into())
            .parse::<u64>()
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let mut stmt = conn
            .prepare("SELECT seq,json,digest FROM open_research_v2_records ORDER BY CAST(seq AS INTEGER)")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut records = Vec::new();
        for row in rows {
            let (stored_seq, json, stored_digest) = row.map_err(|_| Error::new("CORRUPT_STATE"))?;
            let record: ResearchRecord =
                serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE"))?;
            record.verify_digest()?;
            let expected_seq = lineage_record_seq
                .checked_add(records.len() as u64)
                .and_then(|value| value.checked_add(1))
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            let expected_previous = records
                .last()
                .map(|item: &ResearchRecord| item.digest.clone())
                .unwrap_or_else(|| lineage_head_digest.clone());
            if stored_seq != record.seq
                || stored_digest != record.digest
                || record.seq != expected_seq.to_string()
                || record.world_id != head.world_id
                || record.branch_id != head.branch_id
                || record.previous_digest != expected_previous
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
            records.push(record);
        }
        drop(stmt);
        let expected_seq = records.last().map_or_else(
            || lineage_record_seq.to_string(),
            |record| record.seq.clone(),
        );
        let expected_digest = records.last().map_or_else(
            || lineage_head_digest.clone(),
            |record| record.digest.clone(),
        );
        if head.record_seq != expected_seq || head.record_digest != expected_digest {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let replayed_projection = replay_projection_from(&lineage_projection, &records)?;
        if replayed_projection != projection
            || research_projection_digest(&replayed_projection)? != head.projection_digest
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if (paused != "0" && paused != "1") || (closed != "0" && closed != "1") {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if closed == "1" && paused != "1" {
            return Err(Error::new("CORRUPT_STATE"));
        }
        drop(conn);
        let mut conn = Connection::open(&path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        ensure_attempt_id_column(&conn)?;
        ensure_trusted_single_send_table(&conn)?;
        ensure_provider_request_bytes_column(&conn)?;
        ensure_raw_body_column(&conn)?;
        ensure_content_digest_column(&conn)?;
        ensure_content_body_column(&conn)?;
        let mut paused_value = paused == "1";
        let mut reason_value = pause_reason;
        if !paused_value {
            if !pending_provider_tickets.is_empty() {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                    "UPDATE open_research_v2_calls SET state='outcome_unknown' WHERE state IN ('issued','send_reserved','response_captured','response_stored')",
                    [],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                for ticket in &pending_provider_tickets {
                    let restored = tx
                        .execute(
                            "UPDATE open_research_v2_calls SET state='response_stored' WHERE call_id=?1 AND state='outcome_unknown'",
                            [ticket.call_id.as_str()],
                        )
                        .map_err(|_| Error::new("STORAGE_ERROR"))?;
                    if restored != 1 {
                        return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
                    }
                }
                tx.execute(
                    "UPDATE open_research_v2_meta SET value='1' WHERE key='paused'",
                    [],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                    "UPDATE open_research_v2_meta SET value=?1 WHERE key='pause_reason'",
                    [RECONCILIATION_REQUIRED],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                paused_value = true;
                reason_value = Some(RECONCILIATION_REQUIRED.into());
            } else if let Some(call_id) = response_recovery_call_id {
                let recoverable = conn
                    .query_row(
                        "SELECT state,COALESCE(length(raw_body),0),COALESCE(length(content_body),0) FROM open_research_v2_calls WHERE call_id=?1",
                        [call_id],
                        |row| {
                            let state: String = row.get(0)?;
                            let raw_body_len: i64 = row.get(1)?;
                            let content_body_len: i64 = row.get(2)?;
                            Ok(state == "response_stored" && raw_body_len > 0 && content_body_len > 0)
                        },
                    )
                    .optional()
                    .map_err(|_| Error::new("STORAGE_ERROR"))?
                    .unwrap_or(false);
                if !recoverable {
                    return Err(Error::new("PROVIDER_CALL_NOT_AVAILABLE"));
                }
            } else {
                let recovery_epoch = head
                    .run_epoch
                    .parse::<u64>()
                    .map_err(|_| Error::new("CORRUPT_STATE"))?
                    .checked_add(1)
                    .ok_or_else(|| Error::new("OVERFLOW"))?
                    .to_string();
                let mut recovery_head = head.clone();
                recovery_head.run_epoch = recovery_epoch.clone();
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                    "UPDATE open_research_v2_meta SET value='1' WHERE key='paused'",
                    [],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                let recovery_reason = product_stop_reason.unwrap_or("RECOVERY");
                tx.execute(
                    "UPDATE open_research_v2_meta SET value=?1 WHERE key='pause_reason'",
                    [recovery_reason],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                    "UPDATE open_research_v2_meta SET value=?1 WHERE key='run_epoch'",
                    [&recovery_epoch],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                    "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
                    [serde_json::to_string(&recovery_head)
                        .map_err(|_| Error::new("SERIALIZE_ERROR"))?],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                "UPDATE open_research_v2_calls SET state='outcome_unknown' WHERE state IN ('issued','send_reserved','response_captured','response_stored')",
                [],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                head = recovery_head;
                paused_value = true;
                reason_value = Some(recovery_reason.into());
            }
        }
        Ok(Self {
            conn,
            path: Some(path),
            world_pack,
            head,
            session_id: persisted_session_id,
            records,
            projection,
            lineage_projection,
            lineage_head_digest,
            paused: paused_value,
            closed: closed == "1",
            pause_reason: reason_value,
        })
    }

    fn initialize(
        mut conn: Connection,
        path: Option<PathBuf>,
        pack: &ResearchWorldPack,
        branch_id: &str,
    ) -> Result<Self> {
        let head = ResearchHead::genesis(pack, branch_id)?;
        let projection = ResearchHead::genesis_projection(pack);
        let projection_json =
            serde_json::to_string(&projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let projection_digest = research_projection_digest(&projection)?;
        // Serialize the namespace check with genesis. A failed second create must
        // neither update the old schema nor claim the existing writer's session.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name GLOB 'open_research_v2_*')",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if exists {
            return Err(Error::new("ALREADY_EXISTS"));
        }
        tx.execute_batch(SCHEMA)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        ensure_attempt_id_column(&tx)?;
        ensure_provider_request_digest_column(&tx)?;
        ensure_provider_request_bytes_column(&tx)?;
        ensure_material_digest_column(&tx)?;
        ensure_content_digest_column(&tx)?;
        ensure_content_body_column(&tx)?;
        tx.execute("INSERT INTO open_research_v2_meta(key,value) VALUES ('schema_version','r1.research/2'),('head_json',?1),('paused','0'),('closed','0'),('pause_reason',''),('run_epoch','1'),('session_id',''),('lineage_head_digest',?2),('lineage_record_seq','0'),('lineage_projection',?3)", params![
            serde_json::to_string(&head).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            head.record_digest.clone(),
            serde_json::to_string(&projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        ]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_research_v2_meta(key,value) VALUES ('pack_json',?1)",
            params![serde_json::to_string(pack).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_research_v2_projection(id,json,digest) VALUES (0,?1,?2)",
            params![projection_json, projection_digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        let lineage_head_digest = head.record_digest.clone();
        Ok(Self {
            conn,
            path,
            world_pack: pack.clone(),
            head,
            session_id: String::new(),
            records: Vec::new(),
            projection,
            lineage_projection: ResearchHead::genesis_projection(pack),
            lineage_head_digest,
            paused: false,
            closed: false,
            pause_reason: None,
        })
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(crate) fn claim_session(&mut self, session_id: &str) -> Result<()> {
        self.claim_session_internal(session_id, true)
    }

    pub(crate) fn claim_session_for_response_recovery(&mut self, session_id: &str) -> Result<()> {
        self.claim_session_internal(session_id, false)
    }

    fn claim_session_internal(
        &mut self,
        session_id: &str,
        advance_writer_generation: bool,
    ) -> Result<()> {
        if session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let persisted_head_json: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_head: ResearchHead =
            serde_json::from_str(&persisted_head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_paused: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='paused'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_pause_reason: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='pause_reason'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let generation = if !advance_writer_generation
            || (persisted_paused == "1" && persisted_pause_reason == RECONCILIATION_REQUIRED)
        {
            persisted_head.writer_generation.clone()
        } else {
            persisted_head
                .writer_generation
                .parse::<u64>()
                .map_err(|_| Error::new("CORRUPT_STATE"))?
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?
                .to_string()
        };
        let mut next_head = persisted_head;
        next_head.writer_generation = generation;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='session_id'",
            [session_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
            [serde_json::to_string(&next_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.head = next_head;
        self.session_id = session_id.into();
        Ok(())
    }
    pub fn head(&self) -> &ResearchHead {
        &self.head
    }
    pub fn world_pack(&self) -> &ResearchWorldPack {
        &self.world_pack
    }
    pub fn records(&self) -> &[ResearchRecord] {
        &self.records
    }
    pub fn projection(&self) -> &Value {
        &self.projection
    }
    pub fn is_paused(&self) -> bool {
        self.paused
    }
    pub fn is_closed(&self) -> bool {
        self.closed
    }
    pub fn pause_reason(&self) -> Option<&str> {
        self.pause_reason.as_deref()
    }

    pub(crate) fn is_reconciliation_required(&self) -> bool {
        self.pause_reason() == Some(RECONCILIATION_REQUIRED)
    }

    pub(crate) fn unconsumed_provider_commit_tickets(&self) -> Result<Vec<ProviderCommitTicket>> {
        load_unconsumed_provider_tickets(&self.conn)
    }

    pub(crate) fn replay_projection(&self) -> Result<Value> {
        let projection = replay_projection_from(&self.lineage_projection, &self.records)?;
        if research_projection_digest(&projection)? != self.head.projection_digest {
            return Err(Error::new("REPLAY_MISMATCH"));
        }
        Ok(projection)
    }

    pub(crate) fn verify_current_authority(&self) -> Result<()> {
        let paused: String = self
            .conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='paused'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if paused != "0" {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let closed: String = self
            .conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='closed'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if closed != "0" {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let persisted_session_id: String = self
            .conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='session_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_session_id != self.session_id {
            return Err(Error::new("STALE_SESSION"));
        }
        let head_json: String = self
            .conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted: ResearchHead =
            serde_json::from_str(&head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted != self.head {
            return Err(Error::new("STALE_HEAD"));
        }
        Ok(())
    }

    pub(crate) fn verify_authority_for_provider_commit(&self) -> Result<()> {
        if !self.is_reconciliation_required() {
            return self.verify_current_authority();
        }
        let closed: String = self
            .conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='closed'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if closed != "0" {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let persisted_session_id: String = self
            .conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='session_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_session_id != self.session_id {
            return Err(Error::new("STALE_SESSION"));
        }
        let head_json: String = self
            .conn
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted: ResearchHead =
            serde_json::from_str(&head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted != self.head {
            return Err(Error::new("STALE_HEAD"));
        }
        Ok(())
    }

    pub(crate) fn append_mock_measurement(
        &mut self,
        actor_id: Option<String>,
        payload: Value,
        sim_time_ms: &str,
    ) -> Result<ResearchRecord> {
        let record = ResearchRecord::new_at(
            &self.head,
            "world_outcome",
            MOCK_MEASUREMENT_ORIGIN,
            actor_id,
            payload,
            sim_time_ms,
        )?;
        let mut projection = self.projection.clone();
        apply_record_projection(&mut projection, &record, self.records.len() + 1);
        self.append_record(record.clone(), &projection)?;
        Ok(record)
    }

    pub(crate) fn append_record(
        &mut self,
        record: ResearchRecord,
        projection: &Value,
    ) -> Result<()> {
        if self.paused {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if record.previous_digest != self.head.record_digest
            || record.branch_id != self.head.branch_id
        {
            return Err(Error::new("STALE_HEAD"));
        }
        record.verify_digest()?;
        let json = serde_json::to_string(&record).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let projection_json =
            serde_json::to_string(projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let projection_digest = research_projection_digest(projection)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        tx.execute(
            "INSERT INTO open_research_v2_records(record_id,seq,json,digest) VALUES (?1,?2,?3,?4)",
            params![record.record_id, record.seq, json, record.digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
            params![
                serde_json::to_string(&next_head(&self.head, &record, &projection_digest)?)
                    .map_err(|_| Error::new("SERIALIZE_ERROR"))?
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_projection SET json=?1,digest=?2 WHERE id=0",
            params![projection_json, projection_digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.head = next_head(&self.head, &record, &projection_digest)?;
        self.projection = projection.clone();
        self.records.push(record);
        Ok(())
    }

    pub(crate) fn commit_record_and_consume(
        &mut self,
        record: ResearchRecord,
        projection: &Value,
        call_id: &str,
        fault_after_record: bool,
    ) -> Result<()> {
        self.commit_record_and_consume_inner(record, projection, call_id, fault_after_record, None)
    }

    pub(crate) fn commit_record_and_consume_with_ticket(
        &mut self,
        record: ResearchRecord,
        projection: &Value,
        call_id: &str,
        ticket: &ProviderCommitTicket,
        fault_after_record: bool,
    ) -> Result<()> {
        let ticket_json = provider_commit_ticket_json(ticket)?;
        self.commit_record_and_consume_inner(
            record,
            projection,
            call_id,
            fault_after_record,
            Some((ticket, ticket_json)),
        )
    }

    fn commit_record_and_consume_inner(
        &mut self,
        record: ResearchRecord,
        projection: &Value,
        call_id: &str,
        fault_after_record: bool,
        ticket: Option<(&ProviderCommitTicket, String)>,
    ) -> Result<()> {
        let reconciliation = ticket.is_some() && self.is_reconciliation_required();
        if self.paused && !reconciliation {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if record.previous_digest != self.head.record_digest
            || record.branch_id != self.head.branch_id
        {
            return Err(Error::new("STALE_HEAD"));
        }
        record.verify_digest()?;
        let json = serde_json::to_string(&record).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let projection_json =
            serde_json::to_string(projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let projection_digest = research_projection_digest(projection)?;
        let next = next_head(&self.head, &record, &projection_digest)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if reconciliation {
            Self::verify_authority_tx_allow_paused(&tx, &self.head, &self.session_id)?;
        } else {
            Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        }
        tx.execute(
            "INSERT INTO open_research_v2_records(record_id,seq,json,digest) VALUES (?1,?2,?3,?4)",
            params![record.record_id, record.seq, json, record.digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if fault_after_record {
            return Err(Error::new("FAULT_INJECTED"));
        }
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
            params![serde_json::to_string(&next).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_projection SET json=?1,digest=?2 WHERE id=0",
            params![projection_json, projection_digest],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let consumed = tx
            .execute(
                "UPDATE open_research_v2_calls SET state='consumed' WHERE call_id=?1 AND state='response_stored'",
                [call_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if consumed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if let Some((ticket, ticket_json)) = ticket {
            let ticket_consumed = tx
                .execute(
                    "UPDATE open_research_v2_commit_tickets SET consumed='1' WHERE ticket_id=?1 AND operation_id=?2 AND json=?3 AND consumed='0'",
                    params![ticket.ticket_id, ticket.operation_id, ticket_json],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if ticket_consumed != 1 {
                return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
            }
        }
        if reconciliation {
            let remaining: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM open_research_v2_commit_tickets WHERE consumed='0'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if remaining == 0 {
                tx.execute(
                    "UPDATE open_research_v2_meta SET value='0' WHERE key='paused'",
                    [],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
                tx.execute(
                    "UPDATE open_research_v2_meta SET value='' WHERE key='pause_reason'",
                    [],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.head = next;
        self.projection = projection.clone();
        self.records.push(record);
        if reconciliation {
            let remaining: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM open_research_v2_commit_tickets WHERE consumed='0'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if remaining == 0 {
                self.paused = false;
                self.pause_reason = None;
            }
        }
        Ok(())
    }

    pub(crate) fn persist_call(
        &mut self,
        call_id: &str,
        job_id: &str,
        role: &str,
        attempt_id: &str,
        principal: &str,
        material_digest: &str,
        request_digest: &str,
        request_bytes: &[u8],
    ) -> Result<()> {
        if self.paused {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let job_json = serde_json::to_string(&serde_json::json!({
            "job_id": job_id,
            "role": role,
            "actor_id": principal,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO open_research_v2_jobs(job_id,role,state,json) VALUES (?1,?2,'calling',?3)",
                params![job_id, role, job_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if inserted == 0 {
            let (stored_role, stored_json): (String, String) = tx
                .query_row(
                    "SELECT role,json FROM open_research_v2_jobs WHERE job_id=?1",
                    [job_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            let stored: Value =
                serde_json::from_str(&stored_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
            if stored_role != role
                || stored.get("actor_id").and_then(Value::as_str) != Some(principal)
            {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
        }
        tx.execute("INSERT INTO open_research_v2_calls(call_id,job_id,role,attempt_id,request_digest,request_bytes,state,provider_request_digest,material_digest) VALUES (?1,?2,?3,?4,?5,?6,'issued',NULL,?7)", params![call_id, job_id, role, attempt_id, request_digest, request_bytes, material_digest]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn reserve_trusted_single_send(
        &mut self,
        payload: &OwnerCapabilityPayload,
        now: u64,
    ) -> Result<TrustedSendReservation> {
        if self.paused || self.closed {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        payload.validate_at(now)?;
        let request_length =
            i64::try_from(payload.request_length_bytes).map_err(|_| Error::new("OVERFLOW"))?;
        let created_at = i64::try_from(now).map_err(|_| Error::new("OVERFLOW"))?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let inserted = tx.execute(
            "INSERT INTO open_research_v2_trusted_single_sends(approval_id,nonce,fixture_raw_sha256,fixture_canonical_sha256,world_id,branch_id,actor_id,job_id,attempt_id,request_sha256,request_length_bytes,provider_id,https_origin,https_path,model_id,status,created_at,provider_trace_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,'RESERVED',?16,NULL)",
            rusqlite::params![
                payload.approval_id,
                payload.nonce,
                payload.fixture_raw_sha256,
                payload.fixture_canonical_sha256,
                payload.world_id,
                payload.branch_id,
                payload.actor_id,
                payload.job_id,
                payload.attempt_id,
                payload.request_sha256,
                request_length,
                payload.provider_id,
                payload.https_origin,
                payload.https_path,
                payload.model_id,
                created_at,
            ],
        );
        match inserted {
            Ok(1) => {}
            Ok(_) => return Err(Error::new("TRUSTED_SEND_ALREADY_USED")),
            Err(rusqlite::Error::SqliteFailure(failure, _))
                if matches!(failure.code, rusqlite::ErrorCode::ConstraintViolation) =>
            {
                return Err(Error::new("TRUSTED_SEND_ALREADY_USED"));
            }
            Err(_) => return Err(Error::new("STORAGE_ERROR")),
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(TrustedSendReservation::new(payload))
    }

    pub(crate) fn mark_trusted_single_send_response(
        &mut self,
        reservation: &TrustedSendReservation,
        provider_trace_id: &str,
    ) -> Result<()> {
        if provider_trace_id.is_empty() {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let changed = tx
            .execute(
                "UPDATE open_research_v2_trusted_single_sends SET status='RESPONSE_RECORDED',provider_trace_id=?2 WHERE approval_id=?1 AND nonce=?3 AND status='RESERVED'",
                rusqlite::params![reservation.approval_id(), provider_trace_id, reservation.nonce()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("TRUSTED_SEND_NOT_AVAILABLE"));
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn mark_trusted_single_send_unknown(
        &mut self,
        reservation: &TrustedSendReservation,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM open_research_v2_trusted_single_sends WHERE approval_id=?1 AND nonce=?2",
                rusqlite::params![reservation.approval_id(), reservation.nonce()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        match status.as_deref() {
            Some("RESERVED") => {
                tx.execute(
                    "UPDATE open_research_v2_trusted_single_sends SET status='UNKNOWN_SEND' WHERE approval_id=?1 AND nonce=?2 AND status='RESERVED'",
                    rusqlite::params![reservation.approval_id(), reservation.nonce()],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
            Some("UNKNOWN_SEND") | Some("RESPONSE_RECORDED") | Some("COMMITTED") => {}
            Some(_) => return Err(Error::new("TRUSTED_SEND_NOT_AVAILABLE")),
            None => return Err(Error::new("INVALID_REFERENCE")),
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn mark_trusted_single_send_committed(
        &mut self,
        reservation: &TrustedSendReservation,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let changed = tx
            .execute(
                "UPDATE open_research_v2_trusted_single_sends SET status='COMMITTED' WHERE approval_id=?1 AND nonce=?2 AND status IN ('RESPONSE_RECORDED','COMMITTED')",
                rusqlite::params![reservation.approval_id(), reservation.nonce()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("TRUSTED_SEND_NOT_AVAILABLE"));
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn recover_trusted_single_sends(&mut self) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_trusted_single_sends SET status='UNKNOWN_SEND' WHERE status='RESERVED'",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn trusted_single_send_entry(
        &self,
        approval_id: &str,
    ) -> Result<Option<TrustedSendLedgerEntry>> {
        self.conn
            .query_row(
                "SELECT approval_id,nonce,fixture_raw_sha256,fixture_canonical_sha256,world_id,branch_id,actor_id,job_id,attempt_id,request_sha256,request_length_bytes,provider_id,https_origin,https_path,model_id,status,created_at,provider_trace_id FROM open_research_v2_trusted_single_sends WHERE approval_id=?1",
                [approval_id],
                |row| {
                    let request_length: i64 = row.get(10)?;
                    let created_at: i64 = row.get(16)?;
                    Ok(TrustedSendLedgerEntry {
                        approval_id: row.get(0)?,
                        nonce: row.get(1)?,
                        fixture_raw_sha256: row.get(2)?,
                        fixture_canonical_sha256: row.get(3)?,
                        world_id: row.get(4)?,
                        branch_id: row.get(5)?,
                        actor_id: row.get(6)?,
                        job_id: row.get(7)?,
                        attempt_id: row.get(8)?,
                        request_sha256: row.get(9)?,
                        request_length_bytes: request_length
                            .try_into()
                            .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        provider_id: row.get(11)?,
                        https_origin: row.get(12)?,
                        https_path: row.get(13)?,
                        model_id: row.get(14)?,
                        status: row.get(15)?,
                        created_at: created_at
                            .try_into()
                            .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        provider_trace_id: row.get(17)?,
                    })
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn reserve_provider_send(
        &mut self,
        call_id: &str,
        provider_request_digest: &str,
    ) -> Result<()> {
        self.reserve_provider_send_inner(call_id, provider_request_digest, None, None)
    }

    pub(crate) fn reserve_provider_send_with_body(
        &mut self,
        call_id: &str,
        provider_request_digest: &str,
        provider_request_bytes: &[u8],
    ) -> Result<()> {
        self.reserve_provider_send_inner(
            call_id,
            provider_request_digest,
            Some(provider_request_bytes),
            None,
        )
    }

    pub(crate) fn reserve_product_provider_send(
        &mut self,
        call_id: &str,
        provider_request_digest: &str,
        provider_request_bytes: &[u8],
        call_limit: u64,
    ) -> Result<()> {
        self.reserve_provider_send_inner(
            call_id,
            provider_request_digest,
            Some(provider_request_bytes),
            Some(call_limit),
        )
    }

    fn reserve_provider_send_inner(
        &mut self,
        call_id: &str,
        provider_request_digest: &str,
        provider_request_bytes: Option<&[u8]>,
        call_limit: Option<u64>,
    ) -> Result<()> {
        if self.paused
            || self.closed
            || call_id.is_empty()
            || !is_sha256_digest(provider_request_digest)
            || provider_request_bytes.is_some_and(|bytes| {
                bytes.is_empty() || digest_bytes(bytes) != provider_request_digest
            })
        {
            return Err(Error::new("PROVIDER_CALL_NOT_AVAILABLE"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        if let Some(limit) = call_limit
            && Self::count_provider_reservations(&tx)? >= limit
        {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let changed = if let Some(bytes) = provider_request_bytes {
            tx.execute(
                "UPDATE open_research_v2_calls SET state='send_reserved',provider_request_digest=?2,provider_request_bytes=?3 WHERE call_id=?1 AND state='issued' AND provider_request_digest IS NULL",
                params![call_id, provider_request_digest, bytes],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        } else {
            tx.execute(
                "UPDATE open_research_v2_calls SET state='send_reserved',provider_request_digest=?2 WHERE call_id=?1 AND state='issued' AND provider_request_digest IS NULL",
                params![call_id, provider_request_digest],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        };
        if changed != 1 {
            return Err(Error::new("PROVIDER_CALL_NOT_AVAILABLE"));
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn capture_transport_response_body(
        &mut self,
        call_id: &str,
        request_digest: &str,
        provider_request_digest: &str,
        response_digest: &str,
        transport_status: u16,
        content_type: &str,
        raw_body: &[u8],
    ) -> Result<()> {
        if self.paused
            || self.closed
            || call_id.is_empty()
            || !is_sha256_digest(request_digest)
            || !is_sha256_digest(provider_request_digest)
            || !is_sha256_digest(response_digest)
            || digest_bytes(raw_body) != response_digest
            || content_type.len() > 512
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let receipt_id = format!("provider-capture:{call_id}:{response_digest}");
        let receipt = json!({
            "schema": "r1.research.provider-response-capture/1",
            "receipt_id": receipt_id,
            "kind": "TRANSPORT_RESPONSE_CAPTURED",
            "capture_stage": "before_provider_parse",
            "call_id": call_id,
            "request_digest": request_digest,
            "provider_request_digest": provider_request_digest,
            "provider_request_id": null,
            "raw_body_digest": response_digest,
            "raw_body_available": true,
            "raw_body_bytes": raw_body.len(),
            "content_available": false,
            "content_digest": null,
            "content_bytes": null,
            "content_type": content_type,
            "transport_status": transport_status,
            "http_response_received": true,
            "classification": "BODY_RECEIVED_BEFORE_PARSE",
            "parse_status": "UNPARSED",
            "retry_permitted": false,
            "world_commit_permitted": false,
        });
        let receipt_json =
            serde_json::to_string(&receipt).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let changed = tx
            .execute(
                "UPDATE open_research_v2_calls SET state='response_captured',response_digest=?2,raw_body=?3,content_digest=NULL,content_body=NULL WHERE call_id=?1 AND state='send_reserved' AND provider_request_digest=?4 AND request_digest=?5",
                params![
                    call_id,
                    response_digest,
                    raw_body,
                    provider_request_digest,
                    request_digest
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.execute(
            "INSERT INTO open_research_v2_audit(audit_id,json) VALUES (?1,?2)",
            params![receipt_id, receipt_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn classify_transport_response(
        &mut self,
        call_id: &str,
        request_digest: &str,
        provider_request_digest: &str,
        response_digest: &str,
        classification: &str,
    ) -> Result<()> {
        if self.paused
            || self.closed
            || call_id.is_empty()
            || !is_sha256_digest(request_digest)
            || !is_sha256_digest(provider_request_digest)
            || !is_sha256_digest(response_digest)
            || classification.is_empty()
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let receipt_id = format!("provider-capture:{call_id}:{response_digest}");
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let receipt_json: String = tx
            .query_row(
                "SELECT json FROM open_research_v2_audit WHERE audit_id=?1",
                [&receipt_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        let mut receipt: Value =
            serde_json::from_str(&receipt_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if receipt["kind"] != "TRANSPORT_RESPONSE_CAPTURED"
            || receipt["call_id"] != call_id
            || receipt["request_digest"] != request_digest
            || receipt["provider_request_digest"] != provider_request_digest
            || receipt["raw_body_digest"] != response_digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        receipt["classification"] = Value::String(classification.into());
        receipt["parse_status"] = Value::String("REJECTED_BEFORE_PROVIDER_RESULT".into());
        receipt["content_available"] = Value::Bool(false);
        receipt["retry_permitted"] = Value::Bool(false);
        let updated = serde_json::to_string(&receipt).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_audit SET json=?2 WHERE audit_id=?1",
            params![receipt_id, updated],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn capture_response(
        &mut self,
        call_id: &str,
        request_digest: &str,
        provider_request_id: &str,
        provider_request_digest: &str,
        response_digest: &str,
        reported_model: &str,
        transport_status: u16,
        finish_reason: &str,
        latency_ms: u64,
        raw_body: &[u8],
        content: &[u8],
    ) -> Result<()> {
        let content_digest = digest_bytes(content);
        if self.paused
            || self.closed
            || call_id.is_empty()
            || !is_sha256_digest(request_digest)
            || provider_request_id.is_empty()
            || !is_sha256_digest(provider_request_digest)
            || !is_sha256_digest(response_digest)
            || digest_bytes(raw_body) != response_digest
            || reported_model.is_empty()
            || transport_status == 0
            || finish_reason.is_empty()
            || raw_body.is_empty()
            || content.is_empty()
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let receipt_id = format!("provider-capture:{call_id}:{response_digest}");
        let receipt = json!({
            "schema": "r1.research.provider-response-capture/1",
            "receipt_id": receipt_id,
            "kind": "TRANSPORT_RESPONSE_CAPTURED",
            "call_id": call_id,
            "request_digest": request_digest,
            "provider_request_digest": provider_request_digest,
            "provider_request_id": provider_request_id,
            "raw_body_digest": response_digest,
            "capture_stage": "before_provider_parse",
            "raw_body_available": true,
            "raw_body_bytes": raw_body.len(),
            "content_available": true,
            "content_digest": content_digest,
            "content_bytes": content.len(),
            "content_type": "application/json",
            "reported_model": reported_model,
            "transport_status": transport_status,
            "finish_reason": finish_reason,
            "latency_ms": latency_ms,
            "classification": "PROVIDER_ENVELOPE_VALID",
            "parse_status": "OUTER_ENVELOPE_VALID",
            "retry_permitted": false,
            "world_commit_permitted": false,
        });
        let receipt_json =
            serde_json::to_string(&receipt).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let state: String = tx
            .query_row(
                "SELECT state FROM open_research_v2_calls WHERE call_id=?1",
                [call_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        if state == "send_reserved" {
            let changed = tx
                .execute(
                    "UPDATE open_research_v2_calls SET state='response_captured',response_digest=?2,raw_body=?3,content_digest=?4,content_body=?5 WHERE call_id=?1 AND state='send_reserved' AND provider_request_digest=?6 AND request_digest=?7",
                    params![
                        call_id,
                        response_digest,
                        raw_body,
                        content_digest,
                        content,
                        provider_request_digest,
                        request_digest
                    ],
                )
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if changed != 1 {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            tx.execute(
                "INSERT INTO open_research_v2_audit(audit_id,json) VALUES (?1,?2)",
                params![receipt_id, receipt_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        } else if state == "response_captured" {
            let (stored_request, stored_provider, stored_response, stored_raw): (
                String,
                Option<String>,
                Option<String>,
                Option<Vec<u8>>,
            ) = tx
                .query_row(
                    "SELECT request_digest,provider_request_digest,response_digest,raw_body FROM open_research_v2_calls WHERE call_id=?1",
                    [call_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .map_err(|_| Error::new("INVALID_REFERENCE"))?;
            if stored_request != request_digest
                || stored_provider.as_deref() != Some(provider_request_digest)
                || stored_response.as_deref() != Some(response_digest)
                || stored_raw.as_deref() != Some(raw_body)
            {
                return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
            }
            let existing_json: String = tx
                .query_row(
                    "SELECT json FROM open_research_v2_audit WHERE audit_id=?1",
                    [&receipt_id],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("INVALID_REFERENCE"))?;
            let existing: Value =
                serde_json::from_str(&existing_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
            if existing["kind"] != "TRANSPORT_RESPONSE_CAPTURED"
                || existing["call_id"] != call_id
                || existing["request_digest"] != request_digest
                || existing["provider_request_digest"] != provider_request_digest
                || existing["raw_body_digest"] != response_digest
                || existing["transport_status"] != transport_status
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            let mut completed_receipt = receipt.clone();
            if existing["http_response_received"] == true {
                completed_receipt["http_response_received"] = Value::Bool(true);
            }
            completed_receipt["content_type"] = existing["content_type"].clone();
            completed_receipt["transport_status"] = existing["transport_status"].clone();
            let completed_json = serde_json::to_string(&completed_receipt)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            tx.execute(
                "UPDATE open_research_v2_calls SET content_digest=?2,content_body=?3 WHERE call_id=?1 AND state='response_captured'",
                params![call_id, content_digest, content],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            tx.execute(
                "UPDATE open_research_v2_audit SET json=?2 WHERE audit_id=?1",
                params![receipt_id, completed_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        } else {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn store_response(
        &mut self,
        call_id: &str,
        response_digest: &str,
        content_digest: &str,
        content: &[u8],
        raw_body: Option<&[u8]>,
    ) -> Result<()> {
        if self.paused
            || self.closed
            || content.is_empty()
            || !is_sha256_digest(response_digest)
            || !is_sha256_digest(content_digest)
            || raw_body.is_some_and(|body| digest_bytes(body) != response_digest)
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let changed = tx
            .execute("UPDATE open_research_v2_calls SET state='response_stored',response_digest=?2,raw_body=COALESCE(?3,raw_body),content_digest=?4,content_body=?5 WHERE call_id=?1 AND state IN ('send_reserved','response_captured') AND provider_request_digest IS NOT NULL", params![call_id, response_digest, raw_body, content_digest, content])
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn store_derived_response(
        &mut self,
        call_id: &str,
        response_digest: &str,
        content_digest: &str,
        content: &[u8],
        raw_body: Option<&[u8]>,
        audit_id: &str,
        derived_receipt: &Value,
    ) -> Result<()> {
        if self.paused
            || self.closed
            || content.is_empty()
            || !is_sha256_digest(response_digest)
            || !is_sha256_digest(content_digest)
            || raw_body.is_some_and(|body| digest_bytes(body) != response_digest)
            || audit_id.is_empty()
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let derived_json =
            serde_json::to_string(derived_receipt).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let changed = tx
            .execute(
                "UPDATE open_research_v2_calls SET state='response_stored',response_digest=?2,raw_body=COALESCE(?3,raw_body),content_digest=?4,content_body=?5 WHERE call_id=?1 AND state IN ('send_reserved','response_captured') AND provider_request_digest IS NOT NULL",
                params![call_id, response_digest, raw_body, content_digest, content],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.execute(
            "INSERT INTO open_research_v2_audit(audit_id,json) VALUES (?1,?2)",
            params![audit_id, derived_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn store_protocol_invalid_response(
        &mut self,
        call_id: &str,
        request_digest: &str,
        provider_request_id: &str,
        provider_request_digest: &str,
        response_digest: &str,
        reported_model: &str,
        transport_status: u16,
        finish_reason: &str,
        latency_ms: u64,
        protocol_error: &str,
        raw_body: Option<&[u8]>,
        content: &[u8],
    ) -> Result<()> {
        let content_digest = digest_bytes(content);
        if self.paused
            || self.closed
            || call_id.is_empty()
            || !is_sha256_digest(request_digest)
            || provider_request_id.is_empty()
            || !is_sha256_digest(provider_request_digest)
            || !is_sha256_digest(response_digest)
            || raw_body.is_some_and(|body| digest_bytes(body) != response_digest)
            || reported_model.is_empty()
            || finish_reason.is_empty()
            || protocol_error.is_empty()
            || content.is_empty()
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let receipt_id = format!("provider-receipt:{call_id}:{response_digest}");
        let receipt = json!({
            "schema": "r1.research.provider-response-receipt/1",
            "receipt_id": receipt_id,
            "kind": "TRANSPORT_RECEIVED_PROTOCOL_INVALID",
            "call_id": call_id,
            "request_digest": request_digest,
            "provider_request_digest": provider_request_digest,
            "provider_request_id": provider_request_id,
            "response_digest": response_digest,
            "raw_body_digest": response_digest,
            "raw_body_available": raw_body.is_some(),
            "raw_body_bytes": raw_body.map(|body| body.len()),
            "content_digest": content_digest,
            "content_bytes": content.len(),
            "reported_model": reported_model,
            "transport_status": transport_status,
            "finish_reason": finish_reason,
            "latency_ms": latency_ms,
            "protocol_error": protocol_error,
            "retry_permitted": false,
            "world_commit_permitted": false,
        });
        let receipt_json =
            serde_json::to_string(&receipt).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let changed = tx
            .execute(
                "UPDATE open_research_v2_calls SET state='response_received_protocol_invalid',response_digest=?2,raw_body=COALESCE(?3,raw_body),content_digest=?4,content_body=?5 WHERE call_id=?1 AND state IN ('send_reserved','response_captured') AND provider_request_digest=?6 AND request_digest=?7",
                params![
                    call_id,
                    response_digest,
                    raw_body,
                    content_digest,
                    content,
                    provider_request_digest,
                    request_digest
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.execute(
            "INSERT INTO open_research_v2_audit(audit_id,json) VALUES (?1,?2)",
            params![receipt_id, receipt_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn call_binding(&self, call_id: &str) -> Result<Option<StoredCall>> {
        self.conn
            .query_row(
                "SELECT job_id,role,attempt_id,request_digest,request_bytes,state,provider_request_digest,provider_request_bytes,material_digest,response_digest,raw_body,content_digest,content_body FROM open_research_v2_calls WHERE call_id=?1",
                [call_id],
                |row| {
                    Ok(StoredCall {
                        job_id: row.get(0)?,
                        role: row.get(1)?,
                        attempt_id: row.get(2)?,
                        request_digest: row.get(3)?,
                        request_bytes: row.get(4)?,
                        state: row.get(5)?,
                        provider_request_digest: row.get(6)?,
                        provider_request_bytes: row.get(7)?,
                        material_digest: row.get(8)?,
                        response_digest: row.get(9)?,
                        raw_body: row.get(10)?,
                        content_digest: row.get(11)?,
                        content_body: row.get(12)?,
                    })
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn audit_json(&self, audit_id: &str) -> Result<Option<Value>> {
        let json_text = self
            .conn
            .query_row(
                "SELECT json FROM open_research_v2_audit WHERE audit_id=?1",
                [audit_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        json_text
            .map(|text| serde_json::from_str(&text).map_err(|_| Error::new("CORRUPT_STATE")))
            .transpose()
    }

    pub(crate) fn issue_provider_commit_ticket(
        &mut self,
        ticket: &ProviderCommitTicket,
    ) -> Result<()> {
        let ticket_json = provider_commit_ticket_json(ticket)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO open_research_v2_commit_tickets(ticket_id,operation_id,json,consumed) VALUES (?1,?2,?3,'0')",
                params![ticket.ticket_id, ticket.operation_id, ticket_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if inserted == 0 {
            let stored: (String, String, String) = tx
                .query_row(
                    "SELECT operation_id,json,consumed FROM open_research_v2_commit_tickets WHERE ticket_id=?1",
                    [ticket.ticket_id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(|_| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?;
            if stored.0 != ticket.operation_id
                || stored.1 != provider_commit_ticket_json(ticket)?
                || stored.2 != "0"
            {
                return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
            }
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn provider_commit_ticket_state(
        &self,
        ticket: &ProviderCommitTicket,
    ) -> Result<Option<String>> {
        let ticket_json = provider_commit_ticket_json(ticket)?;
        self.conn
            .query_row(
                "SELECT operation_id,json,consumed FROM open_research_v2_commit_tickets WHERE ticket_id=?1",
                [ticket.ticket_id.as_str()],
                |row| {
                    let operation_id: String = row.get(0)?;
                    let stored_json: String = row.get(1)?;
                    let consumed: String = row.get(2)?;
                    Ok((operation_id, stored_json, consumed))
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .map(|(operation_id, stored_json, consumed)| {
                if operation_id != ticket.operation_id || stored_json != ticket_json {
                    Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"))
                } else {
                    Ok(consumed)
                }
            })
            .transpose()
    }

    pub(crate) fn consume_call(&mut self, call_id: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Self::verify_authority_tx(&tx, &self.head, &self.session_id)?;
        let changed = tx
            .execute(
                "UPDATE open_research_v2_calls SET state='consumed' WHERE call_id=?1 AND state='response_stored'",
                [call_id],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed != 1 {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub(crate) fn call_state(&self, call_id: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT state FROM open_research_v2_calls WHERE call_id=?1",
                [call_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn call_count(&self) -> Result<u64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM open_research_v2_calls", [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|count| count.max(0) as u64)
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    /// Controlled command streams may not start over on a branch with a
    /// reserved send whose final disposition is still unknown. The durable
    /// research ledger includes both ActorIntent and MindInterpreter calls.
    pub(crate) fn has_unsettled_provider_send(&self) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM open_research_v2_calls
             WHERE provider_request_digest IS NOT NULL
             AND state NOT IN ('consumed','response_received_protocol_invalid'))",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn reserved_provider_call_count(&self) -> Result<u64> {
        Self::count_provider_reservations(&self.conn)
    }

    fn count_provider_reservations(conn: &Connection) -> Result<u64> {
        conn.query_row(
            "SELECT COUNT(*) FROM open_research_v2_calls WHERE provider_request_digest IS NOT NULL",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count as u64)
        .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn http_response_count(&self) -> Result<u64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM open_research_v2_audit
                 WHERE audit_id GLOB 'provider-capture:*'
                   AND json_extract(json, '$.http_response_received') = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count as u64)
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn consumed_call_count(&self) -> Result<u64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM open_research_v2_calls WHERE state='consumed'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count.max(0) as u64)
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn pause(
        &mut self,
        reason: &str,
    ) -> Result<crate::research_domain::ResearchPauseAck> {
        if reason.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let persisted_paused: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='paused'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_head_json: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_head: ResearchHead =
            serde_json::from_str(&persisted_head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_session_id: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='session_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_session_id != self.session_id {
            return Err(Error::new("STALE_SESSION"));
        }
        if persisted_head != self.head {
            return Err(Error::new("STALE_HEAD"));
        }
        if self.closed {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if persisted_paused == "1" {
            if !self.paused {
                return Err(Error::new("STALE_HEAD"));
            }
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(crate::research_domain::ResearchPauseAck {
                state: "paused".into(),
                reason: self.pause_reason.clone().unwrap_or_else(|| reason.into()),
                run_epoch: persisted_head.run_epoch,
            });
        }
        if persisted_paused != "0" {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if self.paused {
            return Err(Error::new("STALE_HEAD"));
        }
        let epoch = persisted_head
            .run_epoch
            .parse::<u64>()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
            .to_string();
        let mut next_head = persisted_head.clone();
        next_head.run_epoch = epoch.clone();
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='paused'",
            ["1"],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='pause_reason'",
            [reason],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='run_epoch'",
            [&epoch],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
            [serde_json::to_string(&next_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_calls SET state='outcome_unknown' WHERE state IN ('issued','send_reserved','response_captured','response_stored')",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.paused = true;
        self.pause_reason = Some(reason.into());
        self.head = next_head;
        Ok(crate::research_domain::ResearchPauseAck {
            state: "paused".into(),
            reason: reason.into(),
            run_epoch: epoch,
        })
    }

    pub(crate) fn close(&mut self) -> Result<crate::research_domain::ResearchPauseAck> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let persisted_paused: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='paused'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_closed: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='closed'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_head_json: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_head: ResearchHead =
            serde_json::from_str(&persisted_head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_session_id: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='session_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_session_id != self.session_id {
            return Err(Error::new("STALE_SESSION"));
        }
        if persisted_head != self.head {
            return Err(Error::new("STALE_HEAD"));
        }
        if persisted_paused != if self.paused { "1" } else { "0" }
            || persisted_closed != if self.closed { "1" } else { "0" }
        {
            return Err(Error::new("STALE_HEAD"));
        }
        if persisted_closed == "1" {
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(crate::research_domain::ResearchPauseAck {
                state: "closed".into(),
                reason: self.pause_reason.clone().unwrap_or_else(|| "close".into()),
                run_epoch: self.head.run_epoch.clone(),
            });
        }
        let next_head = if persisted_paused == "0" {
            let next_epoch = persisted_head
                .run_epoch
                .parse::<u64>()
                .map_err(|_| Error::new("CORRUPT_STATE"))?
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?
                .to_string();
            let mut next = persisted_head.clone();
            next.run_epoch = next_epoch;
            next
        } else {
            persisted_head.clone()
        };
        tx.execute(
            "UPDATE open_research_v2_meta SET value='1' WHERE key='paused'",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value='close' WHERE key='pause_reason'",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='run_epoch'",
            [next_head.run_epoch.as_str()],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
            [serde_json::to_string(&next_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value='1' WHERE key='closed'",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.closed = true;
        self.paused = true;
        self.pause_reason = Some("close".into());
        self.head = next_head.clone();
        Ok(crate::research_domain::ResearchPauseAck {
            state: "closed".into(),
            reason: "close".into(),
            run_epoch: next_head.run_epoch,
        })
    }

    pub(crate) fn resume(
        &mut self,
        session_id: &str,
    ) -> Result<crate::research_domain::ResearchPauseAck> {
        if session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if !self.paused {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if self.is_reconciliation_required() {
            return Err(Error::new(RECONCILIATION_REQUIRED));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let persisted_paused: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='paused'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_closed: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='closed'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_session_id: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='session_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_session_id != self.session_id {
            return Err(Error::new("STALE_SESSION"));
        }
        let persisted_head_json: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted_head: ResearchHead =
            serde_json::from_str(&persisted_head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_head != self.head {
            return Err(Error::new("STALE_HEAD"));
        }
        if persisted_paused != "1" || persisted_closed != if self.closed { "1" } else { "0" } {
            return Err(Error::new("STALE_HEAD"));
        }
        let next_epoch = persisted_head
            .run_epoch
            .parse::<u64>()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
            .to_string();
        let mut next_head = persisted_head.clone();
        next_head.run_epoch = next_epoch.clone();
        Self::verify_authority_tx_allow_paused(&tx, &self.head, &self.session_id)?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='paused'",
            ["0"],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='closed'",
            ["0"],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='pause_reason'",
            [""],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='run_epoch'",
            [&next_epoch],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='session_id'",
            [session_id],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
            [serde_json::to_string(&next_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.paused = false;
        self.closed = false;
        self.pause_reason = None;
        self.head = next_head;
        self.session_id = session_id.into();
        Ok(crate::research_domain::ResearchPauseAck {
            state: "running".into(),
            reason: "resume".into(),
            run_epoch: next_epoch,
        })
    }

    pub(crate) fn checkpoint(&mut self) -> Result<CheckpointRef> {
        let checkpoint_id = format!("checkpoint-{}", self.head.record_seq);
        let head_json =
            serde_json::to_string(&self.head).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let digest = digest_bytes(head_json.as_bytes());
        self.conn.execute("INSERT OR REPLACE INTO open_research_v2_checkpoints(checkpoint_id,head_json,digest) VALUES (?1,?2,?3)", params![checkpoint_id, head_json, digest]).map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(CheckpointRef {
            checkpoint_id,
            head: self.head.clone(),
            projection: self.projection.clone(),
            digest,
        })
    }

    pub(crate) fn fork_from_checkpoint(
        &self,
        checkpoint: &CheckpointRef,
        target: impl AsRef<Path>,
        new_branch_id: &str,
        purpose: &str,
    ) -> Result<(ResearchHead, String)> {
        if new_branch_id.is_empty()
            || new_branch_id == self.head.branch_id
            || purpose.is_empty()
            || !same_persisted_world_prefix(&checkpoint.head, &self.head)
            || research_projection_digest(&checkpoint.projection)?
                != checkpoint.head.projection_digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let target = target.as_ref();
        if target.exists() {
            return Err(Error::new("STORAGE_ERROR"));
        }
        let mut child = Self::create(target, &self.world_pack, new_branch_id)?;
        let origin = serde_json::json!({
            "version": "r1.research/branch-origin/1",
            "branch_id": new_branch_id,
            "source_branch_id": checkpoint.head.branch_id,
            "source_checkpoint_id": checkpoint.checkpoint_id,
            "source_checkpoint_digest": checkpoint.digest,
            "source_record_digest": checkpoint.head.record_digest,
            "source_record_seq": checkpoint.head.record_seq,
            "source_world_seq": checkpoint.head.world_seq,
            "source_projection_digest": checkpoint.head.projection_digest,
            "purpose": purpose,
        });
        let origin_digest = digest_bytes(&canonical_json(&origin)?);
        let mut head = checkpoint.head.clone();
        head.branch_id = new_branch_id.into();
        head.record_seq = "0".into();
        head.record_digest = origin_digest.clone();
        head.projection_digest = research_projection_digest(&checkpoint.projection)?;
        head.run_epoch = "1".into();
        head.writer_generation = "1".into();
        let projection_json = serde_json::to_string(&checkpoint.projection)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let head_json = serde_json::to_string(&head).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let origin_json =
            serde_json::to_string(&origin).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let tx = child
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_meta SET value=?1 WHERE key='head_json'",
            [&head_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "INSERT OR REPLACE INTO open_research_v2_meta(key,value) VALUES ('lineage_head_digest',?1),('lineage_record_seq','0'),('lineage_projection',?2),('session_id','')",
            params![origin_digest.clone(), projection_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "UPDATE open_research_v2_projection SET json=?1,digest=?2 WHERE id=0",
            params![
                serde_json::to_string(&checkpoint.projection)
                    .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
                head.projection_digest.clone(),
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_research_v2_branch_origins(branch_id,json) VALUES (?1,?2)",
            params![new_branch_id, origin_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok((head, origin_digest))
    }

    pub(crate) fn reopen(&mut self, new_session: &str) -> Result<()> {
        if new_session.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if !self.paused {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        self.conn
            .execute(
                "UPDATE open_research_v2_meta SET value=?1 WHERE key='session_id'",
                [new_session],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    fn verify_authority_tx(
        tx: &rusqlite::Transaction<'_>,
        expected_head: &ResearchHead,
        expected_session_id: &str,
    ) -> Result<()> {
        let paused: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='paused'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if paused != "0" {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let closed: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='closed'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if closed != "0" {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        Self::verify_session_head_tx(tx, expected_head, expected_session_id)?;
        Ok(())
    }

    fn verify_authority_tx_allow_paused(
        tx: &rusqlite::Transaction<'_>,
        expected_head: &ResearchHead,
        expected_session_id: &str,
    ) -> Result<()> {
        Self::verify_session_head_tx(tx, expected_head, expected_session_id)
    }

    fn verify_session_head_tx(
        tx: &rusqlite::Transaction<'_>,
        expected_head: &ResearchHead,
        expected_session_id: &str,
    ) -> Result<()> {
        let persisted_session_id: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='session_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted_session_id != expected_session_id {
            return Err(Error::new("STALE_SESSION"));
        }
        let head_json: String = tx
            .query_row(
                "SELECT value FROM open_research_v2_meta WHERE key='head_json'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let persisted: ResearchHead =
            serde_json::from_str(&head_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if persisted != *expected_head {
            return Err(Error::new("STALE_HEAD"));
        }
        Ok(())
    }
}

fn replay_projection_from(lineage_projection: &Value, records: &[ResearchRecord]) -> Result<Value> {
    let mut projection = lineage_projection.clone();
    for (index, record) in records.iter().enumerate() {
        apply_record_projection(&mut projection, record, index + 1);
    }
    Ok(projection)
}

fn apply_record_projection(projection: &mut Value, record: &ResearchRecord, record_count: usize) {
    let payload = record.accepted_payload.clone();
    projection["last_record"] = payload.clone();
    projection["record_count"] = Value::from(record_count as u64);
    projection["sim_time_ms"] = Value::String(record.sim_time_ms.clone());
    let is_measurement = record.kind == "world_outcome" && record.origin == MOCK_MEASUREMENT_ORIGIN;
    // Measurement payloads are observations, not scheduler snapshots.
    if !is_measurement {
        if let Some(tasks) = payload.get("tasks") {
            projection["tasks"] = tasks.clone();
        }
        if let Some(scheduler) = payload.get("scheduler") {
            projection["scheduler"] = scheduler.clone();
        }
    }
    match record.kind.as_str() {
        "time_advance" => projection["last_time_advance"] = payload,
        "provider_semantic_observation" => {
            let mut observations = projection
                .get("provider_semantic_observations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            observations.push(payload);
            projection["provider_semantic_observations"] = Value::Array(observations);
        }
        "world_outcome" | "action_proposal" => {
            if let Some(world_facts) = record.accepted_payload.get("world_facts_after") {
                projection["world_facts"] = world_facts.clone();
            }
            if is_measurement {
                let mut measurements = projection
                    .get("measurement_records")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                measurements.push(record.accepted_payload.clone());
                projection["measurement_records"] = Value::Array(measurements);
            }
            let mut actions = projection
                .get("accepted_actions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            actions.push(payload);
            projection["accepted_actions"] = Value::Array(actions);
        }
        _ => {}
    }
}

fn same_persisted_world_prefix(left: &ResearchHead, right: &ResearchHead) -> bool {
    left.world_id == right.world_id
        && left.branch_id == right.branch_id
        && left.record_seq == right.record_seq
        && left.record_digest == right.record_digest
        && left.world_seq == right.world_seq
        && left.world_digest == right.world_digest
        && left.pack_digest == right.pack_digest
        && left.projection_digest == right.projection_digest
}

fn next_head(
    head: &ResearchHead,
    record: &ResearchRecord,
    projection_digest: &str,
) -> Result<ResearchHead> {
    let mut next = head.clone();
    next.record_seq = record.seq.clone();
    next.record_digest = record.digest.clone();
    next.projection_digest = projection_digest.into();
    if matches!(record.kind.as_str(), "world_outcome" | "utterance") {
        next.world_seq = record.seq.clone();
    }
    Ok(next)
}

fn ensure_attempt_id_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_research_v2_calls)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut present = false;
    for row in rows {
        if row.map_err(|_| Error::new("STORAGE_ERROR"))? == "attempt_id" {
            present = true;
            break;
        }
    }
    drop(statement);
    if !present {
        conn.execute(
            "ALTER TABLE open_research_v2_calls ADD COLUMN attempt_id TEXT NOT NULL DEFAULT ''",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_provider_request_digest_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_research_v2_calls)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut present = false;
    for row in rows {
        if row.map_err(|_| Error::new("STORAGE_ERROR"))? == "provider_request_digest" {
            present = true;
            break;
        }
    }
    drop(statement);
    if !present {
        conn.execute(
            "ALTER TABLE open_research_v2_calls ADD COLUMN provider_request_digest TEXT",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_provider_request_bytes_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_research_v2_calls)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut present = false;
    for row in rows {
        if row.map_err(|_| Error::new("STORAGE_ERROR"))? == "provider_request_bytes" {
            present = true;
            break;
        }
    }
    drop(statement);
    if !present {
        conn.execute(
            "ALTER TABLE open_research_v2_calls ADD COLUMN provider_request_bytes BLOB",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_material_digest_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_research_v2_calls)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut present = false;
    for row in rows {
        if row.map_err(|_| Error::new("STORAGE_ERROR"))? == "material_digest" {
            present = true;
            break;
        }
    }
    drop(statement);
    if !present {
        conn.execute(
            "ALTER TABLE open_research_v2_calls ADD COLUMN material_digest TEXT",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_content_digest_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_research_v2_calls)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut present = false;
    for row in rows {
        if row.map_err(|_| Error::new("STORAGE_ERROR"))? == "content_digest" {
            present = true;
            break;
        }
    }
    drop(statement);
    if !present {
        conn.execute(
            "ALTER TABLE open_research_v2_calls ADD COLUMN content_digest TEXT",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_content_body_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_research_v2_calls)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut present = false;
    for row in rows {
        if row.map_err(|_| Error::new("STORAGE_ERROR"))? == "content_body" {
            present = true;
            break;
        }
    }
    drop(statement);
    if !present {
        conn.execute(
            "ALTER TABLE open_research_v2_calls ADD COLUMN content_body BLOB",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_raw_body_column(conn: &Connection) -> Result<()> {
    let mut statement = conn
        .prepare("PRAGMA table_info(open_research_v2_calls)")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut present = false;
    for row in rows {
        if row.map_err(|_| Error::new("STORAGE_ERROR"))? == "raw_body" {
            present = true;
            break;
        }
    }
    drop(statement);
    if !present {
        conn.execute(
            "ALTER TABLE open_research_v2_calls ADD COLUMN raw_body BLOB",
            [],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn ensure_trusted_single_send_table(conn: &Connection) -> Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS open_research_v2_trusted_single_sends(approval_id TEXT PRIMARY KEY,nonce TEXT NOT NULL UNIQUE,fixture_raw_sha256 TEXT NOT NULL,fixture_canonical_sha256 TEXT NOT NULL,world_id TEXT NOT NULL,branch_id TEXT NOT NULL,actor_id TEXT NOT NULL,job_id TEXT NOT NULL,attempt_id TEXT NOT NULL,request_sha256 TEXT NOT NULL,request_length_bytes INTEGER NOT NULL,provider_id TEXT NOT NULL,https_origin TEXT NOT NULL,https_path TEXT NOT NULL,model_id TEXT NOT NULL,status TEXT NOT NULL,created_at INTEGER NOT NULL,provider_trace_id TEXT)",
        [],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn provider_commit_ticket_json(ticket: &ProviderCommitTicket) -> Result<String> {
    let bytes =
        canonical_json(&serde_json::to_value(ticket).map_err(|_| Error::new("SERIALIZE_ERROR"))?)?;
    String::from_utf8(bytes).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn load_unconsumed_provider_tickets(conn: &Connection) -> Result<Vec<ProviderCommitTicket>> {
    let mut statement = conn
        .prepare(
            "SELECT json FROM open_research_v2_commit_tickets WHERE consumed='0' ORDER BY ticket_id",
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut tickets = Vec::new();
    for row in rows {
        let json = row.map_err(|_| Error::new("CORRUPT_STATE"))?;
        tickets.push(serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE"))?);
    }
    Ok(tickets)
}

fn validate_reconciliation_tickets(
    conn: &Connection,
    head: &ResearchHead,
    tickets: &[ProviderCommitTicket],
) -> Result<()> {
    let mut call_ids = BTreeSet::new();
    for ticket in tickets {
        if !call_ids.insert(ticket.call_id.clone())
            || ticket.world_id != head.world_id
            || ticket.branch_id != head.branch_id
            || ticket.pack_digest != head.pack_digest
            || ticket.run_epoch != head.run_epoch
            || ticket.writer_generation != head.writer_generation
        {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        let state: Option<String> = conn
            .query_row(
                "SELECT state FROM open_research_v2_calls WHERE call_id=?1",
                [ticket.call_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if state.as_deref() != Some("response_stored") {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
    }
    Ok(())
}

fn is_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}
