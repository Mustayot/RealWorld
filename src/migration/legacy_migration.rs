//! Read-only legacy inspection and physically separate open targets.

use crate::open_domain::{LegacyAnchor, OpenProjection};
use crate::open_pack::WorldPackSnapshot;
use crate::open_storage::OpenStore;
use crate::{Error, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

pub struct LegacyMigrator;

impl LegacyMigrator {
    pub fn copy_to_target(
        source: impl AsRef<Path>,
        target: impl AsRef<Path>,
        pack: &WorldPackSnapshot,
        branch_id: &str,
    ) -> Result<LegacyAnchor> {
        let source = source.as_ref();
        let target = target.as_ref();
        if source == target || !source.is_file() {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if target.exists() {
            return Err(Error::new("TARGET_EXISTS"));
        }
        ensure_no_sidecars(source)?;
        let before = fs::read(source).map_err(|_| Error::new("CORRUPT_STATE"))?;
        let source_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&before))
        );
        let schema_version = inspect_legacy_read_only(source)?;
        if !is_known_legacy_version(&schema_version) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        // A syntactically valid projection is not a trustworthy migration
        // anchor. Reuse the legacy read-only loader so the source head,
        // semantic hash, replay chain, control fence, and mirrors are all
        // checked before any open target is created.
        crate::Runtime::open_read_only(source)
            .and_then(|runtime| runtime.validate())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;

        let target_store = OpenStore::create(target, pack, branch_id)?;
        drop(target_store);

        ensure_no_sidecars(source)?;
        let after = fs::read(source).map_err(|_| Error::new("CORRUPT_STATE"))?;
        if before != after {
            let _ = fs::remove_file(target);
            return Err(Error::new("SOURCE_MUTATED"));
        }
        let mut initial_projection = OpenProjection::new(&pack.world_id, branch_id, &pack.digest);
        initial_projection.head_digest = source_digest.clone();
        let anchor = LegacyAnchor {
            world_id: pack.world_id.clone(),
            branch_id: branch_id.into(),
            // The open target starts a new reducer sequence. The legacy bytes are
            // retained as the parent digest, not replayed through the open reducer.
            head_seq: 0,
            head_digest: source_digest,
            schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
            reducer_version: crate::OPEN_REDUCER_VERSION.into(),
            initial_projection,
        };
        OpenStore::persist_legacy_anchor(target, &anchor)?;
        Ok(anchor)
    }
}

fn inspect_legacy_read_only(path: &Path) -> Result<String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let schema_version: Option<String> = connection
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let schema_version = schema_version.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let projection_json: String = connection
        .query_row("SELECT json FROM projection WHERE id=0", [], |row| {
            row.get(0)
        })
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    crate::parse_json_strict(projection_json.as_bytes())
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    Ok(schema_version)
}

fn is_known_legacy_version(version: &str) -> bool {
    matches!(
        version,
        crate::LEGACY_PROTOCOL_VERSION
            | crate::WP2_PROTOCOL_VERSION
            | crate::WP2C_PROTOCOL_VERSION
            | crate::WP3_PROTOCOL_VERSION
            | crate::WP3A2_PROTOCOL_VERSION
            | crate::WP3A3_PROTOCOL_VERSION
            | crate::WP3B_PROTOCOL_VERSION
            | crate::WP3C_PROTOCOL_VERSION
    )
}

fn ensure_no_sidecars(path: &Path) -> Result<()> {
    let wal = path.with_file_name(format!(
        "{}-wal",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    ));
    let shm = path.with_file_name(format!(
        "{}-shm",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    ));
    if wal.exists() || shm.exists() {
        return Err(Error::new("SOURCE_NOT_STABLE"));
    }
    Ok(())
}
