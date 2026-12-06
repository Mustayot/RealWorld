#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use realworld::bundle::{ExportOptions, canonical_digest, export, parse_cli};
use realworld::{MockEffect, MockScenario, MockTaskSpec, Runtime};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("wp5b2a-{label}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&path).expect("temp directory");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn options(source_db: &Path, output_dir: &Path) -> ExportOptions {
    ExportOptions {
        source_db: source_db.to_path_buf(),
        output_dir: output_dir.to_path_buf(),
        profile: "WORLD_DATA".into(),
        producer_revision: "0123456789abcdef0123456789abcdef01234567".into(),
    }
}

fn digest(path: &Path) -> String {
    format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(fs::read(path).expect("digest file")))
    )
}

fn bundle_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("bundle json")).expect("bundle json value")
}

fn bundle_object(output: &Path, reference: &Value) -> (Vec<u8>, Value) {
    let reference = reference.as_str().expect("object reference");
    let hex = reference
        .strip_prefix("sha256:")
        .expect("sha256 object reference");
    let bytes = fs::read(output.join("objects/sha256").join(hex)).expect("object bytes");
    assert_eq!(
        reference,
        format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes))),
        "object digest"
    );
    let value = serde_json::from_slice(&bytes).expect("object json");
    (bytes, value)
}

fn bundle_files(root: &Path) -> Vec<PathBuf> {
    fn visit(path: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(path).expect("bundle directory") {
            let entry = entry.expect("bundle entry");
            let path = entry.path();
            if path.is_dir() {
                visit(&path, files);
            } else {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    visit(root, &mut files);
    files.sort();
    files
}

fn assert_no_branch_path_key(value: &Value, path: &Path) {
    match value {
        Value::Object(object) => {
            assert!(
                !object.contains_key("branch_path"),
                "path key leaked in {path:?}"
            );
            for child in object.values() {
                assert_no_branch_path_key(child, path);
            }
        }
        Value::Array(values) => {
            for child in values {
                assert_no_branch_path_key(child, path);
            }
        }
        _ => {}
    }
}

fn pointer_get<'a>(root: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer.is_empty() {
        return Some(root);
    }
    if !pointer.starts_with('/') {
        return None;
    }
    let mut current = root;
    for raw in pointer[1..].split('/') {
        if raw.contains('~') && !raw.contains("~0") && !raw.contains("~1") {
            return None;
        }
        let token = raw.replace("~1", "/").replace("~0", "~");
        current = match current {
            Value::Object(object) => object.get(&token)?,
            Value::Array(array) => {
                let index = token.parse::<usize>().ok()?;
                array.get(index)?
            }
            _ => return None,
        };
    }
    Some(current)
}

fn optional_default(field: &str) -> Option<&'static str> {
    match field {
        "summaries" | "cancelled_tasks" | "action_workflows" | "a3_admissions"
        | "a3_frontier_groups" | "a3_actor_fairness" | "b_goal_progress" | "b_opportunities"
        | "b_goal_plans" | "b_replan_audits" | "b_fork_origins" => Some("EMPTY_MAP"),
        "a3_progress_budget" => Some("NONE"),
        _ => None,
    }
}

fn reference_specs(section: &str) -> Vec<(&'static str, &'static str, &'static str)> {
    match section {
        "04_minds" => vec![
            ("memories", "projection", "/memories"),
            ("summaries", "projection", "/summaries"),
            ("beliefs", "projection", "/beliefs"),
            ("relationships", "projection", "/relationships"),
            ("affect", "projection", "/affect"),
            ("personality", "projection", "/personality"),
            ("interpretations", "projection", "/interpretations"),
            ("goals", "projection", "/goals"),
            ("plans", "projection", "/plans"),
            ("strategies", "projection", "/strategies"),
        ],
        "05_mind_jobs" => vec![
            ("mind_obligations", "projection", "/mind_obligations"),
            ("mind_attempts", "control", "/mind_attempts"),
            ("mind_rejection_counts", "control", "/mind_rejection_counts"),
            ("next_mind_attempt_seq", "control", "/next_mind_attempt_seq"),
        ],
        "06_observations" => vec![
            ("perception_receipts", "projection", "/perception_receipts"),
            ("observations", "projection", "/observations"),
            ("response_barriers", "projection", "/response_barriers"),
        ],
        "07_scheduler" => vec![
            ("scheduled_tasks", "projection", "/scheduled_tasks"),
            ("cancelled_tasks", "projection", "/cancelled_tasks"),
            ("action_workflows", "projection", "/action_workflows"),
            ("inflight_actions", "projection", "/inflight_actions"),
            ("a3_admissions", "projection", "/a3_admissions"),
            ("a3_frontier_groups", "projection", "/a3_frontier_groups"),
            ("a3_actor_fairness", "projection", "/a3_actor_fairness"),
            ("a3_progress_budget", "projection", "/a3_progress_budget"),
            ("b_goal_progress", "projection", "/b_goal_progress"),
            ("b_opportunities", "projection", "/b_opportunities"),
            ("b_goal_plans", "projection", "/b_goal_plans"),
            ("b_replan_audits", "projection", "/b_replan_audits"),
            ("b_fork_origins", "projection", "/b_fork_origins"),
            ("control_attempts", "control", "/attempts"),
        ],
        "08_resources" => vec![
            ("physical_items", "projection", "/physical_state/items"),
            ("resource_manifest", "projection", "/resource_manifest"),
        ],
        "09_recovery" => vec![
            ("rng_state", "projection", "/rng_state"),
            (
                "accepted_command_results",
                "projection",
                "/accepted_command_results",
            ),
            ("outbox_obligations", "projection", "/outbox_obligations"),
            ("run_epoch", "control", "/run_epoch"),
            ("writer_generation", "control", "/writer_generation"),
            ("run_state", "control", "/run_state"),
            ("writer_state", "control", "/writer_state"),
            ("head_seq", "control", "/head_seq"),
            ("sim_time_ms", "control", "/sim_time_ms"),
            ("attempts", "control", "/attempts"),
        ],
        _ => panic!("unknown reference section {section}"),
    }
}

