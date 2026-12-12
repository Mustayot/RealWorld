//! Configured, credential-free product CLI fixture. Decisions can only inspect the
//! current wire request; persisted evidence is read separately by the test oracle.
use super::managed_child::BoundedCommand;
use realworld::ResearchRole;
use realworld::provider::{ApprovalLimits, LiveApproval, ProviderLimits, ProviderProfile};
use realworld::provider_fake::{FakeHttpResponse, FakeHttpServer};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
const MODEL: &str = "semantic-fixture";
pub(super) const POSITION: &str = "position:player:loc-commons";

pub(super) struct Workspace(pub PathBuf);

impl Workspace {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "rw-sem-product-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn cli(world: &Path, verb: &str, input: &str, configured: bool) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_realworld_demo"));
    cmd.args([verb, "--session"]).arg(world);
    // The product also uses the OS temporary directory for research fork snapshots.
    // Keep those inside this fixture's cleanup boundary, including on a failed test.
    let scratch = world.parent().unwrap();
    for name in ["TMPDIR", "TMP", "TEMP"] {
        cmd.env(name, scratch);
    }
    if configured {
        cmd.arg("--config").arg(world.join("test-profile.json"));
    }
    let output = cmd.output_with_input(input.as_bytes()).unwrap();
    assert!(
        output.status.success(),
        "product {verb} ({input:?}) failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

pub(super) fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

pub(super) fn bind(
    world: &Path,
    cap: u64,
    decide: impl Fn(&Wire) -> Value + Send + 'static,
) -> FakeHttpServer {
    let session = read(&world.join("session.json"));
    let count = AtomicU64::new(0);
    let server = FakeHttpServer::start_with_responder(move |body| {
        assert!(
            count.fetch_add(1, Ordering::Relaxed) < cap,
            "unexpected fixture request"
        );
        let decision = decide(&Wire::parse(body));
        FakeHttpResponse::json(
            json!({"id":"scoped-fixture-response","model":MODEL,"choices":[
            {"finish_reason":"stop","message":{"role":"assistant","content":decision.to_string()}}]}),
        )
    });
    let profile = ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "semantic-loopback".into(),
        endpoint_url: server.url(),
        requested_model: MODEL.into(),
        allowed_model_ids: vec![MODEL.into()],
        credential_env_name: String::new(),
        capabilities: vec!["json".into(), "auth_none_loopback".into()],
        sampling: json!({"temperature":0}),
        limits: ProviderLimits {
            max_calls: cap,
            max_completion_tokens: 512,
            ..Default::default()
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    };
    let approval = LiveApproval {
        version: "r1.approval/1".into(),
        // A child session cannot reuse the parent's loopback approval.
        approval_id: format!(
            "semantic-preflight-{}",
            session["session_id"].as_str().unwrap()
        ),
        stage: "A3".into(),
        implementation_manifest_digest: "sha256:implementation".into(),
        study_manifest_digest: "sha256:study".into(),
        provider_profile_digest: profile.digest().unwrap(),
        allowed_roles: vec![ResearchRole::ActorIntent, ResearchRole::MindInterpreter],
        allowed_material_digests: vec![session["pack_digest"].as_str().unwrap().into()],
        limits: ApprovalLimits {
            max_calls: cap,
            max_completion_tokens: 512,
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "synthetic-loopback-only".into(),
        review_attestation_refs: vec!["fixture-review".into()],
    };
    fs::write(world.join("test-profile.json"),json!({"profile":profile,"approval":approval,
        "review_catalog":["fixture-review"],"bound_session_id":session["session_id"],"prompt_layout":"ordered_roles"}).to_string()).unwrap();
    server
}

pub(super) struct Wire {
    rows: Vec<Value>,
}

impl Wire {
    fn parse(bytes: &[u8]) -> Self {
        let body: Value = serde_json::from_slice(bytes).unwrap();
        let mut rows = Vec::new();
        for message in body["messages"].as_array().unwrap() {
            for line in message["content"].as_str().unwrap().lines() {
                match serde_json::from_str(line).unwrap() {
                    Value::Array(mut items) => rows.append(&mut items),
                    row => rows.push(row),
                }
            }
        }
        Self { rows }
    }
    pub fn task(&self) -> &Value {
        self.rows
            .iter()
            .find(|r| r["section"] == "current_task")
            .unwrap()
    }
    pub fn actor(&self) -> &str {
        self.task()["task"]["actor_id"].as_str().unwrap()
    }
    pub fn input(&self) -> Option<&str> {
        self.task()["player_input"].as_str()
    }
    pub fn sources(&self) -> impl Iterator<Item = &Value> {
        self.rows.iter().filter(|r| {
            r["record_type"] == "authorized_source"
                && (r["kind"] == "scoped_retrieval" || r["kind"] == "scoped_fork_retrieval")
        })
    }
    pub fn claims(&self) -> impl Iterator<Item = (&Value, Value)> {
        self.sources().flat_map(|source| {
            assert_eq!(source["payload"]["owner"], self.actor());
            let claims = source["payload"]["permitted_payload"]["claims"]
                .as_array()
                .unwrap();
            claims.iter().map(move |v| {
                let s = v.as_str().unwrap();
                (
                    source,
                    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.into())),
                )
            })
        })
    }
    pub fn state(&self, name: &str) -> &Value {
        &self
            .rows
            .iter()
            .find(|r| r["section"] == "dynamic_state")
            .unwrap()["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))["value"]
    }
    pub fn contains(&self, text: &str) -> bool {
        self.rows.iter().any(|row| row.to_string().contains(text))
    }
    pub fn stable_rule(&self, id: &str) -> Option<&Value> {
        self.rows
            .iter()
            .find(|r| r["section"] == "stable_sources")?["sources"]
            .as_array()?
            .iter()
            .find(|r| r["kind"] == "pack_rule" && r["local_id"] == id)
    }
}

pub(super) fn event_bytes(world: &Path) -> Vec<String> {
    // Compare committed bytes (not reserialized JSON), independently of the response fixture.
    Connection::open_with_flags(world.join("open.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .prepare("SELECT json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
pub(super) fn events(bytes: &[String]) -> Vec<Value> {
    bytes
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
pub(super) fn traces(world: &Path) -> Vec<Value> {
    fs::read_to_string(world.join("trace.jsonl"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
pub(super) fn replay(world: &Path) -> Value {
    let a = cli(world, "replay", "", false);
    let b = cli(world, "replay", "", false);
    assert_eq!(a, b);
    let report: Value = serde_json::from_str(&a).unwrap();
    assert_eq!(report["live_posts"], 0);
    report
}
pub(super) fn proposal(source: &str, changes: Value) -> Value {
    json!({"kind":"open_proposal","open_proposal":{"disposition":"propose","reasoning_summary":"synthetic mechanical control",
        "evidence_refs":[source],"unknowns":[],"changes":changes}})
}
pub(super) fn withhold(disposition: &str) -> Value {
    let mut inner = json!({"disposition":disposition,"reasoning_summary":"fixture cannot establish the requested detail",
        "evidence_refs":[],"unknowns":[],"changes":[]});
    match disposition {
        "clarify" => inner["safe_question"] = json!("Which copy was inspected?"),
        "reject" => inner["reason_code"] = json!("SOURCE_UNCONFIRMED"),
        _ => panic!("unknown fixture disposition"),
    }
    json!({"kind":"open_proposal","open_proposal":inner})
}
pub(super) fn fact(
    key: &str,
    source: &str,
    who: &str,
    predicate: &str,
    kind: &str,
    value: &str,
) -> Value {
    json!({"op":"fact_assert","op_key":key,"source_refs":[source],"subject_ref":who,"predicate":predicate,
        "object":{"kind":kind,"value":value},"qualifiers":{}})
}

pub(super) fn enact(world: &Path, scope: &str, source: &str, text: &str) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["enact-rule", "--session"])
        .arg(world)
        .args(["--scope", scope, "--source", source, "--text", text])
        .output_bounded()
        .unwrap();
    assert!(
        result.status.success(),
        "rule CLI failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

pub(super) fn init_pack(world: &Path, pack: &str) {
    let result = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["init", "--session"])
        .arg(world)
        .args(["--world", pack])
        .output_bounded()
        .unwrap();
    assert!(
        result.status.success(),
        "pack could not initialize: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
