//! SQLite persistence: schema, pragmas, migration and validated load/save.

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::domain::{ControlState, EventRecord, WorldState};
use crate::{Error, Result};

pub(crate) const JOURNAL_MODE: &str = "DELETE";
pub(crate) const SYNCHRONOUS: &str = "FULL";
pub(crate) const FOREIGN_KEYS: &str = "ON";
pub(crate) const BUSY_TIMEOUT_MS: u64 = 5000;

pub(crate) const AUTHORITY_CONTRACT_VERSION_KEY: &str = "authority_contract_version";
pub(crate) const AUTHORITY_KEY_DIGEST_KEY: &str = "authority_key_digest";
pub(crate) const MANAGED_AUTHORITY_CONTRACT_VERSION: &str = "wp5b3b/managed";

/// Returns whether a world carries any managed-authority marker.
///
/// Presence is intentionally the only signal: empty and malformed values are
/// still managed-or-corrupt and therefore fail closed for legacy writers.
pub(crate) fn authority_marker_present(conn: &Connection) -> Result<bool> {
    Ok(read_meta(conn, AUTHORITY_CONTRACT_VERSION_KEY)?.is_some()
        || read_meta(conn, AUTHORITY_KEY_DIGEST_KEY)?.is_some())
}

/// Rejects legacy writes once the authority seam has been claimed or is
/// partially/corruptly populated.
pub(crate) fn require_legacy_writable(conn: &Connection) -> Result<()> {
    if authority_marker_present(conn)? {
        return Err(Error::new("AUTHORITY_REQUIRED"));
    }
    Ok(())
}

/// Starts the legacy writer transaction and checks the marker inside the same
/// transaction before any caller can persist state.
pub(crate) fn begin_legacy_write(conn: &mut Connection) -> Result<Transaction<'_>> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if let Err(error) = require_legacy_writable(&tx) {
        let _ = tx.rollback();
        return Err(error);
    }
    Ok(tx)
}

pub(crate) fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    conn.pragma_update(None, "journal_mode", JOURNAL_MODE)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    conn.pragma_update(None, "synchronous", SYNCHRONOUS)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    conn.pragma_update(None, "foreign_keys", FOREIGN_KEYS)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn configure_read_only(conn: &Connection) -> Result<()> {
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(|_| Error::new("STORAGE_ERROR"))
}