fn assert_reference_contract(output: &Path, section_name: &str, section: &Value) {
    let object = section.as_object().expect("section object");
    assert!(!object.contains_key("pointers"), "legacy pointers remain");
    let references = section["references"].as_array().expect("typed references");
    let expected = reference_specs(section_name);
    let fields = references
        .iter()
        .map(|entry| entry["field"].as_str().expect("reference field"))
        .collect::<Vec<_>>();
    let mut sorted = fields.clone();
    sorted.sort_unstable();
    assert_eq!(fields, sorted, "references sorted");
    assert_eq!(fields.len(), expected.len(), "reference count");
    for (field, source, pointer) in expected {
        let entry = references
            .iter()
            .find(|entry| entry["field"] == field)
            .unwrap_or_else(|| panic!("missing reference {section_name}.{field}"));
        let object_key = format!("{source}_object");
        let object_ref = section[object_key.as_str()]
            .as_str()
            .expect("section object ref");
        assert_eq!(entry["source"], source);
        assert_eq!(entry["object"], object_ref);
        let (_, source_object) = bundle_object(output, &section[object_key.as_str()]);
        if pointer_get(&source_object, pointer).is_some() {
            assert_eq!(entry["presence"], "PRESENT");
            assert_eq!(entry["pointer"], pointer);
            let keys = entry
                .as_object()
                .expect("reference object")
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>();
            assert_eq!(
                keys,
                BTreeSet::from([
                    "field".to_owned(),
                    "source".to_owned(),
                    "object".to_owned(),
                    "pointer".to_owned(),
                    "presence".to_owned(),
                ])
            );
        } else {
            let default_semantics = optional_default(field)
                .unwrap_or_else(|| panic!("illegal missing field {section_name}.{field}"));
            assert_eq!(entry["presence"], "ABSENT_OPTIONAL");
            assert!(entry["pointer"].is_null());
            assert_eq!(entry["default_semantics"], default_semantics);
            let keys = entry
                .as_object()
                .expect("reference object")
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>();
            assert_eq!(
                keys,
                BTreeSet::from([
                    "field".to_owned(),
                    "source".to_owned(),
                    "object".to_owned(),
                    "pointer".to_owned(),
                    "presence".to_owned(),
                    "default_semantics".to_owned(),
                ])
            );
        }
    }
}

fn expect_reference_contract_rejection(output: &Path, section_name: &str, section: Value) {
    static PANIC_HOOK_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _lock = PANIC_HOOK_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .expect("panic hook lock");
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = catch_unwind(AssertUnwindSafe(|| {
        assert_reference_contract(output, section_name, &section)
    }));
    std::panic::set_hook(previous_hook);
    assert!(result.is_err(), "mutated reference must be rejected");
}

fn mutate_db(path: &Path, sql: &str, values: &[&str]) {
    let connection = Connection::open(path).expect("open fixture for test mutation");
    connection
        .execute(sql, rusqlite::params_from_iter(values.iter()))
        .expect("mutate fixture");
}

fn clear_resource_manifest(path: &Path) {
    set_resource_manifest(path, json!({}));
}

fn set_resource_manifest(path: &Path, manifest: Value) {
    let connection = Connection::open(path).expect("open fixture");
    let mut genesis: Value = connection
        .query_row("SELECT json FROM genesis WHERE id = 0", [], |row| {
            row.get::<_, String>(0)
        })
        .map(|text| serde_json::from_str(&text).expect("genesis json"))
        .expect("genesis row");
    genesis["resource_manifest"] = manifest.clone();
    let mut projection = genesis.clone();
    projection["resource_manifest"] = manifest;
    let mut semantic = projection.clone();
    semantic["world_identity"]
        .as_object_mut()
        .expect("identity")
        .remove("branch_id");
    let semantic_hash = canonical_digest(&semantic)
        .expect("semantic digest")
        .strip_prefix("sha256:")
        .expect("plain semantic hash")
        .to_owned();
    connection
        .execute(
            "UPDATE genesis SET json = ?1 WHERE id = 0",
            params![serde_json::to_string(&genesis).expect("genesis serialize")],
        )
        .expect("update genesis");
    connection
        .execute(
            "UPDATE projection SET json = ?1, semantic_hash = ?2 WHERE id = 0",
            params![
                serde_json::to_string(&projection).expect("projection serialize"),
                semantic_hash
            ],
        )
        .expect("update projection");
}

fn eventful_source(temp: &TempDir, name: &str) -> PathBuf {
    let source = temp.join(name);
    let scenario = MockScenario {
        tasks: vec![MockTaskSpec {
            task_id: "event-task".into(),
            owner_id: "npc-a".into(),
            goal_id: None,
            due_sim_time_ms: 0,
            decision_barrier_time_ms: Some(0),
            dependency_ids: Vec::new(),
            global_unknown: false,
            entity_ids: vec!["npc-a".into()],
            resource_ids: vec!["key-unique".into()],
            location_ids: vec!["hall".into()],
            effect: MockEffect::ClaimItem {
                item_id: "key-unique".into(),
            },
        }],
        key_on_hall_floor: true,
        ..MockScenario::default()
    };
    let mut runtime =
        Runtime::create_administration_scenario(&source, 0, scenario).expect("fixture");
    let binding = runtime.run().expect("run");
    runtime.seal_frontier(&binding, 0).expect("seal frontier");
    runtime
        .return_mock(
            &binding,
            "event-task",
            MockEffect::ClaimItem {
                item_id: "key-unique".into(),
            },
        )
        .expect("return mock");
    for _ in 0..4 {
        if runtime.status().expect("status").run_state != "RUNNING" {
            break;
        }
        let _ = runtime.tick(&binding).expect("tick");
    }
    if runtime.status().expect("status").run_state == "RUNNING" {
        runtime.pause("user").expect("pause");
    }
    drop(runtime);
    source
}

fn expect_export_error(source: &Path, output: &Path, expected: &str) {
    let error = export(options(source, output)).expect_err("fixture must reject");
    assert_eq!(error.code(), expected);
    assert!(!output.exists(), "rejected source must not publish output");
}

fn current_build_head() -> String {
    let output = Command::new("git")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["rev-parse", "HEAD"])
        .output_bounded()
        .expect("read build HEAD");
    assert!(output.status.success(), "git rev-parse failed: {output:?}");
    let revision = String::from_utf8(output.stdout).expect("HEAD utf8");
    let revision = revision.trim();
    assert_eq!(revision.len(), 40, "full build HEAD");
    assert!(revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
    revision.to_owned()
}

