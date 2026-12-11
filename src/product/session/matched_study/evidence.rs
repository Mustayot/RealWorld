//! Private evidence, distinct from the player view. No report opens a writer.
use super::{
    ARMS, DB, META_FILE, OPEN_DB, PHASES, ProductWorldFixture, RESEARCH_DB, SessionMeta, decode,
    digest_json, lock, read_json, read_manifest, storage, verify_arm,
};
use crate::open_storage::OpenStore;
use crate::product_view::read_replayed_player;
use crate::research_store::ResearchStore;
use crate::{Error, ProviderUsage, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

pub(super) fn file_digest(path: &Path) -> Result<String> {
    let mut file = File::open(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 32_768];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&hash.finalize())
    ))
}
fn file_set_digest(arm: &Path) -> Result<String> {
    let mut files = BTreeMap::new();
    for name in [
        "trace.jsonl",
        "transcript.jsonl",
        "product_slots.json",
        "cursor.json",
    ] {
        let p = arm.join(name);
        if p.try_exists().map_err(|_| Error::new("STORAGE_ERROR"))? {
            files.insert(name.to_owned(), file_digest(&p)?);
        }
    }
    for entry in fs::read_dir(arm.join("evidence")).map_err(|_| Error::new("STORAGE_ERROR"))? {
        let entry = entry.map_err(|_| Error::new("STORAGE_ERROR"))?;
        if !entry
            .file_type()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .is_file()
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        files.insert(format!("evidence/{name}"), file_digest(&entry.path())?);
    }
    digest_json(&files)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CallUsage {
    call_id: String,
    provider_request_digest: String,
    response_digest: String,
    usage: ProviderUsage,
}

#[cfg(feature = "live-model")]
pub(in crate::product_demo) fn record_usage(
    prefix: &Path,
    call_id: &str,
    result: &crate::ProviderResult,
) -> Result<()> {
    super::super::write_json_atomically(
        &prefix.with_extension("usage.json"),
        &CallUsage {
            call_id: call_id.into(),
            provider_request_digest: result.request_digest.clone(),
            response_digest: result.raw_body_digest.clone(),
            usage: result.usage.clone(),
        },
    )
}

fn usage_index(arm: &Path) -> Result<BTreeMap<String, CallUsage>> {
    let mut index = BTreeMap::new();
    for entry in fs::read_dir(arm.join("evidence")).map_err(|_| Error::new("STORAGE_ERROR"))? {
        let entry = entry.map_err(|_| Error::new("STORAGE_ERROR"))?;
        if entry.file_name().to_string_lossy().ends_with(".usage.json") {
            let usage: CallUsage = read_json(&entry.path())?;
            if index.insert(usage.call_id.clone(), usage).is_some() {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
    }
    Ok(index)
}

#[derive(Default, Serialize)]
struct TokenCount {
    reported_sum: u64,
    unknown_reservations: u64,
}
impl TokenCount {
    fn add(&mut self, value: Option<u64>) -> Result<()> {
        if let Some(n) = value {
            self.reported_sum = self
                .reported_sum
                .checked_add(n)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
        } else {
            self.unknown_reservations += 1;
        }
        Ok(())
    }
}

// No writer open, repair, model call or offline catch-up.
pub(super) fn observation(root: &Path, arm: &str) -> Result<Value> {
    let path = root.join(arm);
    let meta: SessionMeta = read_json(&path.join(META_FILE))?;
    let fixture = ProductWorldFixture::for_world_id(&meta.world_id)?;
    let replay =
        OpenStore::read_replay_snapshot(path.join(OPEN_DB), fixture.open_pack(), &meta.branch_id)?;
    let view = read_replayed_player(&replay, &fixture)?;
    let r = ResearchStore::inspect_product_control(path.join(RESEARCH_DB))?;
    if r.head.branch_id != meta.branch_id || r.head.pack_digest != meta.pack_digest {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let calls = ResearchStore::product_call_index(&path.join(RESEARCH_DB))?;
    Ok(
        json!({"open_seq":replay.projection.seq,"open_head_digest":replay.projection.head_digest,
        "player_view_digest":digest_json(&view)?,"research_head_digest":r.head.record_digest,
        "research_epoch":r.head.run_epoch,"paused":r.paused,
        "reserved_calls":calls.iter().filter(|c|c.provider_request_digest.is_some()).count(),"call_index_digest":digest_json(&calls)?, "evidence_digest": file_set_digest(&path)?}),
    )
}
pub(super) fn report(root: &Path) -> Result<Value> {
    // Exclude concurrent steps. A surviving "started" row is interrupted;
    // query the real role ledger even if the phase never saved a summary.
    let _lock = lock(root, true)?;
    let conn = storage(Connection::open_with_flags(
        root.join(DB),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    ))?;
    let (m, id) = read_manifest(&conn)?;
    let mut phases = Vec::new();
    let mut arms = Vec::new();
    let mut total = 0usize;
    let mut total_http = 0usize;
    let mut input_tokens = TokenCount::default();
    let mut completion_tokens = TokenCount::default();
    for (i, phase) in PHASES.iter().enumerate() {
        let row = storage(conn.query_row(
            "SELECT state,started_at,ended_at,reason,before_json,after_json FROM phases WHERE id=?1",
            [i as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?, row.get::<_, String>(4)?, row.get::<_, Option<String>>(5)?))
            },
        ).optional())?;
        let record = match row {
            Some((state, started, ended, reason, before, after)) => {
                let label = match state.as_str() {
                    "started" => "interrupted_outcome_unknown",
                    "completed" | "stopped" => state.as_str(),
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                json!({
                    "phase":phase,"state":label,"started_at":started,"ended_at":ended,
                    "reason":reason,"before":decode(&before)?,"after":after.as_deref().map(decode).transpose()?
                })
            }
            None => json!({"phase":phase,"state":"unstarted"}),
        };
        phases.push(record);
    }
    for (i, name) in ARMS.iter().enumerate() {
        verify_arm(root, &m, &id, i)?;
        let calls = ResearchStore::product_call_index(&root.join(name).join(RESEARCH_DB))?;
        total += calls
            .iter()
            .filter(|c| c.provider_request_digest.is_some())
            .count();
        total_http += calls.iter().filter(|c| c.captured_http_response).count();
        let mut usage = usage_index(&root.join(name))?;
        let mut accounting = Vec::new();
        for call in &calls {
            let Some(request) = &call.provider_request_digest else {
                continue;
            };
            let metering = usage.remove(&call.call_id);
            if metering.as_ref().is_some_and(|row| {
                row.provider_request_digest != *request
                    || call.response_digest.as_ref() != Some(&row.response_digest)
            }) {
                return Err(Error::new("CORRUPT_STATE"));
            }
            let parsed = metering.as_ref().map(|row| &row.usage);
            let reported = parsed.filter(|value| !value.estimated);
            input_tokens.add(reported.and_then(|row| row.input_total))?;
            completion_tokens.add(reported.and_then(|row| row.completion_total))?;
            accounting.push(json!({"call_id":call.call_id,"usage":parsed}));
        }
        if !usage.is_empty() {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let current = observation(root, name)?;
        let recorded = phases
            .iter()
            .skip(i)
            .step_by(3)
            .rev()
            .find(|phase| phase["state"] != "unstarted")
            .map_or(Some(&m.arms[i].initial), |phase| {
                phase.get("after").filter(|after| !after.is_null())
            });
        arms.push(json!({"arm":name, "matches_last_recorded_boundary":recorded.map(|expected|expected==&current),
            "current":current, "calls":calls, "provider_usage":accounting}));
    }
    let pins: Option<String> = storage(
        conn.query_row("SELECT digests FROM configs WHERE id=1", [], |r| r.get(0))
            .optional(),
    )?;
    Ok(
        json!({"study_manifest_digest":id,"manifest":m,"config_digests":pins.as_deref().map(decode).transpose()?,
        "phases":phases,"arms":arms,"reserved_calls":total,"captured_http_responses":total_http,"reported_input_tokens":input_tokens,"reported_completion_tokens":completion_tokens,"billed_cost":null,"research_verdict":"NOT_ADJUDICATED"}),
    )
}
