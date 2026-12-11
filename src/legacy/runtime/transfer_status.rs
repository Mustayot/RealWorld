//! Read-only transfer diagnostic: bind both stores to the requested identity
//! before describing them together. This is not a grant or an active writer.

use super::{Runtime, validate_managed_markers};
use crate::{AuthorityKey, Error, Result, authority_registry, storage};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Value, json};
use std::path::Path;

impl Runtime {
    /// Return the managed status projection without opening a writer, repairing
    /// a store, or assuming that a digest-derived filename establishes identity.
    /// Each store's identity and displayed values come from one read transaction.
    pub fn read_managed_transfer_status(
        world_path: &Path,
        registry_root: &Path,
        key: &AuthorityKey,
    ) -> Result<Value> {
        let registry_path = registry_root.join(format!("{}.sqlite", key.key_digest()));
        authority_registry::preflight_existing_authority_registry(&registry_path)?;
        storage::preflight_sqlite_file_family(world_path)?;
        let registry = read_only_connection(&registry_path)?;
        let world = read_only_connection(world_path)?;
        let registry_tx = registry
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let world_tx = world
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        authority_registry::validate_existing_connection(&registry_tx, key)?;
        validate_managed_markers(&world_tx, key)?;

        let registry_control = authority_registry::read_control_connection(&registry_tx, key)?;
        let world_control = storage::read_control(&world_tx)?;
        let last_operation = registry_tx.query_row(
            "SELECT operation_id,phase,revision FROM transfer_operations ORDER BY rowid DESC LIMIT 1",
            [],
            |row| Ok(json!({
                "operation_id": row.get::<_, String>(0)?,
                "phase": row.get::<_, String>(1)?,
                "revision": row.get::<_, String>(2)?,
            })),
        ).optional().map_err(|_| Error::new("CORRUPT_STATE"))?;
        Ok(json!({
            "code": "R1_MANAGED_STATUS_OK",
            "read_only": true,
            "authority_key_digest": key.key_digest(),
            "registry": registry_control,
            "world": {
                "run_epoch": world_control.run_epoch.to_string(),
                "head_seq": world_control.head_seq.to_string(),
                "sim_time_ms": world_control.sim_time_ms.to_string(),
                "run_state": world_control.run_state,
                "writer_state": world_control.writer_state,
            },
            "last_operation": last_operation,
        }))
    }
}

fn read_only_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    storage::configure_read_only(&conn)?;
    Ok(conn)
}