fn file_family_snapshot(path: &Path) -> Vec<(String, bool, u64, String)> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("database file name");
    [
        path.to_path_buf(),
        path.with_file_name(format!("{file_name}-wal")),
        path.with_file_name(format!("{file_name}-shm")),
        path.with_file_name(format!("{file_name}-journal")),
    ]
    .into_iter()
    .map(|member| {
        let name = member
            .file_name()
            .and_then(|value| value.to_str())
            .expect("family member name")
            .to_owned();
        match fs::read(&member) {
            Ok(bytes) => (
                name,
                true,
                bytes.len() as u64,
                format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (name, false, 0, String::new())
            }
            Err(error) => panic!("read file-family member {member:?}: {error}"),
        }
    })
    .collect()
}

fn run_export_with_file_family_mutation(
    source: &Path,
    output: &Path,
    target: &Path,
) -> (std::process::Output, bool) {
    let binary = std::env::var("CARGO_BIN_EXE_bundle-export").expect("exporter binary");
    let parent = output.parent().expect("output parent").to_path_buf();
    let output_name = output
        .file_name()
        .and_then(|name| name.to_str())
        .expect("output name")
        .to_owned();
    let target = target.to_path_buf();
    let watcher = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let prefix = format!(".{output_name}.wp5b2a-stage-");
        loop {
            if Instant::now() >= deadline {
                return false;
            }
            let stage_seen = fs::read_dir(&parent)
                .expect("read output parent")
                .filter_map(Result::ok)
                .any(|entry| {
                    entry.file_type().is_ok_and(|kind| kind.is_dir())
                        && entry.file_name().to_string_lossy().starts_with(&prefix)
                });
            if stage_seen {
                let mut file = OpenOptions::new()
                    .append(true)
                    .open(&target)
                    .expect("open source family for mutation");
                file.write_all(b"\nwp5b2a-oracle-family-change")
                    .expect("mutate source family");
                file.sync_all().expect("sync source family mutation");
                return true;
            }
            thread::yield_now();
        }
    });
    let result = Command::new(binary)
        .args([
            "--source-db",
            source.to_str().expect("source path"),
            "--output-dir",
            output.to_str().expect("output path"),
            "--profile",
            "WORLD_DATA",
            "--producer-revision",
            "0123456789abcdef0123456789abcdef01234567",
        ])
        .output_bounded()
        .expect("run exporter");
    (result, watcher.join().expect("file-family watcher"))
}

#[test]
fn frozen_empty_json_digest_vectors_are_exact() {
    assert_eq!(
        canonical_digest(&json!({})).expect("empty object digest"),
        "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
    );
    assert_eq!(
        canonical_digest(&json!([])).expect("empty array digest"),
        "sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945"
    );
}

#[test]
fn canonical_digest_uses_frozen_utf16_and_utf8_rules() {
    let value = json!({"\u{e000}": "中文", "\u{10000}": "🙂", "line\n": "\u{1f642}"});
    assert_eq!(
        canonical_digest(&value).expect("canonical digest"),
        "sha256:fe0c2076a78272140ff7c112b4dcde68be70b414c31bb6fa6bbe499e992f1e1a"
    );
}

#[test]
fn canonical_digest_rejects_fractional_numbers() {
    let error = canonical_digest(&json!({"fraction": 1.5})).expect_err("fraction must reject");
    assert_eq!(error.code(), "NONINTEGER_JSON");
}

#[test]
fn cli_parser_accepts_only_world_data_and_normalizes_revision() {
    let args = vec![
        "--source-db".to_owned(),
        "world.sqlite".to_owned(),
        "--output-dir".to_owned(),
        "bundle".to_owned(),
        "--profile".to_owned(),
        "WORLD_DATA".to_owned(),
        "--producer-revision".to_owned(),
        "ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned(),
    ];
    let options = parse_cli(&args).expect("valid CLI").expect("not help");
    assert_eq!(
        options,
        ExportOptions {
            source_db: "world.sqlite".into(),
            output_dir: "bundle".into(),
            profile: "WORLD_DATA".into(),
            producer_revision: "abcdef0123456789abcdef0123456789abcdef01".into(),
        }
    );
}

#[test]
fn cli_parser_rejects_unknown_duplicate_missing_and_forbidden_args() {
    let cases = [
        vec!["--unknown".into(), "value".into()],
        vec![
            "--source-db".into(),
            "a".into(),
            "--source-db".into(),
            "b".into(),
        ],
        vec!["--source-db".into(), "a".into()],
        vec![
            "--source-db".into(),
            "a".into(),
            "--output-dir".into(),
            "b".into(),
            "--profile".into(),
            "WORLD_DATA".into(),
            "--producer-revision".into(),
            "0".repeat(40),
            "--resume".into(),
        ],
    ];
    for args in cases {
        assert_eq!(
            parse_cli(&args).expect_err("invalid CLI").code(),
            "ARGUMENT_ERROR"
        );
    }
    assert!(parse_cli(&["--help".into()]).expect("help parse").is_none());
}

#[test]
fn binary_help_is_a_stable_non_json_help_path() {
    let binary = std::env::var("CARGO_BIN_EXE_bundle-export")
        .expect("Cargo must provide the exporter binary for integration tests");
    let output = Command::new(binary)
        .arg("--help")
        .output_bounded()
        .expect("run exporter help");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("bundle-export --source-db"));
    assert!(output.stderr.is_empty());
}

#[test]
fn legacy_schema_is_rejected_before_bundle_publication() {
    let temp = TempDir::new("legacy");
    let source = temp.join("legacy.sqlite");
    let output = temp.join("bundle");
    drop(Runtime::create(&source, 0).expect("legacy fixture"));
    let error = export(options(&source, &output)).expect_err("legacy schema must reject");
    assert_eq!(error.code(), "UNSUPPORTED_SCHEMA_VERSION");
    assert!(!output.exists());
}

#[test]
fn wp4a_schema_is_rejected_before_bundle_publication() {
    let temp = TempDir::new("wp4a-schema");
    let source = temp.join("open.sqlite");
    let output = temp.join("bundle");
    let connection = Connection::open(&source).expect("open WP4A fixture");
    connection
        .execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);\
             INSERT INTO meta (key, value) VALUES ('schema_version', 'r1.open/1.0');",
        )
        .expect("write WP4A schema tag");
    expect_export_error(&source, &output, "UNSUPPORTED_SCHEMA_VERSION");
}

