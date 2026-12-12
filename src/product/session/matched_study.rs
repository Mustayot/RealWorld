//! The matched experiment owns phase sequencing, not transport. Nontransferable
//! arm allowances are charged by the ordinary per-role SQLite reservation.
mod evidence;
use super::{
    META_FILE, OPEN_DB, PRODUCT_WORLD_ID, ProductRunMode, ProductSession, ProductWorldFixture,
    RESEARCH_DB, SessionMeta, digest_json, init_session, now_seconds, optional_arg, player_input,
    read_json, required_arg, write_json_atomically,
};
use crate::research_domain::digest_bytes;
use crate::{Error, Result};
#[cfg(feature = "live-model")]
pub(super) use evidence::record_usage;
use evidence::{observation, report};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;

const ARMS: [&str; 3] = ["help", "block", "control"];
const PHASES: [&str; 6] = [
    "help-1",
    "block-1",
    "control-1",
    "help-2",
    "block-2",
    "control-2",
];
const DB: &str = "matched-study.sqlite";
const LOCK: &str = "matched-study.lock";
const PROTOCOL: &[u8] =
    include_bytes!("../../../research/experiments/matched-product-causal-loop.md");

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    OfflineFixture,
    ConfiguredProductA3,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    mode: Mode,
    help: String,
    block: String,
    correction: String,
    branch_call_caps: [u64; 3],
    max_total_calls: u64,
    max_completion_tokens_per_call: u32,
}
impl Plan {
    fn validate(&self) -> Result<()> {
        let fixture = ProductWorldFixture::for_world_id(PRODUCT_WORLD_ID)?;
        let vocab = fixture.player_vocabulary();
        let inputs = [&self.help, &self.block, &self.correction];
        for input in inputs {
            if input.trim() != input
                || input.is_empty()
                || input.len() > 1024
                || input.starts_with('/')
                || input.starts_with('\u{feff}')
                || input.chars().any(char::is_control)
                || !matches!(
                    player_input::classify(vocab, input)?,
                    player_input::PlayerInput::Model(_)
                )
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        if inputs.into_iter().collect::<BTreeSet<_>>().len() != 3 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self
            .branch_call_caps
            .iter()
            .zip([32, 32, 30])
            .any(|(&cap, worst)| cap == 0 || cap > worst)
            || self.max_total_calls > 94
            || self.branch_call_caps.iter().sum::<u64>() > self.max_total_calls
            || !(1..=super::PRODUCT_WIRE_TOKEN_CEILING)
                .contains(&self.max_completion_tokens_per_call)
            || (self.mode == Mode::OfflineFixture
                && ProductRunMode::OfflineFixture.max_tokens()
                    > self.max_completion_tokens_per_call)
        {
            return Err(Error::new("LIMIT_REACHED"));
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Arm {
    session_id: String,
    branch_id: String,
    initial: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    execution_root_digest: String,
    protocol_digest: String,
    source_lineage_digest: String,
    implementation_manifest_digest: String,
    executable_digest: String,
    origin: Value,
    pack_digest: String,
    arms: Vec<Arm>,
    plan: Plan,
}
fn storage<T>(r: rusqlite::Result<T>) -> Result<T> {
    r.map_err(|_| Error::new("STORAGE_ERROR"))
}
fn encode<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| Error::new("SERIALIZE_ERROR"))
}
fn decode(raw: &str) -> Result<Value> {
    serde_json::from_str(raw).map_err(|_| Error::new("CORRUPT_STATE"))
}
fn epoch_seconds() -> Result<i64> {
    i64::try_from(now_seconds()?).map_err(|_| Error::new("CLOCK_UNAVAILABLE"))
}
fn executable_digest() -> Result<String> {
    let path = std::env::current_exe().map_err(|_| Error::new("STORAGE_ERROR"))?;
    evidence::file_digest(&path)
}
// Archive copies are inspectable, but must not fork the accounting ledger.
// Use native path bytes: lossy display strings can conflate distinct roots.
fn execution_root_digest(root: &Path) -> Result<String> {
    let path = fs::canonicalize(root).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut bytes = b"matched-product-study/execution-root/1\0".to_vec();
    bytes.extend_from_slice(path.as_os_str().as_encoded_bytes());
    Ok(digest_bytes(&bytes))
}
fn lock(root: &Path, shared: bool) -> Result<File> {
    let f = File::options()
        .read(true)
        .write(!shared)
        .open(root.join(LOCK))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if shared {
        f.try_lock_shared()
    } else {
        f.try_lock()
    }
    .map_err(|_| Error::new("OPEN_BLOCKED"))?;
    Ok(f)
}
fn prepare(root: &Path, plan_path: &Path) -> Result<Value> {
    let plan: Plan = read_json(plan_path)?;
    plan.validate()?;
    fs::create_dir(root).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            Error::new("OUTPUT_NOT_EMPTY")
        } else {
            Error::new("STORAGE_ERROR")
        }
    })?;
    File::create_new(root.join(LOCK)).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let _lock = lock(root, false)?;
    let base = root.join("base");
    init_session(&base)?;
    let mut source = ProductSession::open(&base, None)?;
    let pack_digest = source.meta.pack_digest.clone();
    let mut arms = Vec::new();
    let mut origin = None;
    for name in ARMS {
        let path = root.join(name);
        source.fork(
            path.to_str()
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?,
        )?;
        let meta: SessionMeta = read_json(&path.join(META_FILE))?;
        let world: Value = read_json(&path.join("world.json"))?;
        let fork = world
            .get("fork_origin")
            .filter(|v| v.is_object())
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if origin.as_ref().is_some_and(|prior| prior != fork) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        origin = Some(fork.clone());
        let initial = observation(root, name)?;
        if initial["open_seq"] != fork["source_open_seq"]
            || initial["open_head_digest"] != fork["source_open_head_digest"]
            || initial["reserved_calls"] != 0
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        arms.push(Arm {
            session_id: meta.session_id,
            branch_id: meta.branch_id,
            initial,
        });
    }
    source.quit()?;
    let manifest = Manifest {
        schema: "matched-product-study/1".into(),
        execution_root_digest: execution_root_digest(root)?,
        protocol_digest: digest_bytes(PROTOCOL),
        implementation_manifest_digest: crate::implementation_manifest::digest(),
        source_lineage_digest: crate::implementation_manifest::source_lineage_digest(),
        executable_digest: executable_digest()?,
        origin: origin.ok_or_else(|| Error::new("INVALID_REFERENCE"))?,
        pack_digest,
        arms,
        plan,
    };
    let digest = digest_json(&manifest)?;
    for name in ARMS {
        let path = root.join(name).join(META_FILE);
        let mut meta: SessionMeta = read_json(&path)?;
        meta.matched_study = Some(digest.clone());
        write_json_atomically(&path, &meta)?;
    }
    let conn = storage(Connection::open(root.join(DB)))?;
    storage(conn.execute_batch("PRAGMA synchronous=FULL;
      CREATE TABLE manifest(id INTEGER PRIMARY KEY CHECK(id=1),json TEXT NOT NULL,digest TEXT NOT NULL);
      CREATE TABLE phases(id INTEGER PRIMARY KEY CHECK(id BETWEEN 0 AND 5),state TEXT NOT NULL,started_at INTEGER NOT NULL,
           ended_at INTEGER,reason TEXT,before_json TEXT NOT NULL,after_json TEXT);
      CREATE TABLE configs(id INTEGER PRIMARY KEY CHECK(id=1),digests TEXT NOT NULL);"))?;
    storage(conn.execute(
        "INSERT INTO manifest VALUES(1,?1,?2)",
        params![encode(&manifest)?, digest],
    ))?;
    Ok(
        json!({"status":"prepared","study_manifest_digest":digest,"manifest":manifest,"next_phase":PHASES[0]}),
    )
}
fn read_manifest(conn: &Connection) -> Result<(Manifest, String)> {
    let (raw, digest): (String, String) = storage(conn.query_row(
        "SELECT json,digest FROM manifest WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ))?;
    let m: Manifest = serde_json::from_str(&raw).map_err(|_| Error::new("CORRUPT_STATE"))?;
    if digest_json(&m)? != digest
        || m.arms.len() != ARMS.len()
        || m.schema != "matched-product-study/1"
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok((m, digest))
}
// Validate every arm before the first opportunity. Consume these exact
// in-memory configs; never reopen a path between preflight and invocation.
fn modes(
    m: &Manifest,
    id: &str,
    configs: Option<&Path>,
) -> Result<(Vec<ProductRunMode>, Vec<String>)> {
    match (m.plan.mode, configs) {
        (Mode::OfflineFixture, None) => Ok((vec![ProductRunMode::OfflineFixture; 3], Vec::new())),
        (Mode::ConfiguredProductA3, Some(dir)) => {
            let mut treatments = BTreeSet::new();
            let mut approvals = BTreeSet::new();
            let mut modes = Vec::new();
            let mut pins = Vec::new();
            for (i, name) in ARMS.iter().enumerate() {
                let bytes = fs::read(dir.join(format!("{name}.json")))
                    .map_err(|_| Error::new("LIVE_AUTH_BLOCKED"))?;
                let input: super::LiveConfigFile =
                    serde_json::from_slice(&bytes).map_err(|_| Error::new("LIVE_AUTH_BLOCKED"))?;
                let a = &input.approval;
                if a.stage != "A3"
                    || a.study_manifest_digest != id
                    || a.implementation_manifest_digest != m.implementation_manifest_digest
                    || a.review_attestation_refs.is_empty()
                    || !approvals.insert(a.approval_id.clone())
                    || input.profile.limits.max_cost_micros.is_some()
                {
                    return Err(Error::new("LIVE_AUTH_BLOCKED"));
                }
                let profile_digest = input.profile.digest()?;
                let mut mode = ProductRunMode::from_file_contents(
                    input,
                    &m.pack_digest,
                    &m.arms[i].session_id,
                    true,
                )?;
                if mode.max_tokens() > m.plan.max_completion_tokens_per_call {
                    return Err(Error::new("LIMIT_REACHED"));
                }
                treatments.insert((profile_digest, mode.max_tokens()));
                if let ProductRunMode::Live(config) = &mut mode {
                    config.record_study_usage = true;
                }
                pins.push(digest_bytes(&bytes));
                modes.push(mode);
            }
            if treatments.len() != 1 {
                return Err(Error::new("LIVE_AUTH_BLOCKED"));
            }
            Ok((modes, pins))
        }
        _ => Err(Error::new("LIVE_AUTH_BLOCKED")),
    }
}
fn verify_arm(root: &Path, m: &Manifest, id: &str, i: usize) -> Result<()> {
    let path = root.join(ARMS[i]);
    let meta: SessionMeta = read_json(&path.join(META_FILE))?;
    let world: Value = read_json(&path.join("world.json"))?;
    if meta.matched_study.as_deref() != Some(id)
        || meta.session_id != m.arms[i].session_id
        || meta.branch_id != m.arms[i].branch_id
        || meta.pack_digest != m.pack_digest
        || world["fork_origin"] != m.origin
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    Ok(())
}
fn run_phase(
    root: &Path,
    m: &Manifest,
    id: &str,
    index: usize,
    mode: ProductRunMode,
    before: &Value,
) -> Result<()> {
    let i = index % 3;
    let second = index >= 3;
    let mut session = ProductSession::open_inner(
        &root.join(ARMS[i]),
        None,
        Some((id, mode, m.plan.branch_call_caps[i])),
    )?;
    if session.host.has_unsettled_provider_send()? || !session.slots.unknown_slots().is_empty() {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    session.command_stream = true;
    // Registered command-stream treatment: one INVALID_SCHEMA repair,
    // still subject to the branch reservation and approval ceilings.
    session.repair_once = true;
    let status = session.status()?;
    if status["open_seq"] != before["open_seq"]
        || status["open_head_digest"] != before["open_head_digest"]
        || status["live_reserved_calls"] != before["reserved_calls"]
        || digest_json(&session.look()?["view"])? != before["player_view_digest"]
    {
        return Err(Error::new("STALE_READ_SET"));
    }
    let mut command = |line: &str| -> Result<()> {
        let (_, error) = session.handle_line_with_error(line);
        error.map_or(Ok(()), Err)
    };
    if second {
        command("/resume")?;
    }
    let text = match (i, second) {
        (0, false) => Some(&m.plan.help),
        (1, false) => Some(&m.plan.block),
        (0 | 1, true) => Some(&m.plan.correction),
        _ => None,
    };
    if let Some(text) = text {
        command(text)?;
    }
    command("/wait")?;
    command("/pause")?;
    let status = session.status()?;
    let view = session.look()?;
    let after = observation(root, ARMS[i])?;
    if after["paused"] != true
        || after["open_head_digest"] != status["open_head_digest"]
        || after["open_seq"] != status["open_seq"]
        || after["reserved_calls"] != status["live_reserved_calls"]
        || after["player_view_digest"] != digest_json(&view["view"])?
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok(())
}
fn writable(root: &Path) -> Result<(File, Connection, Manifest, String)> {
    let lock = lock(root, false)?;
    let conn = storage(Connection::open_with_flags(
        root.join(DB),
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    ))?;
    storage(conn.execute_batch("PRAGMA synchronous=FULL"))?;
    let (m, id) = read_manifest(&conn)?;
    if m.execution_root_digest != execution_root_digest(root)?
        || m.protocol_digest != digest_bytes(PROTOCOL)
        || m.source_lineage_digest != crate::implementation_manifest::source_lineage_digest()
        || m.implementation_manifest_digest != crate::implementation_manifest::digest()
        || m.executable_digest != executable_digest()?
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    m.plan.validate()?;
    Ok((lock, conn, m, id))
}
// Deliberately non-sending. Freeze the entire reviewed provider packet while
// every arm is pristine; the external material itself stays out of the journal.
fn bind(root: &Path, configs: &Path) -> Result<Value> {
    let (_lock, conn, m, id) = writable(root)?;
    if storage(
        conn.query_row("SELECT EXISTS(SELECT 1 FROM phases)", [], |r| {
            r.get::<_, bool>(0)
        }),
    )? {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    let (_, pins) = modes(&m, &id, Some(configs))?;
    for (i, arm) in ARMS.iter().enumerate() {
        verify_arm(root, &m, &id, i)?;
        if observation(root, arm)? != m.arms[i].initial {
            return Err(Error::new("STALE_READ_SET"));
        }
    }
    let encoded = encode(&pins)?;
    let prior: Option<String> = storage(
        conn.query_row("SELECT digests FROM configs WHERE id=1", [], |r| r.get(0))
            .optional(),
    )?;
    match prior {
        Some(bound) if bound != encoded => return Err(Error::new("LIVE_AUTH_BLOCKED")),
        Some(_) => (),
        None => {
            storage(conn.execute("INSERT INTO configs VALUES(1,?1)", [encoded]))?;
        }
    }
    Ok(
        json!({"status":"bound_not_started","study_manifest_digest":id,"config_digests":pins,"reserved_calls":0}),
    )
}
fn step(root: &Path, requested: &str, configs: Option<&Path>) -> Result<Value> {
    let (_lock, mut conn, m, id) = writable(root)?;
    let index = usize::from(storage(conn.query_row(
        "SELECT COUNT(*) FROM phases",
        [],
        |r| r.get::<_, u8>(0),
    ))?);
    if PHASES.get(index) != Some(&requested)
        || storage(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM phases WHERE state!='completed')",
            [],
            |r| r.get::<_, bool>(0),
        ))?
    {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    let (mut checked, pins) = modes(&m, &id, configs)?;
    let tx = storage(conn.transaction())?;
    let prior: Option<String> = storage(
        tx.query_row("SELECT digests FROM configs WHERE id=1", [], |r| r.get(0))
            .optional(),
    )?;
    let pins = encode(&pins)?;
    if m.plan.mode == Mode::ConfiguredProductA3 && prior.as_deref() != Some(&pins) {
        return Err(Error::new("LIVE_AUTH_BLOCKED"));
    }
    let mut before = Value::Null;
    for (i, name) in ARMS.iter().enumerate() {
        verify_arm(root, &m, &id, i)?;
        let current = observation(root, name)?;
        let previous: Option<String> = storage(
            tx.query_row(
                "SELECT after_json FROM phases WHERE id%3=?1 ORDER BY id DESC LIMIT 1",
                [i as i64],
                |r| r.get(0),
            )
            .optional(),
        )?;
        let expected = match previous {
            Some(s) => decode(&s)?,
            None => m.arms[i].initial.clone(),
        };
        if current != expected {
            return Err(Error::new("STALE_READ_SET"));
        }
        if i == index % 3 {
            before = current;
        }
    }
    storage(tx.execute(
        "INSERT INTO phases(id,state,started_at,before_json) VALUES(?1,'started',?2,?3)",
        params![index as i64, epoch_seconds()?, encode(&before)?],
    ))?;
    // A crash after this commit is never permission to repeat a phase.
    storage(tx.commit())?;
    let i = index % 3;
    let outcome = run_phase(root, &m, &id, index, checked.swap_remove(i), &before);
    let after = observation(root, ARMS[i]);
    let error = outcome.err().or_else(|| after.as_ref().err().cloned());
    let state = if error.is_some() {
        "stopped"
    } else {
        "completed"
    };
    storage(conn.execute("UPDATE phases SET state=?2,ended_at=?3,reason=?4,after_json=?5 WHERE id=?1 AND state='started'",
        params![index as i64,state,epoch_seconds()?,error.as_ref().map(Error::code),after.ok().as_ref().map(encode).transpose()?]))?;
    if let Some(e) = error {
        return Err(e);
    }
    Ok(
        json!({"status":state,"phase":requested,"next_phase":PHASES.get(index+1),"study_manifest_digest":id}),
    )
}
pub(super) fn command(args: &[String]) -> Result<Value> {
    let opts = &args[1..];
    let allowed: &[&str] = match args[0].as_str() {
        "study-prepare" => &["--study", "--plan"],
        "study-bind" => &["--study", "--configs"],
        "study-step" => &["--study", "--phase", "--configs"],
        _ => &["--study"],
    };
    let mut seen = BTreeSet::new();
    if opts.len() % 2 != 0
        || opts.chunks_exact(2).any(|p| {
            !allowed.contains(&p[0].as_str())
                || !seen.insert(&p[0])
                || p[1].is_empty()
                || p[1].starts_with("--")
        })
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let root = required_arg(args, "--study")?;
    match args[0].as_str() {
        "study-prepare" => prepare(&root, &required_arg(args, "--plan")?),
        "study-bind" => bind(&root, &required_arg(args, "--configs")?),
        "study-step" => step(
            &root,
            &super::optional_string_arg(args, "--phase")
                .ok_or_else(|| Error::new("INVALID_SCHEMA"))?,
            optional_arg(args, "--configs").as_deref(),
        ),
        _ => report(&root),
    }
}
