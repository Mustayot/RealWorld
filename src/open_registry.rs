//! External branch control journal for the open target database.

use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

pub const OPEN_REGISTRY_VERSION: &str = "r1.open-registry/1.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegistryState {
    Intent,
    Staged,
    Published,
    FailedNeedsReconciliation,
}

impl RegistryState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Intent => "INTENT",
            Self::Staged => "STAGED",
            Self::Published => "PUBLISHED",
            Self::FailedNeedsReconciliation => "FAILED_NEEDS_RECONCILIATION",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "INTENT" => Ok(Self::Intent),
            "STAGED" => Ok(Self::Staged),
            "PUBLISHED" => Ok(Self::Published),
            "FAILED_NEEDS_RECONCILIATION" => Ok(Self::FailedNeedsReconciliation),
            _ => Err(Error::new("CORRUPT_STATE")),
        }
    }
}

#[derive(Debug, Clone)]
struct Operation {
    staged_path: String,
    final_path: String,
    digest: String,
    verified_digest: Option<String>,
    state: RegistryState,
}

pub struct ExternalBranchRegistry {
    conn: Connection,
    path: PathBuf,
}

pub struct RegistryWriterFence {
    conn: Option<Connection>,
}

impl RegistryWriterFence {
    pub fn release(mut self) -> Result<()> {
        let conn = self
            .conn
            .take()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        conn.execute_batch("COMMIT")
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }
}

impl Drop for RegistryWriterFence {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.execute_batch("ROLLBACK");
        }
    }
}