#[test]
fn unknown_schema_and_critical_table_are_rejected_before_publication() {
    let temp = TempDir::new("unknown-meta");
    let source = temp.join("world.sqlite");
    let output = temp.join("unknown-meta-bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    mutate_db(
        &source,
        "INSERT INTO meta (key, value) VALUES (?1, ?2)",
        &["unknown_critical_schema", "future/9.9"],
    );
    expect_export_error(&source, &output, "UNKNOWN_CRITICAL_SECTION");

    let source = temp.join("unknown-table.sqlite");
    let output = temp.join("unknown-table-bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    Connection::open(&source)
        .expect("open fixture")
        .execute("CREATE TABLE unexpected_critical (id TEXT)", [])
        .expect("inject unknown table");
    expect_export_error(&source, &output, "UNKNOWN_CRITICAL_SECTION");
}

#[test]
fn child_and_nonpublished_root_branches_are_rejected() {
    let temp = TempDir::new("branch-profile-oracle");
    for (label, field, value, expected) in [
        (
            "child",
            "parent_branch_id",
            json!("parent-branch"),
            "UNSUPPORTED_BRANCH_PROFILE",
        ),
        ("staged", "status", json!("STAGED"), "BRANCH_NOT_PUBLISHED"),
    ] {
        let source_name = format!("{label}.sqlite");
        let output_name = format!("{label}-bundle");
        let source = temp.join(&source_name);
        let output = temp.join(&output_name);
        drop(
            Runtime::create_administration_scenario(&source, 0, MockScenario::default())
                .expect("fixture"),
        );
        let connection = Connection::open(&source).expect("open fixture");
        let raw: String = connection
            .query_row(
                "SELECT json FROM branch_registry WHERE branch_id = 'branch-baseline'",
                [],
                |row| row.get(0),
            )
            .expect("branch row");
        let mut branch: Value = serde_json::from_str(&raw).expect("branch json");
        branch[field] = value;
        connection
            .execute(
                "UPDATE branch_registry SET json = ?1 WHERE branch_id = 'branch-baseline'",
                params![serde_json::to_string(&branch).expect("branch serialize")],
            )
            .expect("mutate branch");
        expect_export_error(&source, &output, expected);
    }
}

#[test]
fn registry_identity_mismatch_and_missing_root_are_rejected() {
    let temp = TempDir::new("registry-oracle");
    let source = temp.join("world.sqlite");
    let registry = temp.join("world.wp3c-registry.sqlite");
    let output = temp.join("mismatch-bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    let connection = Connection::open(&registry).expect("open registry");
    let raw: String = connection
        .query_row(
            "SELECT json FROM registry_branches WHERE branch_id = 'branch-baseline'",
            [],
            |row| row.get(0),
        )
        .expect("registry branch row");
    let mut branch: Value = serde_json::from_str(&raw).expect("registry branch json");
    branch["world_id"] = json!("other-world");
    connection
        .execute(
            "UPDATE registry_branches SET world_id = ?1, json = ?2 WHERE branch_id = 'branch-baseline'",
            params![
                "other-world",
                serde_json::to_string(&branch).expect("registry branch serialize")
            ],
        )
        .expect("mutate registry identity");
    expect_export_error(&source, &output, "SOURCE_REGISTRY_INCONSISTENT");

    let source = temp.join("missing-root.sqlite");
    let registry = temp.join("missing-root.wp3c-registry.sqlite");
    let output = temp.join("missing-root-bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    Connection::open(&registry)
        .expect("open registry")
        .execute(
            "DELETE FROM registry_branches WHERE branch_id = 'branch-baseline'",
            [],
        )
        .expect("remove registry root");
    expect_export_error(&source, &output, "SOURCE_REGISTRY_INCONSISTENT");
}

#[test]
fn bad_event_hash_is_rejected_as_history_invalid() {
    let temp = TempDir::new("bad-event-hash");
    let source = eventful_source(&temp, "world.sqlite");
    let output = temp.join("bundle");
    mutate_db(
        &source,
        "UPDATE events SET post_hash = ?1 WHERE seq = '1'",
        &["sha256:tampered"],
    );
    expect_export_error(&source, &output, "HISTORY_INVALID");
}

#[test]
fn dangling_checkpoint_reference_is_reference_closure_failure() {
    let temp = TempDir::new("dangling-checkpoint-reference");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    let connection = Connection::open(&source).expect("open fixture");
    let state: Value = connection
        .query_row("SELECT json FROM projection WHERE id = 0", [], |row| {
            row.get::<_, String>(0)
        })
        .map(|text| serde_json::from_str(&text).expect("projection json"))
        .expect("projection row");
    let mut semantic = state.clone();
    semantic["world_identity"]
        .as_object_mut()
        .expect("identity")
        .remove("branch_id");
    let checkpoint = json!({
        "checkpoint_id": "dangling-checkpoint",
        "world_id": state["world_identity"]["world_id"],
        "branch_id": state["world_identity"]["branch_id"],
        "head_seq": 0,
        "sim_time_ms": 0,
        "history_hash": "sha256:missing-history",
        "semantic_hash": canonical_digest(&semantic).expect("semantic digest"),
        "source_state_digest": canonical_digest(&state).expect("state digest"),
        "control_digest": "sha256:control",
        "pending_digest": "sha256:pending",
        "protocol_version": "wp3c.protocol/0.1",
        "status": "SEALED",
        "state_snapshot": state,
        "config_snapshot": null
    });
    connection
        .execute(
            "INSERT INTO checkpoints (id, json) VALUES (?1, ?2)",
            params![
                "dangling-checkpoint",
                serde_json::to_string(&checkpoint).expect("checkpoint serialize")
            ],
        )
        .expect("insert dangling checkpoint");
    expect_export_error(&source, &output, "REFERENCE_CLOSURE_FAILED");
}

#[test]
fn absolute_resource_path_is_rejected_before_bundle_publication() {
    let temp = TempDir::new("unsafe-resource-path");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    set_resource_manifest(
        &source,
        json!({
            "unsafe-resource": {
                "resource_id": "unsafe-resource",
                "kind": "file",
                "path_scope": "C:\\outside\\secret",
                "license_status": "unknown"
            }
        }),
    );
    expect_export_error(&source, &output, "UNSAFE_PATH");
}

#[test]
fn wal_header_version_two_is_rejected_before_sqlite_open() {
    let temp = TempDir::new("wal-header");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    let mut bytes = fs::read(&source).expect("read SQLite header");
    assert!(bytes.len() > 19, "SQLite header");
    bytes[18] = 2;
    bytes[19] = 2;
    fs::write(&source, bytes).expect("tamper SQLite header");
    expect_export_error(&source, &output, "SOURCE_FILE_FAMILY_UNCERTAIN");
}

#[test]
fn wal_sidecar_is_rejected_before_read_only_open() {
    let temp = TempDir::new("wal-sidecar");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    let before = digest(&source);
    fs::write(source.with_file_name("world.sqlite-wal"), b"hot").expect("sidecar");
    let error = export(options(&source, &output)).expect_err("hot sidecar must reject");
    assert_eq!(error.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
    assert_eq!(digest(&source), before);
    assert!(!output.exists());
}

#[test]
fn running_source_is_rejected_without_output() {
    let temp = TempDir::new("running");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    let mut runtime =
        Runtime::create_administration_scenario(&source, 0, MockScenario::default()).expect("wp3c fixture");
    runtime.run().expect("run source");
    drop(runtime);
    let error = export(options(&source, &output)).expect_err("running source must reject");
    assert_eq!(error.code(), "SOURCE_NOT_PAUSED");
    assert!(!output.exists());
}

#[test]
fn valid_root_publishes_ten_sections_and_content_addressed_objects() {
    let temp = TempDir::new("positive");
    let source = temp.join("world.sqlite");
    let registry = temp.join("world.wp3c-registry.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    let before_source = digest(&source);
    let before_registry = digest(&registry);
    let report = export(options(&source, &output)).expect("publish bundle");
    assert_eq!(report.section_count, 10);
    assert!(report.object_count > 0);
    assert_eq!(report.data_portability, "NOT_FULL_PORTABLE");
    assert_eq!(report.resource_closure_status, "UNRESOLVED");
    assert_eq!(report.publication_durability, "ATOMIC_RENAME_ONLY");
    assert!(output.join("manifest.json").is_file());
    for name in [
        "01_identity",
        "02_history",
        "03_lineage",
        "04_minds",
        "05_mind_jobs",
        "06_observations",
        "07_scheduler",
        "08_resources",
        "09_recovery",
        "10_integrity",
    ] {
        assert!(output.join(format!("sections/{name}.json")).is_file());
    }
    assert_eq!(digest(&source), before_source);
    assert_eq!(digest(&registry), before_registry);
    assert!(!output.join("world.sqlite").exists());
    assert!(!output.join("world.wp3c-registry.sqlite").exists());
}

#[test]
fn absent_registry_is_recorded_without_creating_one() {
    let temp = TempDir::new("absent-registry");
    let source = temp.join("world.sqlite");
    let registry = temp.join("world.wp3c-registry.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    fs::remove_file(&registry).expect("remove registry");
    let report = export(options(&source, &output)).expect("publish without registry");
    assert_eq!(report.section_count, 10);
    assert!(!registry.exists());
    let manifest: Value =
        serde_json::from_slice(&fs::read(output.join("manifest.json")).expect("manifest"))
            .expect("manifest json");
    assert!(manifest["manifest_core"]["source"]["source_registry_sha256"].is_null());
    assert_eq!(
        manifest["manifest_core"]["versions"]["registry_version"],
        "ABSENT_ROOT_REGISTRY"
    );
}

#[test]
fn empty_resource_manifest_is_a_portable_candidate() {
    let temp = TempDir::new("empty-resources");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    clear_resource_manifest(&source);
    let report = export(options(&source, &output)).expect("publish empty resource manifest");
    assert_eq!(report.data_portability, "DATA_PORTABLE_CANDIDATE");
    assert_eq!(report.resource_closure_status, "EMPTY_CLOSED");
}

#[test]
fn scheduled_wp3c_state_closes_and_exports_without_runtime_writes() {
    let temp = TempDir::new("scheduled");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    let scenario = MockScenario {
        tasks: vec![MockTaskSpec {
            task_id: "bundle-task".into(),
            owner_id: "npc-a".into(),
            goal_id: None,
            due_sim_time_ms: 0,
            decision_barrier_time_ms: Some(0),
            dependency_ids: Vec::new(),
            global_unknown: false,
            entity_ids: vec!["npc-a".into()],
            resource_ids: vec!["key-unique".into()],
            location_ids: vec!["hall".into()],
            effect: MockEffect::Marker {
                text: "bundle marker".into(),
            },
        }],
        ..MockScenario::default()
    };
    drop(
        Runtime::create_administration_scenario(&source, 0, scenario)
            .expect("scheduled fixture"),
    );
    let report = export(options(&source, &output)).expect("publish scheduled fixture");
    assert_eq!(report.section_count, 10);
    assert!(report.object_count > 10);
}

#[test]
fn paused_wp3c_history_with_an_event_exports_and_preserves_history_refs() {
    let temp = TempDir::new("event-history");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    let scenario = MockScenario {
        tasks: vec![MockTaskSpec {
            task_id: "event-task".into(),
            owner_id: "npc-a".into(),
            goal_id: None,
            due_sim_time_ms: 0,
            decision_barrier_time_ms: Some(0),
            dependency_ids: Vec::new(),
            global_unknown: false,
            entity_ids: vec!["npc-a".into()],
            resource_ids: vec!["key-unique".into()],
            location_ids: vec!["hall".into()],
            effect: MockEffect::ClaimItem {
                item_id: "key-unique".into(),
            },
        }],
        key_on_hall_floor: true,
        ..MockScenario::default()
    };
    let mut runtime = Runtime::create_administration_scenario(&source, 0, scenario).expect("fixture");
    let binding = runtime.run().expect("run");
    runtime.seal_frontier(&binding, 0).expect("seal frontier");
    runtime
        .return_mock(
            &binding,
            "event-task",
            MockEffect::ClaimItem {
                item_id: "key-unique".into(),
            },
        )
        .expect("return mock");
    for _ in 0..4 {
        if runtime.status().expect("status").run_state != "RUNNING" {
            break;
        }
        let _ = runtime.tick(&binding).expect("tick");
    }
    if runtime.status().expect("status").run_state == "RUNNING" {
        runtime.pause("user").expect("pause");
    }
    drop(runtime);
    let report = export(options(&source, &output)).expect("publish event history");
    assert_eq!(report.section_count, 10);
    let history: Value = serde_json::from_slice(
        &fs::read(output.join("sections/02_history.json")).expect("history section"),
    )
    .expect("history json");
    assert!(!history["events"].as_array().expect("events").is_empty());
}

#[test]
fn manifest_and_emitted_digests_are_independently_recomputable() {
    let temp = TempDir::new("digests");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    let report = export(options(&source, &output)).expect("publish bundle");
    let manifest: Value =
        serde_json::from_slice(&fs::read(output.join("manifest.json")).expect("manifest"))
            .expect("manifest json");
    assert_eq!(
        canonical_digest(&manifest["manifest_core"]).expect("root digest"),
        report.root_digest
    );
    assert_eq!(manifest["root_digest"], report.root_digest);
    for descriptor in manifest["manifest_core"]["sections"]
        .as_array()
        .expect("sections")
    {
        let path = descriptor["path"].as_str().expect("section path");
        let bytes = fs::read(output.join(path)).expect("section bytes");
        assert_eq!(bytes.len().to_string(), descriptor["byte_length"]);
        assert_eq!(
            format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes))),
            descriptor["digest"]
        );
    }
    for entry in fs::read_dir(output.join("objects/sha256")).expect("objects") {
        let entry = entry.expect("object entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        assert_eq!(name.len(), 64);
        assert_eq!(
            format!(
                "{:x}",
                base16ct::HexDisplay(&Sha256::digest(
                    fs::read(entry.path()).expect("object bytes")
                ))
            ),
            name
        );
    }
}

#[test]
fn binary_success_and_failure_envelopes_have_exact_fields() {
    let temp = TempDir::new("binary-envelopes");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    let binary = std::env::var("CARGO_BIN_EXE_bundle-export").expect("exporter binary");
    let success = Command::new(&binary)
        .args([
            "--source-db",
            source.to_str().expect("source path"),
            "--output-dir",
            output.to_str().expect("output path"),
            "--profile",
            "WORLD_DATA",
            "--producer-revision",
            "0123456789abcdef0123456789abcdef01234567",
        ])
        .output_bounded()
        .expect("run exporter");
    assert!(success.status.success());
    assert!(success.stderr.is_empty());
    let success_json: Value = serde_json::from_slice(&success.stdout).expect("success json");
    let success_keys = success_json
        .as_object()
        .expect("success object")
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    assert_eq!(
        success_keys,
        BTreeSet::from([
            "code".to_owned(),
            "data_portability".to_owned(),
            "object_count".to_owned(),
            "process_resumability".to_owned(),
            "publication_durability".to_owned(),
            "resource_closure_status".to_owned(),
            "root_digest".to_owned(),
            "section_count".to_owned(),
            "snapshot_id".to_owned(),
            "writer_ownership".to_owned(),
        ])
    );

    let failure = Command::new(&binary)
        .args(["--source-db", "only-source"])
        .output_bounded()
        .expect("run invalid exporter");
    assert_eq!(failure.status.code(), Some(2));
    assert!(failure.stdout.is_empty());
    let failure_json: Value = serde_json::from_slice(&failure.stderr).expect("failure json");
    assert_eq!(
        failure_json
            .as_object()
            .expect("failure object")
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["code".to_owned()])
    );
    assert_eq!(failure_json["code"], "ARGUMENT_ERROR");
}

#[test]
fn config_credentials_fail_closed_before_bundle_write() {
    let temp = TempDir::new("config-secret");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    let config = json!({
        "config_scope": "world:world-r1-baseline:branch:branch-baseline",
        "revision": 0,
        "parent_revision": 0,
        "canonical_digest": "digest",
        "allowed_keys": [],
        "changed_by": "administrator",
        "recorded_wall_time": "test",
        "credential_ref_only": false,
        "values": {"provider_ref": "ref:model"}
    });
    let connection = Connection::open(&source).expect("open fixture");
    connection
        .execute(
            "INSERT INTO config_revisions (id, json) VALUES (0, ?1)",
            params![serde_json::to_string(&config).expect("config json")],
        )
        .expect("insert config");
    let error = export(options(&source, &output)).expect_err("credentials must reject");
    assert_eq!(error.code(), "SECRET_OR_CREDENTIAL_VALUE_DETECTED");
    assert!(!output.exists());
}

#[test]
fn injected_object_write_failure_never_publishes_final_directory() {
    let temp = TempDir::new("partial-failure");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    let binary = std::env::var("CARGO_BIN_EXE_bundle-export").expect("exporter binary");
    let result = Command::new(binary)
        .env("WP5B2A_FAIL_AFTER_OBJECTS", "1")
        .args([
            "--source-db",
            source.to_str().expect("source path"),
            "--output-dir",
            output.to_str().expect("output path"),
            "--profile",
            "WORLD_DATA",
            "--producer-revision",
            "0123456789abcdef0123456789abcdef01234567",
        ])
        .output_bounded()
        .expect("run exporter");
    assert_eq!(result.status.code(), Some(1));
    assert!(!output.exists());
}

#[test]
fn existing_output_is_not_overwritten() {
    let temp = TempDir::new("existing-output");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    fs::create_dir(&output).expect("existing output");
    fs::write(output.join("sentinel"), b"keep").expect("sentinel");
    let error = export(options(&source, &output)).expect_err("existing output must reject");
    assert_eq!(error.code(), "OUTPUT_ALREADY_EXISTS");
    assert_eq!(
        fs::read(output.join("sentinel")).expect("sentinel"),
        b"keep"
    );
}

#[test]
fn restricted_objects_keep_private_values_without_leaking_them_to_sections() {
    let temp = TempDir::new("privacy");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    export(options(&source, &output)).expect("publish bundle");
    for path in [
        output.join("manifest.json"),
        output.join("sections/01_identity.json"),
        output.join("sections/02_history.json"),
        output.join("sections/03_lineage.json"),
        output.join("sections/04_minds.json"),
        output.join("sections/05_mind_jobs.json"),
        output.join("sections/06_observations.json"),
        output.join("sections/07_scheduler.json"),
        output.join("sections/08_resources.json"),
        output.join("sections/09_recovery.json"),
        output.join("sections/10_integrity.json"),
    ] {
        let text = String::from_utf8(fs::read(path).expect("bundle file")).expect("utf8");
        assert!(!text.contains("S-DEMO-7Q"));
        assert!(!text.contains(source.to_string_lossy().as_ref()));
    }
    let has_private_object = fs::read_dir(output.join("objects/sha256"))
        .expect("objects")
        .map(|entry| fs::read(entry.expect("entry").path()).expect("object"))
        .any(|bytes| String::from_utf8_lossy(&bytes).contains("S-DEMO-7Q"));
    assert!(has_private_object);
}

#[test]
fn branch_objects_are_sanitized_and_raw_digests_are_provenance_only() {
    let temp = TempDir::new("branch-object-privacy");
    let source = temp.join("world.sqlite");
    let registry = temp.join("world.wp3c-registry.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );

    let main_raw = Connection::open(&source)
        .expect("open source")
        .query_row(
            "SELECT json FROM branch_registry WHERE branch_id = 'branch-baseline'",
            [],
            |row| row.get::<_, String>(0),
        )
        .expect("main branch row")
        .into_bytes();
    let registry_raw = Connection::open(&registry)
        .expect("open registry")
        .query_row(
            "SELECT json FROM registry_branches WHERE branch_id = 'branch-baseline'",
            [],
            |row| row.get::<_, String>(0),
        )
        .expect("registry branch row")
        .into_bytes();
    assert!(String::from_utf8_lossy(&main_raw).contains("branch_path"));
    assert!(String::from_utf8_lossy(&registry_raw).contains("branch_path"));

    export(options(&source, &output)).expect("publish bundle");
    let forbidden = [
        source.to_string_lossy().into_owned(),
        source.to_string_lossy().replace('\\', "/"),
        registry.to_string_lossy().into_owned(),
        registry.to_string_lossy().replace('\\', "/"),
    ];
    for path in bundle_files(&output) {
        let bytes = fs::read(&path).expect("bundle file");
        let value: Value = serde_json::from_slice(&bytes).expect("bundle JSON");
        assert_no_branch_path_key(&value, &path);
        let text = String::from_utf8_lossy(&bytes);
        for forbidden in &forbidden {
            assert!(!text.contains(forbidden), "source path leaked in {path:?}");
        }
    }

    let lineage = bundle_json(&output.join("sections/03_lineage.json"));
    assert_eq!(
        lineage["source_raw_sha256"],
        format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&main_raw))
        )
    );
    assert_eq!(lineage["source_raw_retained"], false);
    assert_eq!(lineage["transform"], "branch_path_to_logical_ref");
    let (main_object_bytes, main_object) = bundle_object(&output, &lineage["main_branch_object"]);
    assert_eq!(main_object, lineage["main_branch"]);
    assert_ne!(main_object_bytes, main_raw);

    let external = &lineage["external_registry"];
    assert_eq!(
        external["source_raw_sha256"],
        format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&registry_raw))
        )
    );
    assert_eq!(external["source_raw_retained"], false);
    assert_eq!(external["transform"], "branch_path_to_logical_ref");
    let (registry_object_bytes, registry_object) =
        bundle_object(&output, &external["branch_object"]);
    assert_eq!(registry_object, external["branch"]);
    assert_ne!(registry_object_bytes, registry_raw);
}

