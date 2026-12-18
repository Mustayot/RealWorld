//! Local console preference only. Never supplies a world time or resume grant.
use super::ProductSession;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::time::Duration;

pub(super) const FILE: &str = "console-pacing.json";
const SCHEMA: &str = "realworld-demo.console-pacing/1";
const MAX_BYTES: u64 = 256;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Pace {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl Pace {
    pub(super) fn interval(self) -> Duration {
        Duration::from_millis(match self {
            Self::Slow => 4_000,
            Self::Normal => 2_000,
            Self::Fast => 500,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    schema_version: String,
    pace: Pace,
}

pub(super) fn supported(session: &ProductSession) -> bool {
    session.interactive_terminal
        && !session.command_stream
        && !session.player_silent_control
        && session.meta.matched_study.is_none()
}

pub(super) fn load(root: &Path) -> Result<Pace> {
    let path = root.join(FILE);
    let storage = |_| Error::new("STORAGE_ERROR");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Pace::default()),
        Ok(metadata) if metadata.is_file() => {}
        _ => return Err(Error::new("STORAGE_ERROR")),
    }
    let file = File::open(path).map_err(storage)?;
    let mut bytes = Vec::with_capacity(MAX_BYTES as usize + 1);
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let input: Preference =
        serde_json::from_slice(&bytes).map_err(|_| Error::new("CORRUPT_STATE"))?;
    if input.schema_version != SCHEMA {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok(input.pace)
}

pub(super) fn save(root: &Path, pace: Pace) -> Result<()> {
    crate::product_demo::write_json_atomically(
        &root.join(FILE),
        &Preference {
            schema_version: SCHEMA.into(),
            pace,
        },
    )
}