impl ExternalBranchRegistry {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let conn = Connection::open(&path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.busy_timeout(std::time::Duration::from_millis(5_000))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.pragma_update(None, "journal_mode", "DELETE")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS open_registry_meta (id INTEGER PRIMARY KEY CHECK(id=0), version TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS open_registry_operations (
                 operation_id TEXT PRIMARY KEY,
                 staged_path TEXT NOT NULL,
                 final_path TEXT NOT NULL,
                 digest TEXT NOT NULL,
                 verified_digest TEXT,
                 state TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS open_registry_writer_leases (
                 operation_id TEXT PRIMARY KEY,
                 target_path TEXT NOT NULL,
                 pack_digest TEXT NOT NULL,
                 state TEXT NOT NULL
             );",
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS open_registry_final_path_key
             ON open_registry_operations(final_path);",
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS open_registry_active_writer_target_key
             ON open_registry_writer_leases(target_path)
             WHERE state='PUBLISHED';",
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let version: Option<String> = conn
            .query_row(
                "SELECT version FROM open_registry_meta WHERE id=0",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if let Some(version) = version {
            if version != OPEN_REGISTRY_VERSION {
                return Err(Error::new("UNSUPPORTED_VERSION"));
            }
        } else {
            conn.execute(
                "INSERT INTO open_registry_meta(id,version) VALUES (0,?1)",
                [OPEN_REGISTRY_VERSION],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        Ok(Self { conn, path })
    }

    pub fn begin(
        &mut self,
        operation_id: &str,
        staged_path: impl AsRef<Path>,
        final_path: impl AsRef<Path>,
        digest: &str,
    ) -> Result<()> {
        if operation_id.is_empty() || digest.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let staged_path = normalized_path(staged_path.as_ref())?;
        let final_path = normalized_path(final_path.as_ref())?;
        let existing = self.operation(operation_id)?;
        if let Some(existing) = existing {
            if existing.staged_path == staged_path
                && existing.final_path == final_path
                && existing.digest == digest
            {
                return Ok(());
            }
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        self.conn
            .execute(
                "INSERT INTO open_registry_operations(operation_id,staged_path,final_path,digest,verified_digest,state) VALUES (?1,?2,?3,?4,NULL,?5)",
                params![operation_id, staged_path, final_path, digest, RegistryState::Intent.as_str()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn stage(&mut self, operation_id: &str) -> Result<()> {
        let operation = self
            .operation(operation_id)?
            .ok_or_else(|| Error::new("NOT_FOUND"))?;
        if operation.state != RegistryState::Intent {
            return Err(Error::new("REGISTRY_STATE"));
        }
        if !Path::new(&operation.staged_path).is_file() {
            return Err(Error::new("NOT_FOUND"));
        }
        self.conn
            .execute(
                "UPDATE open_registry_operations SET state=?2 WHERE operation_id=?1",
                params![operation_id, RegistryState::Staged.as_str()],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn verify(&mut self, operation_id: &str) -> Result<()> {
        let operation = self
            .operation(operation_id)?
            .ok_or_else(|| Error::new("NOT_FOUND"))?;
        if operation.state != RegistryState::Staged {
            return Err(Error::new("REGISTRY_STATE"));
        }
        let digest = file_digest(Path::new(&operation.staged_path))?;
        if digest != operation.digest {
            self.mark_failed(operation_id)?;
            return Err(Error::new("DIGEST_MISMATCH"));
        }
        self.conn
            .execute(
                "UPDATE open_registry_operations SET verified_digest=?2 WHERE operation_id=?1",
                params![operation_id, digest],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn publish(&mut self, operation_id: &str) -> Result<()> {
        let operation = self
            .operation(operation_id)?
            .ok_or_else(|| Error::new("NOT_FOUND"))?;
        if operation.state != RegistryState::Staged
            || operation.verified_digest.as_deref() != Some(operation.digest.as_str())
        {
            return Err(Error::new("REGISTRY_STATE"));
        }
        if Path::new(&operation.final_path).exists() {
            self.mark_failed(operation_id)?;
            return Err(Error::new("REGISTRY_AMBIGUOUS"));
        }
        if file_digest(Path::new(&operation.staged_path))? != operation.digest {
            self.mark_failed(operation_id)?;
            return Err(Error::new("DIGEST_MISMATCH"));
        }
        sync_file(Path::new(&operation.staged_path))?;
        if file_digest(Path::new(&operation.staged_path))? != operation.digest {
            self.mark_failed(operation_id)?;
            return Err(Error::new("DIGEST_MISMATCH"));
        }
        fs::rename(&operation.staged_path, &operation.final_path)
            .map_err(|_| Error::new("PUBLISH_FAILED"))?;
        sync_file(Path::new(&operation.final_path))?;
        if file_digest(Path::new(&operation.final_path))? != operation.digest {
            self.mark_failed(operation_id)?;
            return Err(Error::new("DIGEST_MISMATCH"));
        }
        sync_parent_directory(Path::new(&operation.final_path))?;
        self.conn
            .execute(
                "UPDATE open_registry_operations SET state=?2 WHERE operation_id=?1",
                params![operation_id, RegistryState::Published.as_str()],
            )
            .map_err(|_| Error::new("RECOVERY_REQUIRED"))?;
        Ok(())
    }

    pub fn recover(&mut self) -> Result<()> {
        let mut statement = self
            .conn
            .prepare("SELECT operation_id FROM open_registry_operations")
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let ids = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        drop(statement);
        for operation_id in ids {
            let operation = self
                .operation(&operation_id)?
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let final_matches = Path::new(&operation.final_path).is_file()
                && file_digest(Path::new(&operation.final_path))
                    .ok()
                    .as_deref()
                    == Some(operation.digest.as_str());
            if operation.state == RegistryState::Published && !final_matches {
                self.mark_failed(&operation_id)?;
            } else if operation.state != RegistryState::Published {
                // An interrupted filesystem/database boundary is ambiguous. Keep
                // it non-active; an operator must reconcile it explicitly.
                self.mark_failed(&operation_id)?;
            }
        }
        Ok(())
    }

    pub fn state(&self, operation_id: &str) -> Result<RegistryState> {
        self.operation(operation_id)?
            .map(|operation| operation.state)
            .ok_or_else(|| Error::new("NOT_FOUND"))
    }

    /// Grant a writer lease for a target that is controlled by this registry.
    /// The lease is separate from the filesystem publication operation because
    /// the open target is intentionally mutable after it has been published.
    pub fn grant_writer(
        &mut self,
        operation_id: &str,
        target_path: impl AsRef<Path>,
        pack_digest: &str,
    ) -> Result<()> {
        if operation_id.is_empty() || pack_digest.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let operation = self
            .operation(operation_id)?
            .ok_or_else(|| Error::new("NOT_FOUND"))?;
        let target_path = normalized_path(target_path.as_ref())?;
        if operation.state != RegistryState::Published || operation.final_path != target_path {
            return Err(Error::new("REGISTRY_NOT_PUBLISHED"));
        }
        let occupied: Option<String> = self
            .conn
            .query_row(
                "SELECT operation_id FROM open_registry_writer_leases WHERE target_path=?1 AND state='PUBLISHED' AND operation_id<>?2",
                params![target_path, operation_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if occupied.is_some() {
            return Err(Error::new("WRITER_CONFLICT"));
        }
        self.conn
            .execute(
                "INSERT OR REPLACE INTO open_registry_writer_leases(operation_id,target_path,pack_digest,state) VALUES (?1,?2,?3,?4)",
                params![
                    operation_id,
                    target_path,
                    pack_digest,
                    RegistryState::Published.as_str()
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn revoke_writer(&mut self, operation_id: &str) -> Result<()> {
        let changed = self
            .conn
            .execute(
                "UPDATE open_registry_writer_leases SET state=?2 WHERE operation_id=?1",
                params![
                    operation_id,
                    RegistryState::FailedNeedsReconciliation.as_str()
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if changed == 0 {
            return Err(Error::new("NOT_FOUND"));
        }
        Ok(())
    }

    pub fn assert_writer(
        &self,
        operation_id: &str,
        target_path: impl AsRef<Path>,
        pack_digest: &str,
    ) -> Result<()> {
        let record: Option<(String, String, String, String, String, String)> = self
            .conn
            .query_row(
                "SELECT lease.target_path,lease.pack_digest,lease.state,operation.state,operation.final_path,operation.digest
                 FROM open_registry_writer_leases AS lease
                 LEFT JOIN open_registry_operations AS operation ON operation.operation_id=lease.operation_id
                 WHERE lease.operation_id=?1",
                [operation_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3).unwrap_or_default(),
                        row.get(4).unwrap_or_default(),
                        row.get(5).unwrap_or_default(),
                    ))
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let Some((
            registered_path,
            registered_pack,
            state,
            operation_state,
            operation_path,
            operation_digest,
        )) = record
        else {
            return Err(Error::new("REGISTRY_NOT_PUBLISHED"));
        };
        if !Path::new(&registered_path).is_file() {
            return Err(Error::new("REGISTRY_NOT_PUBLISHED"));
        }
        if state != RegistryState::Published.as_str()
            || operation_state != RegistryState::Published.as_str()
            || operation_path != registered_path
            || operation_digest.is_empty()
            || registered_path != normalized_path(target_path.as_ref())?
            || registered_pack != pack_digest
        {
            return Err(Error::new("REGISTRY_NOT_PUBLISHED"));
        }
        Ok(())
    }

    pub fn acquire_writer_fence(
        &self,
        operation_id: &str,
        target_path: impl AsRef<Path>,
        pack_digest: &str,
    ) -> Result<RegistryWriterFence> {
        let conn = Connection::open(&self.path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.busy_timeout(std::time::Duration::from_millis(5_000))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|_| Error::new("REGISTRY_BUSY"))?;
        let target_path = normalized_path(target_path.as_ref())?;
        let valid: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT lease.target_path,lease.pack_digest,lease.state,operation.state
                 FROM open_registry_writer_leases AS lease
                 JOIN open_registry_operations AS operation ON operation.operation_id=lease.operation_id
                 WHERE lease.operation_id=?1",
                [operation_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let valid = valid.is_some_and(
            |(registered_path, registered_pack, lease_state, operation_state)| {
                registered_path == target_path
                    && registered_pack == pack_digest
                    && lease_state == RegistryState::Published.as_str()
                    && operation_state == RegistryState::Published.as_str()
                    && Path::new(&registered_path).is_file()
            },
        );
        if !valid {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(Error::new("REGISTRY_NOT_PUBLISHED"));
        }
        Ok(RegistryWriterFence { conn: Some(conn) })
    }

    fn operation(&self, operation_id: &str) -> Result<Option<Operation>> {
        self.conn
            .query_row(
                "SELECT operation_id,staged_path,final_path,digest,verified_digest,state FROM open_registry_operations WHERE operation_id=?1",
                [operation_id],
                |row| {
                    Ok(Operation {
                        staged_path: row.get(1)?,
                        final_path: row.get(2)?,
                        digest: row.get(3)?,
                        verified_digest: row.get(4)?,
                        state: RegistryState::parse(&row.get::<_, String>(5)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    })
                },
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    fn mark_failed(&mut self, operation_id: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE open_registry_operations SET state=?2 WHERE operation_id=?1",
                params![
                    operation_id,
                    RegistryState::FailedNeedsReconciliation.as_str()
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }
}

fn normalized_path(path: &Path) -> Result<String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?
            .join(path)
    };
    let normalized = if absolute.exists() {
        fs::canonicalize(&absolute).map_err(|_| Error::new("INVALID_SCHEMA"))?
    } else {
        let parent = absolute
            .parent()
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        let name = absolute
            .file_name()
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        fs::canonicalize(parent)
            .map_err(|_| Error::new("INVALID_SCHEMA"))?
            .join(name)
    };
    let value = normalized.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        return Ok(value.to_ascii_lowercase());
    }
    #[cfg(not(windows))]
    {
        Ok(value)
    }
}

fn file_digest(path: &Path) -> Result<String> {
    let bytes = fs::read(path).map_err(|_| Error::new("NOT_FOUND"))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn sync_file(path: &Path) -> Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| Error::new("PUBLISH_FAILED"))?;
    file.sync_all().map_err(|_| Error::new("PUBLISH_FAILED"))
}

#[cfg(unix)]
fn sync_parent_directory(path: &Path) -> Result<()> {
    let directory = path.parent().ok_or_else(|| Error::new("PUBLISH_FAILED"))?;
    let file = OpenOptions::new()
        .read(true)
        .open(directory)
        .map_err(|_| Error::new("PUBLISH_FAILED"))?;
    file.sync_all().map_err(|_| Error::new("PUBLISH_FAILED"))
}

#[cfg(not(unix))]
fn sync_parent_directory(_path: &Path) -> Result<()> {
    // Windows does not expose a portable directory fsync handle. The file
    // itself is flushed and the registry remains fail-closed on recovery.
    Ok(())
}