#[test]
fn sections_four_through_nine_use_disk_resolvable_typed_references() {
    let temp = TempDir::new("typed-references");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    export(options(&source, &output)).expect("publish bundle");

    let section_names = [
        "04_minds",
        "05_mind_jobs",
        "06_observations",
        "07_scheduler",
        "08_resources",
        "09_recovery",
    ];
    let mut sections = BTreeSet::new();
    for section_name in section_names {
        let section = bundle_json(&output.join(format!("sections/{section_name}.json")));
        assert_reference_contract(&output, section_name, &section);
        sections.insert(section_name);
    }
    assert_eq!(sections.len(), 6);

    let scheduler = bundle_json(&output.join("sections/07_scheduler.json"));
    let (_, control) = bundle_object(&output, &scheduler["control_object"]);
    for field in [
        "attempts",
        "mind_attempts",
        "mind_rejection_counts",
        "next_mind_attempt_seq",
        "run_epoch",
    ] {
        assert!(
            control.get(field).is_some(),
            "control field {field} must be present"
        );
    }

    let mut wrong_pointer = scheduler.clone();
    let entry = wrong_pointer["references"]
        .as_array_mut()
        .expect("references")
        .iter_mut()
        .find(|entry| entry["field"] == "control_attempts")
        .expect("control attempts reference");
    entry["pointer"] = Value::String("/control/attempts".into());
    expect_reference_contract_rejection(&output, "07_scheduler", wrong_pointer);

    let minds = bundle_json(&output.join("sections/04_minds.json"));
    let mut wrong_source = minds.clone();
    let entry = wrong_source["references"]
        .as_array_mut()
        .expect("references")
        .iter_mut()
        .find(|entry| entry["field"] == "memories")
        .expect("memories reference");
    entry["source"] = Value::String("control".into());
    expect_reference_contract_rejection(&output, "04_minds", wrong_source);

    let mut forged_optional = scheduler.clone();
    let entry = forged_optional["references"]
        .as_array_mut()
        .expect("references")
        .iter_mut()
        .find(|entry| entry["field"] == "scheduled_tasks")
        .expect("scheduled tasks reference");
    entry["presence"] = Value::String("ABSENT_OPTIONAL".into());
    entry["pointer"] = Value::Null;
    entry["default_semantics"] = Value::String("EMPTY_MAP".into());
    expect_reference_contract_rejection(&output, "07_scheduler", forged_optional);

    let mut illegal_missing = bundle_json(&output.join("sections/05_mind_jobs.json"));
    illegal_missing["references"]
        .as_array_mut()
        .expect("references")
        .retain(|entry| entry["field"] != "mind_obligations");
    expect_reference_contract_rejection(&output, "05_mind_jobs", illegal_missing);
}