/// Checks the source database file family without opening SQLite.
///
/// SQLite can create `-wal`/`-shm` files while opening a WAL database in
/// read-only mode when the containing directory is writable. Existing sidecar
/// files are likewise unsafe for this legacy ingress boundary because opening
/// the database could observe or advance a file family that was not captured
/// by the caller. Use `symlink_metadata` so this check never follows a
/// source/sidecar symlink, and fail closed on any uncertain family member.
pub(crate) fn preflight_sqlite_file_family(path: &Path) -> Result<()> {
    let main_metadata = fs::symlink_metadata(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    if main_metadata.file_type().is_symlink() || !main_metadata.file_type().is_file() {
        return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
    }

    let file_name = path
        .file_name()
        .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sibling_name = file_name.to_os_string();
        sibling_name.push(suffix);
        let sibling = path.with_file_name(sibling_name);
        match fs::symlink_metadata(sibling) {
            Ok(metadata) => {
                let file_type = metadata.file_type();
                if file_type.is_symlink() || !file_type.is_file() {
                    return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
                }
                return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
        }
    }

    let mut file = File::open(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut header = [0_u8; 100];
    file.read_exact(&mut header)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err(Error::new("STORAGE_ERROR"));
    }
    if header[18] == 2 && header[19] == 2 {
        return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
    }
    Ok(())
}

pub(crate) const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS genesis (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS control (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS projection (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    json TEXT NOT NULL,
    semantic_hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    seq TEXT PRIMARY KEY,
    event_id TEXT NOT NULL UNIQUE,
    sim_time_ms TEXT NOT NULL,
    prev_hash TEXT NOT NULL,
    post_hash TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS receipts (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS mind_jobs (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS idempotency (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS outbox (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
";

const CANCELLED_TASK_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS cancelled_tasks (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
";

const ACTION_WORKFLOW_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS action_workflows (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
";

const FRONTIER_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS frontier_groups (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS action_candidates (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS actor_fairness (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
";

const WORLD_ADMIN_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS config_revisions (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS config_commands (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS admin_drafts (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS admin_audits (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS checkpoints (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS branch_registry (
    branch_id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS branch_operations (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS branch_provenance (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    json TEXT NOT NULL
);
";

pub(crate) const EXTERNAL_REGISTRY_VERSION: &str = "wp3c.registry/0.1";

const EXTERNAL_REGISTRY_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS registry_meta (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    version TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS registry_branches (
    branch_id TEXT PRIMARY KEY,
    world_id TEXT NOT NULL,
    branch_path TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS registry_operations (
    operation_id TEXT PRIMARY KEY,
    operation_digest TEXT NOT NULL,
    new_branch_id TEXT NOT NULL,
    final_path TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS registry_operations_branch_key
    ON registry_operations(new_branch_id);
";

pub(crate) fn create_schema(conn: &Connection, schema_version: &str) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if crate::supports_cancellation(schema_version) {
        conn.execute_batch(CANCELLED_TASK_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    if crate::supports_workflows(schema_version) {
        conn.execute_batch(ACTION_WORKFLOW_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    if crate::supports_frontier(schema_version) {
        conn.execute_batch(FRONTIER_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    if schema_version == crate::WP3C_PROTOCOL_VERSION {
        conn.execute_batch(WORLD_ADMIN_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

pub(crate) fn write_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn read_meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .map_err(|_| Error::new("STORAGE_ERROR"))
}

pub(crate) fn database_path(conn: &Connection) -> Result<PathBuf> {
    conn.query_row("PRAGMA database_list", [], |row| row.get::<_, String>(2))
        .map(PathBuf::from)
        .map_err(|_| Error::new("STORAGE_ERROR"))
}

fn normalized_path(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

pub(crate) fn external_registry_path(source_path: &Path) -> Result<PathBuf> {
    let parent = source_path
        .parent()
        .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
    let stem = source_path
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
    Ok(parent.join(format!("{stem}.wp3c-registry.sqlite")))
}

pub(crate) fn source_path_for_branch(branch_path: &Path, branch_id: &str) -> Result<PathBuf> {
    let file_name = branch_path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
    let suffix = format!(".{branch_id}.sqlite");
    let stem = file_name
        .strip_suffix(&suffix)
        .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    if stem.is_empty() {
        return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
    }
    Ok(branch_path.with_file_name(format!("{stem}.sqlite")))
}

pub(crate) fn open_external_registry(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    configure(&conn)?;
    conn.execute_batch(EXTERNAL_REGISTRY_SCHEMA_SQL)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    conn.execute(
        "INSERT INTO registry_meta (id, version) VALUES (0, ?1) \
         ON CONFLICT(id) DO UPDATE SET version = excluded.version",
        params![EXTERNAL_REGISTRY_VERSION],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(conn)
}

/// Read an existing registry without creating tables or changing its SQLite
/// pragmas. Child publication must fail closed when this authority is absent.
pub(crate) fn open_external_registry_read_only(path: &Path) -> Result<Connection> {
    preflight_sqlite_file_family(path).map_err(|error| {
        if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" {
            error
        } else {
            Error::new("BRANCH_REGISTRY_UNAVAILABLE")
        }
    })?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    configure_read_only(&conn).map_err(|_| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    let version: Option<String> = conn
        .query_row(
            "SELECT version FROM registry_meta WHERE id = 0",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    if version.as_deref() != Some(EXTERNAL_REGISTRY_VERSION) {
        return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
    }
    Ok(conn)
}

pub(crate) fn read_branch_registry_record(
    conn: &Connection,
) -> Result<Option<crate::BranchRegistryRecord>> {
    let exists = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'branch_registry'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if exists.is_none() {
        return Ok(None);
    }
    let genesis_json: Option<String> = conn
        .query_row("SELECT json FROM genesis WHERE id = 0", [], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let Some(genesis_json) = genesis_json else {
        return Ok(None);
    };
    let genesis: Value =
        serde_json::from_str(&genesis_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let branch_id = genesis["world_identity"]["branch_id"]
        .as_str()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let json: Option<String> = conn
        .query_row(
            "SELECT json FROM branch_registry WHERE branch_id = ?1",
            params![branch_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    json.map(|json| serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")))
        .transpose()
}

pub(crate) fn branch_status(conn: &Connection) -> Result<Option<String>> {
    Ok(read_branch_registry_record(conn)?.map(|record| record.status))
}

/// Build the immutable publication identity for a branch artifact.  Mutable
/// control, event, projection, and configuration tables are intentionally not
/// included: a published child is allowed to evolve after the fork.  The
/// genesis, provenance, and stage seal are the durable lineage anchors.
pub(crate) fn branch_lineage_digest(
    conn: &Connection,
    record: &crate::BranchRegistryRecord,
) -> Result<String> {
    let genesis = read_genesis(conn)?;
    let provenance_json: String = conn
        .query_row(
            "SELECT json FROM branch_provenance WHERE id = 0",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("CORRUPT_STATE"))?
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let provenance: Value =
        serde_json::from_str(&provenance_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let seal_json =
        read_meta(conn, "wp3c_stage_seal")?.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let seal: Value = serde_json::from_str(&seal_json).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let identity = serde_json::json!({
        "world_id": record.world_id,
        "branch_id": record.branch_id,
        "parent_branch_id": record.parent_branch_id,
        "checkpoint_id": record.checkpoint_id,
        "operation_id": record.operation_id,
        "provenance_digest": record.provenance_digest,
        "genesis": genesis,
        "provenance": provenance,
        "seal": seal,
    });
    Ok(format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&identity)?))
    ))
}

pub(crate) fn write_branch_registry(
    conn: &Connection,
    record: &crate::BranchRegistryRecord,
) -> Result<()> {
    let json = serde_json::to_string(record).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    conn.execute(
        "INSERT OR REPLACE INTO branch_registry (branch_id, json) VALUES (?1, ?2)",
        params![record.branch_id, json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn read_external_operation(
    conn: &Connection,
    operation_id: &str,
) -> Result<Option<crate::world_administration::ExternalBranchOperationRecord>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT json FROM registry_operations WHERE operation_id = ?1",
            params![operation_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    json.map(|json| serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")))
        .transpose()
}

pub(crate) fn write_external_operation(
    conn: &Connection,
    record: &crate::world_administration::ExternalBranchOperationRecord,
) -> Result<()> {
    let json = serde_json::to_string(record).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    conn.execute(
        "INSERT INTO registry_operations
         (operation_id, operation_digest, new_branch_id, final_path, state, json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(operation_id) DO UPDATE SET
           operation_digest = excluded.operation_digest,
           new_branch_id = excluded.new_branch_id,
           final_path = excluded.final_path,
           state = excluded.state,
           json = excluded.json",
        params![
            record.operation_id,
            record.operation_digest,
            record.new_branch_id,
            record.final_path,
            record.state,
            json,
        ],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn read_external_branch(
    conn: &Connection,
    branch_id: &str,
) -> Result<Option<crate::BranchRegistryRecord>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT json FROM registry_branches WHERE branch_id = ?1",
            params![branch_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    json.map(|json| serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")))
        .transpose()
}

pub(crate) fn write_external_branch(
    conn: &Connection,
    record: &crate::BranchRegistryRecord,
) -> Result<()> {
    let json = serde_json::to_string(record).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    conn.execute(
        "INSERT INTO registry_branches
         (branch_id, world_id, branch_path, status, json)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(branch_id) DO UPDATE SET
           world_id = excluded.world_id,
           branch_path = excluded.branch_path,
           status = excluded.status,
           json = excluded.json",
        params![
            record.branch_id,
            record.world_id,
            normalized_path(Path::new(&record.branch_path)),
            record.status,
            json,
        ],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn ensure_external_branch(
    source_path: &Path,
    record: &crate::BranchRegistryRecord,
) -> Result<()> {
    let registry_path = external_registry_path(source_path)?;
    let conn = open_external_registry(&registry_path)?;
    let tx = conn
        .unchecked_transaction()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if let Some(existing) = read_external_branch(&tx, &record.branch_id)? {
        if existing.world_id != record.world_id
            || existing.branch_path != record.branch_path
            || existing.status != record.status
        {
            return Err(Error::new("BRANCH_REGISTRY_CONFLICT"));
        }
    } else {
        write_external_branch(&tx, record)?;
    }
    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn validate_external_branch_open(conn: &Connection, branch_path: &Path) -> Result<()> {
    let schema = read_meta(conn, "schema_version")?;
    let Some(record) = read_branch_registry_record(conn)? else {
        if schema.as_deref() == Some(crate::WP3C_PROTOCOL_VERSION) {
            return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
        }
        return Ok(());
    };
    if record.status != "PUBLISHED" {
        return Err(Error::new("BRANCH_NOT_PUBLISHED"));
    }
    let source_path = if record.branch_id == "branch-baseline" && record.parent_branch_id.is_none()
    {
        branch_path.to_path_buf()
    } else {
        source_path_for_branch(branch_path, &record.branch_id)?
    };
    let registry_path = external_registry_path(&source_path)?;
    let requires_registry = record.parent_branch_id.is_some() || record.operation_id != "genesis";
    if !registry_path.exists() {
        if requires_registry {
            return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
        }
        return Ok(());
    }
    let registry = open_external_registry_read_only(&registry_path)?;
    let external = read_external_branch(&registry, &record.branch_id)
        .map_err(|_| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?
        .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    if external.status != "PUBLISHED"
        || external.world_id != record.world_id
        || external.parent_branch_id != record.parent_branch_id
        || external.checkpoint_id != record.checkpoint_id
        || external.operation_id != record.operation_id
        || external.provenance_digest != record.provenance_digest
        || normalized_path(Path::new(&external.branch_path)) != normalized_path(branch_path)
    {
        return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
    }
    if !requires_registry {
        return Ok(());
    }
    let parent_id = record
        .parent_branch_id
        .as_deref()
        .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    let parent = read_external_branch(&registry, parent_id)
        .map_err(|_| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?
        .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    if parent.status != "PUBLISHED"
        || parent.world_id != record.world_id
        || normalized_path(Path::new(&parent.branch_path)) != normalized_path(&source_path)
    {
        return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
    }
    let operation = read_external_operation(&registry, &record.operation_id)
        .map_err(|_| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?
        .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    let ack = operation
        .published_ack
        .as_ref()
        .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    let checkpoint_id = record.checkpoint_id.as_deref().unwrap_or_default();
    if operation.registry_version != EXTERNAL_REGISTRY_VERSION
        || operation.state != "PUBLISHED"
        || operation.source_world_id != record.world_id
        || operation.source_branch_id != parent_id
        || operation.checkpoint_id != checkpoint_id
        || operation.new_branch_id != record.branch_id
        || normalized_path(Path::new(&operation.final_path)) != normalized_path(branch_path)
        || ack.branch_id != record.branch_id
        || normalized_path(Path::new(&ack.branch_path)) != normalized_path(branch_path)
        || ack.checkpoint_id != checkpoint_id
        || ack.provenance_digest != record.provenance_digest
        || ack.operation_digest != operation.operation_digest
    {
        return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
    }
    if let Some(expected_lineage) = operation.lineage_digest.as_deref() {
        let actual_lineage = branch_lineage_digest(conn, &record)
            .map_err(|_| Error::new("BRANCH_PUBLISH_INCOMPLETE"))?;
        if actual_lineage != expected_lineage {
            return Err(Error::new("BRANCH_PUBLISH_INCOMPLETE"));
        }
    } else {
        // R3 compatibility path.  Old records did not carry a lineage proof;
        // they are accepted only while their immutable artifact snapshot is
        // still exact.  Runtime::open upgrades the journal before any child
        // epoch write, so this path is not the R4 steady state.
        let artifact_digest = operation
            .artifact_digest
            .as_deref()
            .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
        let actual = format!(
            "{:x}",
            base16ct::HexDisplay(&Sha256::digest(
                std::fs::read(branch_path)
                    .map_err(|_| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?,
            ))
        );
        if actual != artifact_digest {
            return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
        }
    }
    Ok(())
}
pub(crate) fn write_genesis(conn: &Connection, state: &WorldState) -> Result<()> {
    let json = serde_json::to_string(state).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    crate::wire::ensure_persisted_len(json.len())?;
    conn.execute(
        "INSERT OR REPLACE INTO genesis (id, json) VALUES (0, ?1)",
        params![json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn read_genesis(conn: &Connection) -> Result<WorldState> {
    let json: Option<String> = conn
        .query_row("SELECT json FROM genesis WHERE id = 0", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let json = json.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let value = crate::wire::parse_json_persisted(json.as_bytes())?;
    serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
}

pub(crate) fn read_world_state(conn: &Connection) -> Result<WorldState> {
    let json = read_projection_json(conn)?;
    let value = crate::wire::parse_json_persisted(json.as_bytes())?;
    serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
}

pub(crate) fn read_projection_json(conn: &Connection) -> Result<String> {
    conn.query_row("SELECT json FROM projection WHERE id = 0", [], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .map_err(|_| Error::new("STORAGE_ERROR"))?
    .ok_or_else(|| Error::new("CORRUPT_STATE"))
}

pub(crate) fn write_projection(
    conn: &Connection,
    state: &WorldState,
    semantic_hash: &str,
) -> Result<()> {
    let json = serde_json::to_string(state).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    crate::wire::ensure_persisted_len(json.len())?;
    conn.execute(
        "INSERT OR REPLACE INTO projection (id, json, semantic_hash) VALUES (0, ?1, ?2)",
        params![json, semantic_hash],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn read_semantic_hash(conn: &Connection) -> Result<String> {
    conn.query_row(
        "SELECT semantic_hash FROM projection WHERE id = 0",
        [],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(|_| Error::new("STORAGE_ERROR"))?
    .ok_or_else(|| Error::new("CORRUPT_STATE"))
}

pub(crate) fn read_control(conn: &Connection) -> Result<ControlState> {
    let json: Option<String> = conn
        .query_row("SELECT json FROM control WHERE id = 0", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let json = json.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let value = crate::wire::parse_json_persisted(json.as_bytes())?;
    serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
}

pub(crate) fn write_control(conn: &Connection, ctl: &ControlState) -> Result<()> {
    let json = serde_json::to_string(ctl).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    crate::wire::ensure_persisted_len(json.len())?;
    conn.execute(
        "INSERT OR REPLACE INTO control (id, json) VALUES (0, ?1)",
        params![json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn read_events(conn: &Connection) -> Result<Vec<EventRecord>> {
    let mut stmt = conn
        .prepare("SELECT seq,event_id,sim_time_ms,prev_hash,post_hash,json FROM events ORDER BY length(seq), seq")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, id, time, prev, post, json) = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
        let value = crate::wire::parse_json_persisted(json.as_bytes())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let ev: EventRecord =
            serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if crate::parse_counter(&seq)? != ev.seq
            || id != ev.event_id
            || crate::parse_counter(&time)? != ev.sim_time_ms
            || prev != ev.prev_hash
            || post != ev.post_hash
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        out.push(ev);
    }
    Ok(out)
}

pub(crate) fn insert_event(conn: &Connection, ev: &EventRecord) -> Result<()> {
    let seq = ev.seq.to_string();
    // Validate canonical counter round-trip.
    crate::parse_counter(&seq)?;
    let json = serde_json::to_string(ev).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    crate::wire::ensure_persisted_len(json.len())?;
    conn.execute(
        "INSERT INTO events (seq, event_id, sim_time_ms, prev_hash, post_hash, json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            seq,
            ev.event_id,
            ev.sim_time_ms.to_string(),
            ev.prev_hash,
            ev.post_hash,
            json,
        ],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

const MIRROR_TABLES: &[&str] = &[
    "receipts",
    "mind_jobs",
    "tasks",
    "cancelled_tasks",
    "idempotency",
    "outbox",
    "action_workflows",
    "frontier_groups",
    "action_candidates",
    "actor_fairness",
];

fn mirror_whitelisted(table: &str) -> Result<()> {
    if MIRROR_TABLES.contains(&table) {
        Ok(())
    } else {
        Err(Error::new("STORAGE_ERROR"))
    }
}

fn rewrite_mirror(conn: &Connection, table: &str, rows: &[(String, String)]) -> Result<()> {
    mirror_whitelisted(table)?;
    for (_, json) in rows {
        crate::wire::ensure_persisted_len(json.len())?;
    }
    let delete_sql = format!("DELETE FROM {table}");
    let insert_sql = format!("INSERT INTO {table} (id, json) VALUES (?1, ?2)");
    conn.execute(&delete_sql, [])
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    for (id, json) in rows {
        conn.execute(&insert_sql, params![id, json])
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn load_mirror(conn: &Connection, table: &str) -> Result<Vec<(String, String)>> {
    mirror_whitelisted(table)?;
    let sql = format!("SELECT id, json FROM {table} ORDER BY id");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, json) = row.map_err(|_| Error::new("STORAGE_ERROR"))?;
        crate::wire::parse_json_persisted(json.as_bytes())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        out.push((id, json));
    }
    Ok(out)
}

fn check_mirror(conn: &Connection, table: &str, expected: &[(String, String)]) -> Result<()> {
    let actual = load_mirror(conn, table)?;
    if actual.len() != expected.len() {
        return Err(Error::new("CORRUPT_STATE"));
    }
    for (a, e) in actual.iter().zip(expected.iter()) {
        if a.0 != e.0 || a.1 != e.1 {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    Ok(())
}

pub(crate) fn write_receipts(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.perception_receipts {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        rows.push((id.clone(), json));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rewrite_mirror(conn, "receipts", &rows)?;
    write_mind_jobs(conn, state)?;
    Ok(())
}

pub(crate) fn write_mind_jobs(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut rows = Vec::new();
    for (id, job) in &state.mind_obligations {
        let json = serde_json::to_string(job).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        rows.push((id.clone(), json));
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rewrite_mirror(conn, "mind_jobs", &rows)
}

pub(crate) fn write_tasks(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.scheduled_tasks {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        rows.push((id.clone(), json));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rewrite_mirror(conn, "tasks", &rows)
}

pub(crate) fn write_cancelled_tasks(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.cancelled_tasks {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        rows.push((id.clone(), json));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rewrite_mirror(conn, "cancelled_tasks", &rows)
}

pub(crate) fn write_idempotency(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.accepted_command_results {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        rows.push((id.clone(), json));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rewrite_mirror(conn, "idempotency", &rows)
}

pub(crate) fn write_outbox(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.outbox_obligations {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        rows.push((id.clone(), json));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rewrite_mirror(conn, "outbox", &rows)
}

pub(crate) fn write_action_workflows(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut rows = Vec::new();
    for (id, workflow) in &state.action_workflows {
        let json = serde_json::to_string(workflow).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        rows.push((id.clone(), json));
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rewrite_mirror(conn, "action_workflows", &rows)
}

/// Rewrite all normalized mirrors from the current in-memory state.
pub(crate) fn write_mirrors(conn: &Connection, state: &WorldState) -> Result<()> {
    write_receipts(conn, state)?;
    write_tasks(conn, state)?;
    if crate::supports_cancellation(&state.versions.schema_version) {
        write_cancelled_tasks(conn, state)?;
    }
    if crate::supports_workflows(&state.versions.schema_version) {
        write_action_workflows(conn, state)?;
    }
    if crate::supports_frontier(&state.versions.schema_version) {
        write_frontier_mirrors(conn, state)?;
    }
    write_idempotency(conn, state)?;
    write_outbox(conn, state)?;
    Ok(())
}

/// Validate that mirrors exactly agree with the in-memory projection.
pub(crate) fn validate_mirrors(conn: &Connection, state: &WorldState) -> Result<()> {
    let mut receipts: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.perception_receipts {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        receipts.push((id.clone(), json));
    }
    receipts.sort_by(|a, b| a.0.cmp(&b.0));
    check_mirror(conn, "receipts", &receipts)?;
    let mut mind_jobs = Vec::new();
    for (id, job) in &state.mind_obligations {
        let json = serde_json::to_string(job).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        mind_jobs.push((id.clone(), json));
    }
    mind_jobs.sort_by(|a, b| a.0.cmp(&b.0));
    check_mirror(conn, "mind_jobs", &mind_jobs)?;

    let mut tasks: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.scheduled_tasks {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tasks.push((id.clone(), json));
    }
    tasks.sort_by(|a, b| a.0.cmp(&b.0));
    check_mirror(conn, "tasks", &tasks)?;

    if crate::supports_cancellation(&state.versions.schema_version) {
        let mut cancelled_tasks: Vec<(String, String)> = Vec::new();
        for (id, rec) in &state.cancelled_tasks {
            let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            cancelled_tasks.push((id.clone(), json));
        }
        cancelled_tasks.sort_by(|a, b| a.0.cmp(&b.0));
        check_mirror(conn, "cancelled_tasks", &cancelled_tasks)?;
    }

    if crate::supports_workflows(&state.versions.schema_version) {
        let mut workflows = Vec::new();
        for (id, workflow) in &state.action_workflows {
            let json =
                serde_json::to_string(workflow).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            workflows.push((id.clone(), json));
        }
        workflows.sort_by(|left, right| left.0.cmp(&right.0));
        check_mirror(conn, "action_workflows", &workflows)?;
    }

    if crate::supports_frontier(&state.versions.schema_version) {
        validate_frontier_mirrors(conn, state)?;
    }

    let mut idem: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.accepted_command_results {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        idem.push((id.clone(), json));
    }
    idem.sort_by(|a, b| a.0.cmp(&b.0));
    check_mirror(conn, "idempotency", &idem)?;

    let mut outbox: Vec<(String, String)> = Vec::new();
    for (id, rec) in &state.outbox_obligations {
        let json = serde_json::to_string(rec).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        outbox.push((id.clone(), json));
    }
    outbox.sort_by(|a, b| a.0.cmp(&b.0));
    check_mirror(conn, "outbox", &outbox)?;

    Ok(())
}

pub(crate) fn write_frontier_mirrors(conn: &Connection, state: &WorldState) -> Result<()> {
    let admission_rows = state
        .frontier_admissions
        .iter()
        .map(|(id, value)| {
            serde_json::to_string(value)
                .map(|json| (id.clone(), json))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut admission_rows = admission_rows;
    admission_rows.sort_by(|left, right| left.0.cmp(&right.0));
    rewrite_mirror(conn, "action_candidates", &admission_rows)?;

    let group_rows = state
        .frontier_groups
        .iter()
        .map(|(id, value)| {
            serde_json::to_string(value)
                .map(|json| (id.clone(), json))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut group_rows = group_rows;
    group_rows.sort_by(|left, right| left.0.cmp(&right.0));
    rewrite_mirror(conn, "frontier_groups", &group_rows)?;

    let fair_rows = state
        .actor_fairness
        .iter()
        .map(|(id, value)| {
            serde_json::to_string(value)
                .map(|json| (id.clone(), json))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut fair_rows = fair_rows;
    fair_rows.sort_by(|left, right| left.0.cmp(&right.0));
    rewrite_mirror(conn, "actor_fairness", &fair_rows)
}

fn validate_frontier_mirrors(conn: &Connection, state: &WorldState) -> Result<()> {
    let admission_rows = state
        .frontier_admissions
        .iter()
        .map(|(id, value)| {
            serde_json::to_string(value)
                .map(|json| (id.clone(), json))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut admission_rows = admission_rows;
    admission_rows.sort_by(|left, right| left.0.cmp(&right.0));
    check_mirror(conn, "action_candidates", &admission_rows)?;

    let group_rows = state
        .frontier_groups
        .iter()
        .map(|(id, value)| {
            serde_json::to_string(value)
                .map(|json| (id.clone(), json))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut group_rows = group_rows;
    group_rows.sort_by(|left, right| left.0.cmp(&right.0));
    check_mirror(conn, "frontier_groups", &group_rows)?;

    let fair_rows = state
        .actor_fairness
        .iter()
        .map(|(id, value)| {
            serde_json::to_string(value)
                .map(|json| (id.clone(), json))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut fair_rows = fair_rows;
    fair_rows.sort_by(|left, right| left.0.cmp(&right.0));
    check_mirror(conn, "actor_fairness", &fair_rows)
}

fn pragma_string(conn: &Connection, name: &str) -> Result<Value> {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, String>(0))
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))
        .map(|v| match v {
            Some(s) => Value::String(s),
            None => Value::Null,
        })
}

#[allow(dead_code)]
fn pragma_i64(conn: &Connection, name: &str) -> Result<Value> {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0))
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))
        .map(|v| match v {
            Some(n) => Value::Number(serde_json::Number::from(n)),
            None => Value::Null,
        })
}

fn sqlite_version(conn: &Connection) -> Result<String> {
    conn.query_row("SELECT sqlite_version()", [], |r| r.get::<_, String>(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))
}

fn sqlite_source_id(conn: &Connection) -> Result<String> {
    conn.query_row("SELECT sqlite_source_id()", [], |r| r.get::<_, String>(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))
}

fn sqlite_compile_options(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("PRAGMA compile_options")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|_| Error::new("STORAGE_ERROR"))?);
    }
    Ok(out)
}

fn sqlite_info_inner(conn: &Connection) -> Result<Value> {
    let version = sqlite_version(conn)?;
    let source_id = sqlite_source_id(conn)?;
    let compile_options = sqlite_compile_options(conn)?;
    let journal_mode = pragma_string(conn, "journal_mode")?;
    let synchronous_raw = pragma_i64(conn, "synchronous")?;
    let foreign_keys_raw = pragma_i64(conn, "foreign_keys")?;
    let busy_timeout = pragma_i64(conn, "busy_timeout")?;

    let synchronous = match synchronous_raw {
        Value::String(s) => {
            let upper = s.to_ascii_uppercase();
            Value::String(upper)
        }
        Value::Number(n) => Value::String(
            match n.as_i64() {
                Some(0) => "OFF",
                Some(1) => "NORMAL",
                Some(2) => "FULL",
                Some(3) => "EXTRA",
                _ => "UNKNOWN",
            }
            .into(),
        ),
        other => other,
    };
    let foreign_keys = match foreign_keys_raw {
        Value::Number(n) => Value::Bool(n.as_u64().unwrap_or(0) != 0),
        other => other,
    };

    Ok(serde_json::json!({
        "sqlite_version": version,
        "source_id": source_id,
        "compile_options": compile_options,
        "journal_mode": journal_mode,
        "synchronous": synchronous,
        "foreign_keys": foreign_keys,
        "busy_timeout_ms": busy_timeout,
    }))
}

pub(crate) fn sqlite_info(conn: &Connection) -> Result<Value> {
    sqlite_info_inner(conn)
}
