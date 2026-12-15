//! Count-only completeness marker for private authored editions.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    path::Path,
};

pub(crate) const MANIFEST_NAME: &str = "edition.json";
// A 1026-byte input line admits at most 513 numbers even at one byte each.
pub(crate) const MAX_ORIGINS: usize = 513;
const SCHEMA: &str = "realworld.product-edition/1";
const MAX_MANIFEST_BYTES: u64 = 128;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    origin_count: usize,
}

fn invalid() -> Error {
    Error::new("INVALID_SCHEMA")
}

fn storage(_: std::io::Error) -> Error {
    Error::new("STORAGE_ERROR")
}

pub(crate) fn encode_origin_count(origin_count: usize) -> Result<Vec<u8>> {
    if !(1..=MAX_ORIGINS).contains(&origin_count) {
        return Err(invalid());
    }
    serde_json::to_vec(&Manifest {
        schema: SCHEMA.into(),
        origin_count,
    })
    .map_err(|_| invalid())
}

pub(crate) fn read_origin_count(directory: &Path) -> Result<Option<usize>> {
    let path = directory.join(MANIFEST_NAME);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_MANIFEST_BYTES => {}
        Ok(_) => return Err(invalid()),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(storage(error)),
    }
    let file = File::open(&path).map_err(storage)?;
    if !file.metadata().map_err(storage)?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(invalid());
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if manifest.schema != SCHEMA || !(1..=MAX_ORIGINS).contains(&manifest.origin_count) {
        return Err(invalid());
    }
    Ok(Some(manifest.origin_count))
}