#[test]
fn repeated_export_of_frozen_source_is_byte_identical() {
    let temp = TempDir::new("repeat");
    let source = temp.join("world.sqlite");
    let first = temp.join("bundle-a");
    let second = temp.join("bundle-b");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    let first_report = export(options(&source, &first)).expect("first export");
    let second_report = export(options(&source, &second)).expect("second export");
    assert_eq!(first_report, second_report);
    for name in [
        "manifest.json",
        "sections/01_identity.json",
        "sections/02_history.json",
        "sections/03_lineage.json",
        "sections/04_minds.json",
        "sections/05_mind_jobs.json",
        "sections/06_observations.json",
        "sections/07_scheduler.json",
        "sections/08_resources.json",
        "sections/09_recovery.json",
        "sections/10_integrity.json",
    ] {
        assert_eq!(
            fs::read(first.join(name)).expect("first file"),
            fs::read(second.join(name)).expect("second file"),
            "{name}"
        );
    }
    let first_objects = fs::read_dir(first.join("objects/sha256"))
        .expect("first objects")
        .map(|entry| entry.expect("first entry").file_name())
        .collect::<BTreeSet<_>>();
    let second_objects = fs::read_dir(second.join("objects/sha256"))
        .expect("second objects")
        .map(|entry| entry.expect("second entry").file_name())
        .collect::<BTreeSet<_>>();
    assert_eq!(first_objects, second_objects);
}

#[test]
fn producer_revision_records_the_real_build_head() {
    let temp = TempDir::new("producer-revision");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    let revision = current_build_head();
    let mut export_options = options(&source, &output);
    export_options.producer_revision = revision.clone();
    export(export_options).expect("publish bundle");
    let manifest = bundle_json(&output.join("manifest.json"));
    assert_eq!(
        manifest["manifest_core"]["source"]["producer_revision"],
        revision
    );
}

#[test]
fn dynamic_file_family_snapshot_covers_main_registry_and_sidecars() {
    let temp = TempDir::new("file-family-snapshot");
    let source = temp.join("world.sqlite");
    let registry = temp.join("world.wp3c-registry.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("fixture"),
    );
    let before_main = file_family_snapshot(&source);
    let before_registry = file_family_snapshot(&registry);
    export(options(&source, &output)).expect("publish bundle");
    assert_eq!(file_family_snapshot(&source), before_main);
    assert_eq!(file_family_snapshot(&registry), before_registry);
    assert!(
        before_main
            .iter()
            .skip(1)
            .chain(before_registry.iter().skip(1))
            .all(|(_, exists, _, _)| !exists),
        "dynamic export must not create source sidecars"
    );
}

#[test]
fn source_file_family_change_is_rejected_before_atomic_rename() {
    for (label, mutate_registry) in [("main", false), ("registry", true)] {
        let temp = TempDir::new(&format!("file-family-change-{label}"));
        let source = temp.join("world.sqlite");
        let registry = temp.join("world.wp3c-registry.sqlite");
        let output_name = format!("bundle-{label}");
        let output = temp.join(&output_name);
        drop(
            Runtime::create_administration_scenario(&source, 0, MockScenario::default())
                .expect("fixture"),
        );
        let target = if mutate_registry { &registry } else { &source };
        let before = fs::read(target).expect("read family target");
        let (result, mutated) = run_export_with_file_family_mutation(&source, &output, target);
        assert!(mutated, "stage watcher must mutate {label} family");
        assert_eq!(result.status.code(), Some(1));
        let failure: Value = serde_json::from_slice(&result.stderr).expect("failure json");
        assert_eq!(failure["code"], "SOURCE_FILE_FAMILY_CHANGED");
        assert!(!output.exists(), "changed source must not publish output");
        assert_ne!(
            fs::read(target).expect("read mutated family target"),
            before
        );
    }
}

#[test]
fn branch_operations_are_unknown_critical_and_provenance_is_unsupported_profile() {
    for (label, table, expected) in [
        (
            "branch-operation",
            "branch_operations",
            "UNKNOWN_CRITICAL_SECTION",
        ),
        (
            "branch-provenance",
            "branch_provenance",
            "UNSUPPORTED_BRANCH_PROFILE",
        ),
    ] {
        let temp = TempDir::new(label);
        let source = temp.join("world.sqlite");
        let output = temp.join("bundle");
        drop(
            Runtime::create_administration_scenario(&source, 0, MockScenario::default())
                .expect("wp3c fixture"),
        );
        let sql = format!("INSERT INTO {table} (id, json) VALUES (?1, ?2)");
        let connection = Connection::open(&source).expect("open fixture");
        connection
            .execute(
                &sql,
                params![if table == "branch_provenance" { 0 } else { 1 }, "{}"],
            )
            .expect("inject lineage row");
        let error = export(options(&source, &output)).expect_err("lineage must reject");
        assert_eq!(error.code(), expected);
        assert!(!output.exists());
    }
}

#[test]
fn mirror_mismatch_is_classified_before_runtime_load() {
    let temp = TempDir::new("mirror-mismatch");
    let source = temp.join("world.sqlite");
    let output = temp.join("bundle");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    mutate_db(
        &source,
        "INSERT INTO tasks (id, json) VALUES (?1, ?2)",
        &["unexpected-task", "{}"],
    );
    let error = export(options(&source, &output)).expect_err("mirror must reject");
    assert_eq!(error.code(), "MIRROR_MISMATCH");
    assert!(!output.exists());
}

#[test]
#[ignore = "evidence-only sample generation"]
fn generate_sample_bundle_for_independent_verifier_when_requested() {
    let Some(target) = std::env::var_os("WP5B2A_SAMPLE_BUNDLE_DIR") else {
        return;
    };
    let target = PathBuf::from(target);
    assert!(!target.exists(), "sample bundle target must be new");
    let temp = TempDir::new("sample-bundle");
    let source = temp.join("world.sqlite");
    drop(
        Runtime::create_administration_scenario(&source, 0, MockScenario::default())
            .expect("wp3c fixture"),
    );
    println!("sample_source={}", source.display());
    let binary = std::env::var("CARGO_BIN_EXE_bundle-export").expect("exporter binary");
    let revision = current_build_head();
    let result = Command::new(binary)
        .args([
            "--source-db",
            source.to_str().expect("source path"),
            "--output-dir",
            target.to_str().expect("sample path"),
            "--profile",
            "WORLD_DATA",
            "--producer-revision",
        ])
        .arg(&revision)
        .output_bounded()
        .expect("run exporter binary");
    assert!(result.status.success(), "export failed: {result:?}");
    assert!(
        result.stderr.is_empty(),
        "export stderr: {:?}",
        result.stderr
    );
    assert!(target.join("manifest.json").is_file());
    assert!(target.join("sections/10_integrity.json").is_file());
    let manifest = bundle_json(&target.join("manifest.json"));
    assert_eq!(
        manifest["manifest_core"]["source"]["producer_revision"],
        revision
    );
}
