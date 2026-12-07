#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::ManagedChild as Child;

use realworld::{
    AUTHORITY_REGISTRY_VERSION, Action, ActionIntent, ActionStep, AuthContext, AuthorityBootstrap,
    AuthorityKey, AuthorityRegistry, BranchRewriteSpec, DecisionOpportunitySpec,
    DestinationBootstrap, DestinationOffer, FaultPoint, FencePurpose, MockEffect, MockScenario,
    PauseAck, Runtime, TransferBinding, TransferEvidence, TransitionRequest,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "realworld-wp5b4b-{label}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("temporary root");
        Self { path }
    }

    fn world(&self, label: &str) -> PathBuf {
        self.path.join(format!("{label}.sqlite"))
    }

    fn authority_root(&self) -> PathBuf {
        self.path.join("authority")
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct ManagedFixture {
    _root: TempRoot,
    world: PathBuf,
    registry: AuthorityRegistry,
}

fn managed_fixture(label: &str) -> ManagedFixture {
    let root = TempRoot::new(label);
    let world = root.world(label);
    let runtime = Runtime::create_administration_scenario(&world, 17, MockScenario::default())
        .expect("create world fixture");
    let state = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("read world identity");
    let world_id = state["world_identity"]["world_id"]
        .as_str()
        .expect("world id")
        .to_owned();
    let branch_id = state["world_identity"]["branch_id"]
        .as_str()
        .expect("branch id")
        .to_owned();
    drop(runtime);

    let key =
        AuthorityKey::new("device-wp5b4b", world_id, branch_id).expect("canonical authority key");
    let registry = AuthorityRegistry::initialize_new_world(
        root.authority_root(),
        key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("authority registry");
    let connection = Connection::open(&world).expect("marker connection");
    let key_digest = key.key_digest();
    for (name, value) in [
        ("authority_contract_version", "wp5b3b/managed"),
        ("authority_key_digest", key_digest.as_str()),
    ] {
        connection
            .execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![name, value],
            )
            .expect("managed marker");
    }
    drop(connection);

    ManagedFixture {
        _root: root,
        world,
        registry,
    }
}

fn assert_code<T: std::fmt::Debug>(result: realworld::Result<T>, expected: &str) {
    let error = result.expect_err("expected stable error");
    assert_eq!(error.code(), expected);
}

fn wait_for_file_with_timeout(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.is_file() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {}", path.display());
}

fn wait_for_file(path: &Path) {
    wait_for_file_with_timeout(path, Duration::from_secs(8));
}

fn file_appeared_within(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.is_file() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

fn child_value(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("missing child environment variable {name}"))
}

fn child_path(name: &str) -> PathBuf {
    PathBuf::from(child_value(name))
}

fn child_key() -> AuthorityKey {
    AuthorityKey::new(
        child_value("WP5B4B_CHILD_DEVICE"),
        child_value("WP5B4B_CHILD_WORLD_ID"),
        child_value("WP5B4B_CHILD_BRANCH_ID"),
    )
    .expect("child authority key")
}

fn child_registry() -> AuthorityRegistry {
    AuthorityRegistry::open_existing(&child_path("WP5B4B_CHILD_AUTHORITY_ROOT"), child_key())
        .expect("child registry")
}

fn child_runtime() -> Runtime {
    Runtime::open_managed(&child_path("WP5B4B_CHILD_WORLD"), child_registry())
        .expect("child managed runtime")
}

fn child_signal(name: &str, value: &[u8]) {
    fs::write(child_path(name), value).expect("child signal");
}

fn child_wait(name: &str) {
    wait_for_file(&child_path(name));
}

fn child_result(value: &str) {
    child_signal("WP5B4B_CHILD_RESULT", value.as_bytes());
}

fn spawn_managed_child(
    fixture: &ManagedFixture,
    test_name: &str,
    variables: &[(&str, String)],
) -> Child {
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .env("WP5B4B_CHILD_WORLD", &fixture.world)
        .env(
            "WP5B4B_CHILD_AUTHORITY_ROOT",
            fixture._root.authority_root(),
        )
        .env(
            "WP5B4B_CHILD_DEVICE",
            fixture.registry.key().device_instance_id(),
        )
        .env("WP5B4B_CHILD_WORLD_ID", fixture.registry.key().world_id())
        .env("WP5B4B_CHILD_BRANCH_ID", fixture.registry.key().branch_id());
    for (name, value) in variables {
        command.env(name, value);
    }
    Child::spawn(&mut command).expect("spawn managed child")
}

fn finish_child(child: Child) -> Output {
    let output = child.wait_with_output().expect("wait for child");
    eprintln!(
        "managed-child exit={:?} stdout={:?} stderr={:?}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    output
}

fn signal_paths(root: &Path, label: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    (
        root.join(format!("{label}-opened")),
        root.join(format!("{label}-arm")),
        root.join(format!("{label}-signal")),
        root.join(format!("{label}-release")),
    )
}

fn sqlite_sibling(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("SQLite filename");
    path.with_file_name(format!("{name}{suffix}"))
}

#[cfg(feature = "fault-injection")]
fn hook_variables(
    case: &str,
    hook: &str,
    opened: &Path,
    arm: &Path,
    signal: &Path,
    release: &Path,
    result: &Path,
) -> Vec<(&'static str, String)> {
    vec![
        ("WP5B4B_CHILD_MODE", "managed-hook".into()),
        ("WP5B4B_CHILD_CASE", case.into()),
        ("WP5B4B_MANAGED_TEST_HOOK", hook.into()),
        ("WP5B4B_MANAGED_TEST_OPENED", opened.display().to_string()),
        ("WP5B4B_MANAGED_TEST_ARM", arm.display().to_string()),
        ("WP5B4B_MANAGED_TEST_SIGNAL", signal.display().to_string()),
        ("WP5B4B_MANAGED_TEST_RELEASE", release.display().to_string()),
        ("WP5B4B_CHILD_RESULT", result.display().to_string()),
    ]
}

fn copy_fixture_evidence(label: &str, files: &[(&str, &Path)]) {
    let Some(root) = env::var_os("WP5B4B_EVIDENCE_FIXTURES") else {
        return;
    };
    let destination = PathBuf::from(root).join(label);
    fs::create_dir_all(&destination).expect("fixture evidence root");
    let mut report = String::new();
    for (name, path) in files {
        if !path.is_file() {
            continue;
        }
        let bytes = fs::read(path).expect("fixture bytes");
        fs::copy(path, destination.join(name)).expect("fixture copy");
        report.push_str(&format!(
            "file={name} bytes={} sha256={:x} header100={}\n",
            bytes.len(),
            base16ct::HexDisplay(&Sha256::digest(&bytes)),
            bytes
                .iter()
                .take(100)
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ));
    }
    fs::write(destination.join("REPORT.txt"), report).expect("fixture report");
}

#[cfg(feature = "fault-injection")]
fn control_json(path: &Path) -> String {
    Connection::open(path)
        .expect("control connection")
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("control JSON")
}

#[cfg(feature = "fault-injection")]
fn event_count_matching(path: &Path, needle: &str) -> i64 {
    Connection::open(path)
        .expect("event connection")
        .query_row(
            "SELECT COUNT(*) FROM events WHERE json LIKE ?1",
            params![format!("%{needle}%")],
            |row| row.get(0),
        )
        .expect("event count")
}

#[cfg(feature = "fault-injection")]
fn workflow_count_matching(path: &Path, needle: &str) -> i64 {
    Connection::open(path)
        .expect("workflow connection")
        .query_row(
            "SELECT COUNT(*) FROM action_workflows WHERE json LIKE ?1",
            params![format!("%{needle}%")],
            |row| row.get(0),
        )
        .expect("workflow count")
}

fn directory_snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(root)
        .expect("directory snapshot")
        .filter_map(|entry| {
            let entry = entry.expect("directory entry");
            let file_type = entry.file_type().expect("directory file type");
            file_type.is_file().then(|| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    std::fs::read(entry.path()).expect("file bytes"),
                )
            })
        })
        .collect()
}

fn update_control_field(path: &Path, field: &str, value: Value) {
    let connection = Connection::open(path).expect("control connection");
    let serialized: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("control row");
    let mut control: Value = serde_json::from_str(&serialized).expect("control JSON");
    control[field] = value;
    connection
        .execute(
            "UPDATE control SET json=?1 WHERE id=0",
            params![serde_json::to_string(&control).expect("control JSON")],
        )
        .expect("update control");
}

fn transition_source_to_sealing(fixture: &ManagedFixture) {
    let offer = prepare_source_sealing_transition(fixture);
    transition_source_with_offer(fixture, offer);
}

fn prepare_source_sealing_transition(fixture: &ManagedFixture) -> DestinationOffer {
    let destination_key = AuthorityKey::new(
        "device-wp5b4b-target",
        fixture.registry.key().world_id().to_owned(),
        fixture.registry.key().branch_id().to_owned(),
    )
    .expect("destination key");
    let destination = AuthorityRegistry::initialize_destination(
        fixture.registry.root(),
        destination_key,
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let offer = DestinationOffer::new(
        "transfer-wp5b4b",
        fixture.registry.key().device_instance_id(),
        "device-wp5b4b-target",
        "offer-wp5b4b",
        fixture.registry.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("destination offer");
    destination
        .create_destination_offer(
            &TransitionRequest::new("destination-offered", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist destination offer");
    offer
}

fn transition_source_with_offer(fixture: &ManagedFixture, offer: DestinationOffer) {
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        1,
        1,
    )
    .expect("transfer binding");
    fixture
        .registry
        .transition_source_with_offer(
            &TransitionRequest::new_with_binding(
                "source-sealing",
                1,
                0,
                binding,
                json!({"reason":"wp5b4b test"}),
            )
            .expect("sealing request")
            .with_evidence(TransferEvidence::DestinationOffer(offer))
            .expect("sealing evidence"),
        )
        .expect("transition to sealing");
}

fn action_intent(intent_id: &str) -> ActionIntent {
    ActionIntent::with_id(
        intent_id,
        vec![ActionStep {
            step_id: "wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )
    .expect("action intent")
}

#[cfg(feature = "fault-injection")]
#[test]
fn child_managed_hook_writer() {
    if env::var("WP5B4B_CHILD_MODE").ok().as_deref() != Some("managed-hook") {
        return;
    }
    let mut runtime = child_runtime();
    let case = child_value("WP5B4B_CHILD_CASE");
    let binding = if matches!(case.as_str(), "crash-before" | "crash-after") {
        let binding = runtime.run().expect("crash fixture run");
        // The crash cases arm the commit hook only after this signal.  Keeping
        // the signal after the setup run prevents the same hook from pausing
        // the setup commit when the parent arms the fixture concurrently.
        child_signal("WP5B4B_MANAGED_TEST_OPENED", b"opened");
        Some(binding)
    } else {
        child_signal("WP5B4B_MANAGED_TEST_OPENED", b"opened");
        None
    };
    child_wait("WP5B4B_MANAGED_TEST_ARM");
    match case.as_str() {
        "transition-hold" => {
            runtime.run().expect("transition writer run");
            child_result("OK");
        }
        "n15" => {
            let result = runtime.run();
            let error = result.expect_err("N15 hook must fail before world BEGIN");
            assert_eq!(error.code(), "INJECTED_FAULT");
            child_result(error.code());
        }
        "crash-before" | "crash-after" => {
            let result = runtime.submit_action(
                &AuthContext::Player,
                binding.as_ref().expect("crash binding"),
                action_intent(if case == "crash-before" {
                    "wp5b4b-crash-before-commit"
                } else {
                    "wp5b4b-crash-after-commit"
                }),
            );
            child_result(
                result
                    .map(|_| "UNEXPECTED_RETURN".to_owned())
                    .unwrap_or_else(|error| error.code().to_owned())
                    .as_str(),
            );
        }
        other => panic!("unknown managed hook child case {other}"),
    }
}

#[test]
fn child_managed_default_hook_probe() {
    if env::var("WP5B4B_CHILD_MODE").ok().as_deref() != Some("default-hook-probe") {
        return;
    }
    let mut runtime = child_runtime();
    child_signal("WP5B4B_MANAGED_TEST_OPENED", b"opened");
    runtime.run().expect("default-feature managed run");
    child_result("OK");
}

#[cfg(feature = "fault-injection")]
#[test]
fn child_managed_open_contender() {
    if env::var("WP5B4B_CHILD_MODE").ok().as_deref() != Some("managed-open-contender") {
        return;
    }
    child_signal("WP5B4B_MANAGED_TEST_ATTEMPT", b"attempted");
    let result = Runtime::open_managed(&child_path("WP5B4B_CHILD_WORLD"), child_registry())
        .map(|_| "OK".to_owned())
        .unwrap_or_else(|error| error.code().to_owned());
    child_result(&result);
    child_signal("WP5B4B_MANAGED_TEST_COMPLETED", b"completed");
}

#[test]
fn child_managed_overlap_writer() {
    if env::var("WP5B4B_CHILD_MODE").ok().as_deref() != Some("managed-overlap") {
        return;
    }
    let mut runtime = child_runtime();
    child_signal("WP5B4B_MANAGED_TEST_OPENED", b"opened");
    child_wait("WP5B4B_MANAGED_TEST_START");
    let binding = runtime.run().expect("overlap run");
    child_signal("WP5B4B_MANAGED_TEST_PREPARED", b"prepared");
    child_wait("WP5B4B_MANAGED_TEST_ARM");
    runtime
        .submit_action(
            &AuthContext::Player,
            &binding,
            action_intent(&child_value("WP5B4B_CHILD_INTENT")),
        )
        .expect("overlap action");
    child_result("OK");
}

#[cfg(feature = "fault-injection")]
#[test]
fn child_managed_transition() {
    if env::var("WP5B4B_CHILD_MODE").ok().as_deref() != Some("managed-transition") {
        return;
    }
    let registry = child_registry();
    let offer: DestinationOffer =
        serde_json::from_str(&child_value("WP5B4B_CHILD_OFFER")).expect("destination offer");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        1,
        1,
    )
    .expect("transition binding");
    let control = registry.read_control().expect("source control");
    let request = TransitionRequest::new_with_binding(
        "source-sealing-child",
        control.writer_generation,
        control.revision,
        binding,
        json!({"reason":"wp5b4b managed transition ordering"}),
    )
    .expect("transition request")
    .with_evidence(TransferEvidence::DestinationOffer(offer))
    .expect("transition evidence");
    child_signal("WP5B4B_MANAGED_TEST_ATTEMPT", b"attempted");
    registry
        .transition_source_with_offer(&request)
        .expect("real transition after managed world commit");
    child_result("OK");
    child_signal("WP5B4B_MANAGED_TEST_COMPLETED", b"completed");
}

#[test]
fn child_registry_hot_journal() {
    if env::var("WP5B4B_CHILD_MODE").ok().as_deref() != Some("registry-hot-journal") {
        return;
    }
    let registry = child_registry();
    let connection = Connection::open(registry.path()).expect("registry connection");
    let serialized: String = connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("registry control");
    connection
        .execute_batch("PRAGMA cache_size = 8")
        .expect("small registry page cache");
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("registry begin");
    connection
        .execute(
            "UPDATE writer_control SET json=?1 WHERE id=0",
            params![format!(
                r#"{{"fault_injection_padding":"{}"}}"#,
                "x".repeat(8 * 1024 * 1024)
            )],
        )
        .expect("registry uncommitted update");
    connection
        .execute(
            "UPDATE writer_control SET json=?1 WHERE id=0",
            params![serialized],
        )
        .expect("restore registry control");
    let journal = registry.path().with_file_name(format!(
        "{}-journal",
        registry
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .expect("registry filename")
    ));
    let deadline = Instant::now() + Duration::from_secs(8);
    let magic = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
    loop {
        let bytes = fs::read(&journal).unwrap_or_default();
        if bytes.len() > 512
            && bytes.starts_with(&magic)
            && bytes[8..16].iter().any(|byte| *byte != 0)
        {
            child_signal("WP5B4B_MANAGED_TEST_SIGNAL", b"sqlite-hot-journal-ready");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "SQLite did not generate a valid registry hot journal"
        );
        thread::sleep(Duration::from_millis(10));
    }
    loop {
        thread::sleep(Duration::from_secs(1));
    }
}

#[test]
fn managed_open_is_the_only_writable_path_for_marked_worlds() {
    let fixture = managed_fixture("open-boundary");
    assert_code(Runtime::open(&fixture.world), "AUTHORITY_REQUIRED");

    let runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    assert_eq!(runtime.status().expect("managed status").run_epoch, 1);
    assert_eq!(
        fixture
            .registry
            .read_control()
            .expect("authority control")
            .writer_generation,
        1
    );
}

#[cfg(any(not(feature = "fault-injection"), not(debug_assertions)))]
#[test]
fn managed_test_hooks_are_noop_when_not_debug_build() {
    let fixture = managed_fixture("default-hook-noop");
    let (opened, arm, signal, release) = signal_paths(&fixture._root.path, "default-hook");
    let result = fixture._root.path.join("default-hook-result");
    fs::write(&arm, b"arm").expect("arm default-hook probe");
    let child = spawn_managed_child(
        &fixture,
        "child_managed_default_hook_probe",
        &[
            ("WP5B4B_CHILD_MODE", "default-hook-probe".into()),
            ("WP5B4B_MANAGED_TEST_OPENED", opened.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_HOOK",
                "after-authorize-before-world-begin".into(),
            ),
            ("WP5B4B_MANAGED_TEST_ARM", arm.display().to_string()),
            ("WP5B4B_MANAGED_TEST_SIGNAL", signal.display().to_string()),
            ("WP5B4B_MANAGED_TEST_RELEASE", release.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_FAIL",
                "after-authorize-before-world-begin".into(),
            ),
            ("WP5B4B_MANAGED_TEST_FORCE_HOT_JOURNAL", "1".into()),
            ("WP5B4B_CHILD_RESULT", result.display().to_string()),
        ],
    );
    if !file_appeared_within(&result, Duration::from_secs(3)) {
        let mut child = child;
        let _ = child.kill();
        let output = finish_child(child);
        panic!(
            "default-feature hook probe stalled: status={:?}",
            output.status
        );
    }
    let output = finish_child(child);
    assert!(output.status.success(), "default-feature hook probe failed");
    assert_eq!(
        fs::read_to_string(&result).expect("default-hook result"),
        "OK"
    );
    assert!(!signal.exists(), "default build executed managed test hook");
    eprintln!("H01 status=PASS non-debug managed hooks are no-op");
}

#[test]
fn representative_managed_writes_release_the_shared_fence() {
    let fixture = managed_fixture("writer-gate");
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    let binding = runtime.run().expect("managed run");
    assert_eq!(binding.writer_generation, 1);
    let pause = runtime.pause("user").expect("managed pause");
    assert_eq!(pause.run_epoch, 2);
    drop(runtime);

    let fence = fixture
        .registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("fence must be released after world commit");
    fence.release().expect("release probe fence");
}

#[test]
fn managed_rewrite_history_is_rejected_before_side_effects() {
    let fixture = managed_fixture("rewrite-boundary");
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    let before = runtime.status().expect("status before rewrite");
    let spec = BranchRewriteSpec {
        checkpoint_id: "missing-checkpoint".into(),
        new_branch_id: "branch-wp5b4b-rewrite".into(),
        operation_id: "wp5b4b-rewrite".into(),
        reason: "managed rewrite must be unsupported".into(),
        replacement_effect: None,
    };
    assert_code(
        runtime.rewrite_history(
            &AuthContext::Administrator,
            &PauseAck {
                head_seq: 0,
                sim_time_ms: 0,
                run_epoch: before.run_epoch,
            },
            spec,
        ),
        "AUTHORITY_OPERATION_UNSUPPORTED",
    );
    assert_eq!(
        runtime.status().expect("status after rewrite").run_epoch,
        before.run_epoch
    );
    assert!(
        !fixture
            .world
            .with_file_name("open-boundary.stage.unexpected.sqlite")
            .exists()
    );
}

#[test]
fn authority_registry_preflight_rejects_wal_and_unsafe_sidecars() {
    let wal = managed_fixture("registry-wal");
    let connection = Connection::open(wal.registry.path()).expect("registry WAL connection");
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .expect("enable registry WAL");
    drop(connection);
    assert_code(
        AuthorityRegistry::open_existing(wal.registry.root(), wal.registry.key().clone()),
        "CORRUPT_STATE",
    );

    let sidecar = managed_fixture("registry-sidecar");
    let wal_path = sidecar.registry.path().with_file_name(format!(
        "{}-wal",
        sidecar
            .registry
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .expect("registry filename")
    ));
    std::fs::write(&wal_path, b"unsafe sidecar").expect("write WAL sidecar");
    assert_code(
        AuthorityRegistry::open_existing(sidecar.registry.root(), sidecar.registry.key().clone()),
        "CORRUPT_STATE",
    );

    let journal = managed_fixture("registry-journal");
    let journal_path = journal.registry.path().with_file_name(format!(
        "{}-journal",
        journal
            .registry
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .expect("registry filename")
    ));
    std::fs::write(&journal_path, []).expect("write rollback journal");
    AuthorityRegistry::open_existing(journal.registry.root(), journal.registry.key().clone())
        .expect("regular rollback journal is allowed");
}

#[test]
fn managed_read_only_open_does_not_change_world_or_authority() {
    let fixture = managed_fixture("readonly");
    let world_before = std::fs::read(&fixture.world).expect("world before");
    let registry_before = std::fs::read(fixture.registry.path()).expect("registry before");
    let control_before = fixture.registry.read_control().expect("control before");
    let readonly = Runtime::open_read_only(&fixture.world).expect("read-only managed open");
    drop(readonly);
    assert_eq!(
        world_before,
        std::fs::read(&fixture.world).expect("world after")
    );
    assert_eq!(
        registry_before,
        std::fs::read(fixture.registry.path()).expect("registry after")
    );
    assert_eq!(
        control_before,
        fixture.registry.read_control().expect("control after")
    );
}

#[test]
fn managed_marker_validation_fails_closed_with_stable_error_codes() {
    let fixture = managed_fixture("marker-errors");
    let world_before = std::fs::read(&fixture.world).expect("world before");
    let connection = Connection::open(&fixture.world).expect("marker connection");
    connection
        .execute(
            "DELETE FROM meta WHERE key IN ('authority_contract_version', 'authority_key_digest')",
            [],
        )
        .expect("remove markers");
    drop(connection);
    assert_code(
        Runtime::open_managed(&fixture.world, fixture.registry.clone()),
        "AUTHORITY_REQUIRED",
    );

    let connection = Connection::open(&fixture.world).expect("marker connection");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('authority_contract_version', 'wp5b3b/managed')",
            [],
        )
        .expect("partial marker");
    drop(connection);
    assert_code(
        Runtime::open_managed(&fixture.world, fixture.registry.clone()),
        "AUTHORITY_MISMATCH",
    );
    let after_partial_marker = std::fs::read(&fixture.world).expect("partial marker world");
    assert_ne!(world_before, after_partial_marker);
    assert_eq!(
        after_partial_marker,
        std::fs::read(&fixture.world).expect("world after rejection")
    );
}

#[test]
fn managed_open_denies_registry_before_world_file_io() {
    let fixture = managed_fixture("managed-authority-denial");
    transition_source_to_sealing(&fixture);
    let world_before = fs::read(&fixture.world).expect("world before authority denial");
    let registry_before = fs::read(fixture.registry.path()).expect("registry before denial");
    let journal = sqlite_sibling(&fixture.world, "-journal");
    fs::write(&journal, b"sentinel-journal").expect("world journal sentinel");
    let journal_before = fs::read(&journal).expect("journal before authority denial");

    assert_code(
        Runtime::open_managed(&fixture.world, fixture.registry.clone()),
        "REGISTRY_STATE",
    );
    assert_eq!(
        world_before,
        fs::read(&fixture.world).expect("world after denial")
    );
    assert_eq!(
        registry_before,
        fs::read(fixture.registry.path()).expect("registry after denial")
    );
    assert_eq!(
        journal_before,
        fs::read(&journal).expect("journal after denial")
    );
    eprintln!("DD01/N-Auth status=PASS registry denial precedes world file-family IO");
}

#[test]
fn managed_mutable_preflight_rejects_wal_shm_and_missing_main() {
    for suffix in ["-wal", "-shm"] {
        let fixture = managed_fixture(&format!("managed-preflight-{suffix}"));
        let sidecar = sqlite_sibling(&fixture.world, suffix);
        let world_before = fs::read(&fixture.world).expect("world before sidecar");
        let registry_before = fs::read(fixture.registry.path()).expect("registry before sidecar");
        fs::write(&sidecar, b"unsafe-sidecar").expect("sidecar sentinel");
        assert_code(
            Runtime::open_managed(&fixture.world, fixture.registry.clone()),
            "SOURCE_FILE_FAMILY_UNCERTAIN",
        );
        assert_eq!(
            world_before,
            fs::read(&fixture.world).expect("world after sidecar")
        );
        assert_eq!(
            registry_before,
            fs::read(fixture.registry.path()).expect("registry after sidecar")
        );
        assert_eq!(
            fs::read(&sidecar).expect("sidecar after"),
            b"unsafe-sidecar"
        );
        let fence = fixture
            .registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .expect("sidecar rejection releases fence");
        fence.release().expect("release sidecar probe fence");
    }

    let missing = managed_fixture("managed-preflight-missing");
    fs::remove_file(&missing.world).expect("remove temporary managed world");
    assert_code(
        Runtime::open_managed(&missing.world, missing.registry.clone()),
        "STORAGE_ERROR",
    );
    assert!(!missing.world.exists());
    assert!(
        missing
            .registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .and_then(|fence| fence.release())
            .is_ok(),
        "missing-world rejection releases fence"
    );
    eprintln!("DD01/N-World status=PASS WAL/SHM/missing-main fail closed");
}

#[test]
fn managed_old_handle_rejects_after_registry_enters_sealing() {
    let fixture = managed_fixture("old-handle");
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    let before = directory_snapshot(fixture._root.path.as_path());
    transition_source_to_sealing(&fixture);
    assert_code(runtime.run(), "REGISTRY_STATE");
    assert_eq!(before, directory_snapshot(fixture._root.path.as_path()));
}

#[test]
fn managed_world_generation_and_writer_state_are_revalidated_inside_transaction() {
    let generation = managed_fixture("generation-mismatch");
    let mut runtime = Runtime::open_managed(&generation.world, generation.registry.clone())
        .expect("managed open");
    update_control_field(&generation.world, "writer_generation", json!("2"));
    assert_code(runtime.run(), "STALE_EPOCH");
    drop(runtime);

    let writer_state = managed_fixture("writer-state-mismatch");
    let mut runtime = Runtime::open_managed(&writer_state.world, writer_state.registry.clone())
        .expect("managed open");
    update_control_field(&writer_state.world, "writer_state", json!("INACTIVE"));
    assert_code(runtime.run(), "WRITER_NOT_ACTIVE");
}

#[test]
fn managed_failed_action_rolls_back_world_and_releases_authority() {
    let fixture = managed_fixture("rollback");
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    let binding = runtime.run().expect("run");
    let before = directory_snapshot(fixture._root.path.as_path());
    runtime.set_fault(Some(FaultPoint::AfterEvent));
    let failed = runtime.submit_action(
        &AuthContext::Player,
        &binding,
        ActionIntent::with_id(
            "managed-rollback-action",
            vec![ActionStep {
                step_id: "wait".into(),
                depends_on: Vec::new(),
                action: Action::wait(1),
            }],
        )
        .expect("action intent"),
    );
    assert_code(failed, "INJECTED_FAULT");
    assert_eq!(before, directory_snapshot(fixture._root.path.as_path()));
    let fence = fixture
        .registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("rollback releases fence");
    fence.release().expect("release probe fence");
}

#[test]
fn managed_mock_action_and_summary_groups_use_the_shared_gate() {
    let fixture = managed_fixture("writer-groups");
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    let binding = runtime.run().expect("run");

    runtime
        .create_decision_opportunity(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            DecisionOpportunitySpec {
                opportunity_id: "managed-opportunity".into(),
                owner_id: "npc-a".into(),
                goal_id: "goal-npc-a".into(),
                due_sim_time_ms: 0,
                reason: "managed writer gate".into(),
                trigger_refs: vec!["genesis-01".into()],
                effect: MockEffect::Communicate {
                    recipient_id: "npc-d".into(),
                    channel: "whisper".into(),
                    payload: "managed".into(),
                },
                entity_ids: vec!["npc-a".into(), "npc-d".into()],
                resource_ids: Vec::new(),
                location_ids: vec!["hall".into()],
            },
        )
        .expect("managed mock writer");
    runtime
        .submit_action(
            &AuthContext::Player,
            &binding,
            ActionIntent::with_id(
                "managed-action",
                vec![ActionStep {
                    step_id: "wait".into(),
                    depends_on: Vec::new(),
                    action: Action::wait(1),
                }],
            )
            .expect("action intent"),
        )
        .expect("managed action writer");
    runtime
        .submit_summary(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            realworld::SummaryInput {
                summary_id: "managed-summary".into(),
                text: "managed summary".into(),
                evidence_receipts: vec!["receipt-a-secret".into()],
                source_mode: "observation".into(),
                supersedes: Vec::new(),
                revokes: Vec::new(),
            },
        )
        .expect("managed summary writer");
    let fence = fixture
        .registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("all writer groups release fence");
    fence.release().expect("release probe fence");
}

#[cfg(feature = "fault-injection")]
#[test]
fn managed_same_key_processes_progress_and_serialize() {
    let fixture = managed_fixture("managed-multiprocess");
    let start = fixture._root.path.join("managed-overlap-start");
    let opened_a = fixture._root.path.join("managed-overlap-a-opened");
    let opened_b = fixture._root.path.join("managed-overlap-b-opened");
    let prepared_a = fixture._root.path.join("managed-overlap-a-prepared");
    let prepared_b = fixture._root.path.join("managed-overlap-b-prepared");
    let arm_a = fixture._root.path.join("managed-overlap-a-arm");
    let arm_b = fixture._root.path.join("managed-overlap-b-arm");
    let signal_a = fixture._root.path.join("managed-overlap-a-signal");
    let signal_b = fixture._root.path.join("managed-overlap-b-signal");
    let release_a = fixture._root.path.join("managed-overlap-a-release");
    let release_b = fixture._root.path.join("managed-overlap-b-release");
    let result_a = fixture._root.path.join("managed-overlap-a-result");
    let result_b = fixture._root.path.join("managed-overlap-b-result");
    let intent_a = "wp5b4b-overlap-action-a";
    let intent_b = "wp5b4b-overlap-action-b";
    let child_a = spawn_managed_child(
        &fixture,
        "child_managed_overlap_writer",
        &[
            ("WP5B4B_CHILD_MODE", "managed-overlap".into()),
            ("WP5B4B_CHILD_INTENT", intent_a.into()),
            ("WP5B4B_MANAGED_TEST_OPENED", opened_a.display().to_string()),
            ("WP5B4B_MANAGED_TEST_START", start.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_PREPARED",
                prepared_a.display().to_string(),
            ),
            ("WP5B4B_MANAGED_TEST_ARM", arm_a.display().to_string()),
            ("WP5B4B_MANAGED_TEST_HOOK", "before-world-commit".into()),
            ("WP5B4B_MANAGED_TEST_SIGNAL", signal_a.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_RELEASE",
                release_a.display().to_string(),
            ),
            ("WP5B4B_CHILD_RESULT", result_a.display().to_string()),
        ],
    );
    let child_b = spawn_managed_child(
        &fixture,
        "child_managed_overlap_writer",
        &[
            ("WP5B4B_CHILD_MODE", "managed-overlap".into()),
            ("WP5B4B_CHILD_INTENT", intent_b.into()),
            ("WP5B4B_MANAGED_TEST_OPENED", opened_b.display().to_string()),
            ("WP5B4B_MANAGED_TEST_START", start.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_PREPARED",
                prepared_b.display().to_string(),
            ),
            ("WP5B4B_MANAGED_TEST_ARM", arm_b.display().to_string()),
            ("WP5B4B_MANAGED_TEST_HOOK", "before-world-commit".into()),
            ("WP5B4B_MANAGED_TEST_SIGNAL", signal_b.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_RELEASE",
                release_b.display().to_string(),
            ),
            ("WP5B4B_CHILD_RESULT", result_b.display().to_string()),
        ],
    );
    wait_for_file(&opened_a);
    wait_for_file(&opened_b);
    fs::write(&start, b"start").expect("release managed overlap writers");
    wait_for_file(&prepared_a);
    wait_for_file(&prepared_b);
    fs::write(&arm_a, b"arm").expect("arm overlap writer A");
    wait_for_file(&signal_a);
    fs::write(&arm_b, b"arm").expect("arm overlap writer B");
    assert!(
        !file_appeared_within(&signal_b, Duration::from_millis(250)),
        "overlap writer B reached its world transaction before writer A released"
    );
    fs::write(&release_a, b"release").expect("release overlap writer A");
    wait_for_file(&signal_b);
    fs::write(&release_b, b"release").expect("release overlap writer B");
    wait_for_file(&result_a);
    wait_for_file(&result_b);
    let output_a = finish_child(child_a);
    let output_b = finish_child(child_b);
    assert!(output_a.status.success(), "managed child A failed");
    assert!(output_b.status.success(), "managed child B failed");
    assert_eq!(fs::read_to_string(result_a).expect("child A result"), "OK");
    assert_eq!(fs::read_to_string(result_b).expect("child B result"), "OK");
    assert_eq!(workflow_count_matching(&fixture.world, intent_a), 1);
    assert_eq!(workflow_count_matching(&fixture.world, intent_b), 1);
    assert!(event_count_matching(&fixture.world, intent_a) >= 1);
    assert!(event_count_matching(&fixture.world, intent_b) >= 1);
    eprintln!(
        "P08 status=PASS same-key managed children blocked/committed distinct durable action IDs"
    );
}

#[cfg(feature = "fault-injection")]
#[test]
fn managed_transition_waits_for_real_world_transaction() {
    let fixture = managed_fixture("managed-transition-order");
    let offer = prepare_source_sealing_transition(&fixture);
    let offer_json = serde_json::to_string(&offer).expect("offer JSON");
    let (opened, arm, signal, release) = signal_paths(&fixture._root.path, "transition");
    let attempt = fixture._root.path.join("transition-attempt");
    let completed = fixture._root.path.join("transition-completed");
    let result = fixture._root.path.join("transition-result");
    let writer = spawn_managed_child(
        &fixture,
        "child_managed_hook_writer",
        &hook_variables(
            "transition-hold",
            "before-world-commit",
            &opened,
            &arm,
            &signal,
            &release,
            &result,
        ),
    );
    wait_for_file(&opened);
    fs::write(&arm, b"arm").expect("arm transition writer");
    wait_for_file(&signal);

    let transition = spawn_managed_child(
        &fixture,
        "child_managed_transition",
        &[
            ("WP5B4B_CHILD_MODE", "managed-transition".into()),
            ("WP5B4B_CHILD_OFFER", offer_json),
            ("WP5B4B_MANAGED_TEST_ATTEMPT", attempt.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_COMPLETED",
                completed.display().to_string(),
            ),
            (
                "WP5B4B_CHILD_RESULT",
                fixture
                    ._root
                    .path
                    .join("transition-child-result")
                    .display()
                    .to_string(),
            ),
        ],
    );
    wait_for_file(&attempt);
    assert!(
        !file_appeared_within(&completed, Duration::from_millis(250)),
        "real transition committed before managed world transaction ended"
    );
    fs::write(&release, b"release").expect("release managed world transaction");
    wait_for_file(&completed);
    let writer_output = finish_child(writer);
    let transition_output = finish_child(transition);
    assert!(
        writer_output.status.success(),
        "managed transition writer failed"
    );
    assert!(
        transition_output.status.success(),
        "real transition child failed"
    );
    assert_eq!(
        fs::read_to_string(&fixture._root.path.join("transition-child-result"))
            .expect("transition result"),
        "OK"
    );
    eprintln!("P09/D01/D02 status=PASS real transition completed after world commit");
}

#[cfg(feature = "fault-injection")]
#[test]
fn managed_open_contender_waits_for_live_writer_fence() {
    let fixture = managed_fixture("managed-open-contender");
    let (opened, arm, signal, release) = signal_paths(&fixture._root.path, "live-writer");
    let writer_result = fixture._root.path.join("live-writer-result");
    let attempt = fixture._root.path.join("contender-attempt");
    let completed = fixture._root.path.join("contender-completed");
    let contender_result = fixture._root.path.join("contender-result");
    let writer = spawn_managed_child(
        &fixture,
        "child_managed_hook_writer",
        &hook_variables(
            "transition-hold",
            "before-world-commit",
            &opened,
            &arm,
            &signal,
            &release,
            &writer_result,
        ),
    );
    wait_for_file(&opened);
    fs::write(&arm, b"arm").expect("arm live writer");
    wait_for_file(&signal);
    assert!(
        sqlite_sibling(&fixture.world, "-journal").is_file(),
        "live writer did not create a world journal"
    );

    let contender = spawn_managed_child(
        &fixture,
        "child_managed_open_contender",
        &[
            ("WP5B4B_CHILD_MODE", "managed-open-contender".into()),
            ("WP5B4B_MANAGED_TEST_ATTEMPT", attempt.display().to_string()),
            (
                "WP5B4B_MANAGED_TEST_COMPLETED",
                completed.display().to_string(),
            ),
            (
                "WP5B4B_CHILD_RESULT",
                contender_result.display().to_string(),
            ),
        ],
    );
    wait_for_file(&attempt);
    assert!(
        !file_appeared_within(&completed, Duration::from_millis(250)),
        "managed opener completed while the first writer held the live journal"
    );
    fs::write(&release, b"release").expect("release live writer");
    wait_for_file(&writer_result);
    wait_for_file(&completed);
    let writer_output = finish_child(writer);
    let contender_output = finish_child(contender);
    assert!(writer_output.status.success(), "live writer child failed");
    assert!(
        contender_output.status.success(),
        "managed opener contender failed"
    );
    assert_eq!(
        fs::read_to_string(&writer_result).expect("writer result"),
        "OK"
    );
    assert_eq!(
        fs::read_to_string(&contender_result).expect("contender result"),
        "OK"
    );
    eprintln!(
        "DD01/D04-B status=PASS contender waited for live writer fence before managed recovery"
    );
}

#[cfg(feature = "fault-injection")]
#[test]
fn managed_pre_world_begin_failure_releases_fence_without_mutation() {
    let fixture = managed_fixture("managed-pre-world-failure");
    let (opened, arm, signal, release) = signal_paths(&fixture._root.path, "pre-world");
    let result = fixture._root.path.join("pre-world-result");
    let before_registry = fs::read(fixture.registry.path()).expect("registry before");
    let mut variables = hook_variables(
        "n15",
        "after-authorize-before-world-begin",
        &opened,
        &arm,
        &signal,
        &release,
        &result,
    );
    variables.push((
        "WP5B4B_MANAGED_TEST_FAIL",
        "after-authorize-before-world-begin".into(),
    ));
    let child = spawn_managed_child(&fixture, "child_managed_hook_writer", &variables);
    wait_for_file(&opened);
    let before_world = fs::read(&fixture.world).expect("world after managed open");
    fs::write(&arm, b"arm").expect("arm pre-world failure");
    wait_for_file(&signal);
    let output = finish_child(child);
    assert!(output.status.success(), "N15 child failed");
    assert_eq!(
        fs::read_to_string(&result).expect("N15 result"),
        "INJECTED_FAULT"
    );
    assert_eq!(
        before_world,
        fs::read(&fixture.world).expect("world after N15")
    );
    assert_eq!(
        before_registry,
        fs::read(fixture.registry.path()).expect("registry after N15")
    );
    let fence = fixture
        .registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("N15 fence release");
    fence.release().expect("N15 fence release commit");
    eprintln!("N15 status=PASS failure after authorization released fence without mutation");
}

#[cfg(feature = "fault-injection")]
#[test]
fn managed_crash_before_commit_recovers_managed_world_after_sqlite_rollback() {
    let fixture = managed_fixture("managed-crash-before");
    let (opened, arm, signal, release) = signal_paths(&fixture._root.path, "crash-before");
    let result = fixture._root.path.join("crash-before-result");
    let journal = sqlite_sibling(&fixture.world, "-journal");
    let wal = sqlite_sibling(&fixture.world, "-wal");
    let shm = sqlite_sibling(&fixture.world, "-shm");
    let mut variables = hook_variables(
        "crash-before",
        "before-world-commit",
        &opened,
        &arm,
        &signal,
        &release,
        &result,
    );
    variables.push(("WP5B4B_MANAGED_TEST_FORCE_HOT_JOURNAL", "1".into()));
    let mut child = spawn_managed_child(&fixture, "child_managed_hook_writer", &variables);
    wait_for_file(&opened);
    // Capture the durable baseline while the child is alive but before its
    // crash transaction begins.  After child termination, filesystem-only
    // evidence and Runtime::open_managed must be the first world access.
    let baseline_control: Value =
        serde_json::from_str(&control_json(&fixture.world)).expect("baseline control");
    let baseline_events = event_count_matching(&fixture.world, "wp5b4b-crash-before-commit");
    let baseline_total_events = event_count_matching(&fixture.world, "");
    let baseline_head_seq = baseline_control["head_seq"]
        .as_str()
        .expect("baseline head seq")
        .parse::<u64>()
        .expect("baseline head seq number");
    let baseline_sim_time_ms = baseline_control["sim_time_ms"]
        .as_str()
        .expect("baseline sim time")
        .parse::<u64>()
        .expect("baseline sim time number");
    let baseline_epoch = baseline_control["run_epoch"]
        .as_str()
        .expect("baseline run epoch")
        .parse::<u64>()
        .expect("baseline run epoch number");
    fs::write(&arm, b"arm").expect("arm crash-before child");
    wait_for_file(&signal);
    assert!(
        journal.is_file(),
        "managed write did not create a hot world journal"
    );
    child.kill().expect("kill crash-before child");
    let output = finish_child(child);
    assert!(
        !output.status.success(),
        "crash-before child unexpectedly succeeded"
    );

    // Do not open/query the world here.  The post-kill oracle is deliberately
    // filesystem-only so the managed opener remains the first SQLite world
    // access capable of performing rollback recovery.
    let journal_bytes = fs::read(&journal).expect("post-kill journal bytes");
    let main_bytes = fs::read(&fixture.world).expect("post-kill world bytes");
    const HOT_JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
    assert!(
        journal_bytes.len() > 512,
        "post-kill journal must be larger than the SQLite hot-journal minimum"
    );
    assert_eq!(
        &journal_bytes[..8],
        HOT_JOURNAL_MAGIC.as_slice(),
        "post-kill journal must carry SQLite rollback magic"
    );
    assert!(
        journal_bytes[8..16].iter().any(|byte| *byte != 0),
        "post-kill journal header must be nonzero"
    );
    assert!(
        !wal.exists(),
        "post-kill world unexpectedly has a WAL sidecar"
    );
    assert!(
        !shm.exists(),
        "post-kill world unexpectedly has an SHM sidecar"
    );
    eprintln!(
        "D04-A-pre status=PASS child_exit={:?} journal_bytes={} journal_sha256={:x} header28={} main_sha256={:x} wal_exists={} shm_exists={}",
        output.status.code(),
        journal_bytes.len(),
        base16ct::HexDisplay(&Sha256::digest(&journal_bytes)),
        journal_bytes
            .iter()
            .take(28)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        base16ct::HexDisplay(&Sha256::digest(&main_bytes)),
        wal.exists(),
        shm.exists(),
    );
    copy_fixture_evidence(
        "d04-before-recovery",
        &[
            ("world.sqlite", &fixture.world),
            ("world.sqlite-journal", &journal),
        ],
    );
    let fence = fixture
        .registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("registry fence after crash");
    fence.release().expect("release post-crash fence");
    let mut reopened = Runtime::open_managed(&fixture.world, fixture.registry.clone())
        .expect("managed open performs trusted-local journal recovery");
    let recovered_status = reopened.status().expect("recovered status");
    assert_eq!(
        event_count_matching(&fixture.world, "wp5b4b-crash-before-commit"),
        baseline_events
    );
    assert_eq!(
        event_count_matching(&fixture.world, ""),
        baseline_total_events,
        "managed recovery changed committed event history"
    );
    assert_eq!(recovered_status.head_seq, baseline_head_seq);
    assert_eq!(recovered_status.sim_time_ms, baseline_sim_time_ms);
    assert_eq!(recovered_status.run_epoch, baseline_epoch + 1);
    assert_eq!(recovered_status.run_state, "PAUSED");
    assert!(!journal.exists(), "managed recovery left a world journal");
    copy_fixture_evidence(
        "d04-after-managed-recovery",
        &[("world-after-managed-recovery.sqlite", &fixture.world)],
    );
    let binding = reopened.run().expect("run after managed recovery");
    reopened
        .submit_action(
            &AuthContext::Player,
            &binding,
            action_intent("wp5b4b-crash-before-recovery-retry"),
        )
        .expect("authorized write after managed recovery");
    assert_eq!(
        event_count_matching(&fixture.world, "wp5b4b-crash-before-recovery-retry"),
        1
    );
    let fence = fixture
        .registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("managed recovery releases fence");
    fence.release().expect("release post-recovery probe fence");
    eprintln!(
        "D04 status=PASS managed open recovered journal, rolled back uncommitted action, epoch={} -> {}",
        baseline_epoch, recovered_status.run_epoch
    );
}

#[cfg(feature = "fault-injection")]
#[test]
fn managed_crash_after_commit_preserves_one_idempotent_effect() {
    let fixture = managed_fixture("managed-crash-after");
    let (opened, arm, signal, release) = signal_paths(&fixture._root.path, "crash-after");
    let result = fixture._root.path.join("crash-after-result");
    let intent_id = "wp5b4b-crash-after-commit";
    let mut child = spawn_managed_child(
        &fixture,
        "child_managed_hook_writer",
        &hook_variables(
            "crash-after",
            "after-world-commit-before-return",
            &opened,
            &arm,
            &signal,
            &release,
            &result,
        ),
    );
    wait_for_file(&opened);
    fs::write(&arm, b"arm").expect("arm crash-after child");
    wait_for_file(&signal);
    assert!(!sqlite_sibling(&fixture.world, "-journal").exists());
    assert_eq!(event_count_matching(&fixture.world, intent_id), 1);
    copy_fixture_evidence(
        "d05-after-world-commit-before-kill",
        &[("world.sqlite", &fixture.world)],
    );
    let _ = child.kill();
    let output = finish_child(child);
    assert!(
        !output.status.success(),
        "crash-after child unexpectedly succeeded"
    );
    let fence = fixture
        .registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("registry fence after post-commit crash");
    fence.release().expect("release post-commit fence");
    let mut reopened = Runtime::open_managed(&fixture.world, fixture.registry.clone())
        .expect("reopen after post-commit crash");
    let binding = reopened.run().expect("reopened run");
    reopened
        .submit_action(&AuthContext::Player, &binding, action_intent(intent_id))
        .expect("idempotent retry after post-commit crash");
    assert_eq!(event_count_matching(&fixture.world, intent_id), 1);
    copy_fixture_evidence(
        "d05-after-idempotent-retry",
        &[("world-after-retry.sqlite", &fixture.world)],
    );
    eprintln!("D05 status=PASS one durable effect and idempotent retry");
}

#[test]
fn authority_registry_sqlite_hot_journal_recovers() {
    let fixture = managed_fixture("registry-hot-journal");
    let journal = sqlite_sibling(fixture.registry.path(), "-journal");
    let before_control = fixture.registry.read_control().expect("control before");
    let before_bytes = fs::read(fixture.registry.path()).expect("registry bytes before");
    let signal = fixture._root.path.join("registry-hot-journal-signal");
    let mut child = spawn_managed_child(
        &fixture,
        "child_registry_hot_journal",
        &[
            ("WP5B4B_CHILD_MODE", "registry-hot-journal".into()),
            ("WP5B4B_MANAGED_TEST_SIGNAL", signal.display().to_string()),
        ],
    );
    if !file_appeared_within(&signal, Duration::from_secs(8)) {
        let _ = child.kill();
        let output = finish_child(child);
        panic!(
            "timed out waiting for hot-journal signal; status={:?}",
            output.status
        );
    }
    if !journal.is_file() {
        let _ = child.kill();
        let output = finish_child(child);
        panic!(
            "hot-journal child did not create journal; status={:?}",
            output.status
        );
    }
    child.kill().expect("kill P13 hot-journal child");
    let output = finish_child(child);
    assert!(
        !output.status.success(),
        "hot-journal child unexpectedly succeeded"
    );
    let journal_bytes = fs::read(&journal).expect("post-kill registry journal bytes");
    let magic = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
    assert!(journal_bytes.len() > 512);
    assert!(journal_bytes.starts_with(&magic));
    assert!(journal_bytes[8..16].iter().any(|byte| *byte != 0));
    assert!(!sqlite_sibling(fixture.registry.path(), "-wal").exists());
    assert!(!sqlite_sibling(fixture.registry.path(), "-shm").exists());
    eprintln!(
        "P13-A-pre status=PASS child_exit={:?} journal_bytes={} journal_sha256={:x} header28={}",
        output.status.code(),
        journal_bytes.len(),
        base16ct::HexDisplay(&Sha256::digest(&journal_bytes)),
        journal_bytes
            .iter()
            .take(28)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    copy_fixture_evidence(
        "p13-before-recovery",
        &[
            ("registry.sqlite", fixture.registry.path()),
            ("registry.sqlite-journal", &journal),
        ],
    );
    let reopened =
        AuthorityRegistry::open_existing(fixture.registry.root(), fixture.registry.key().clone())
            .expect("SQLite-generated hot journal recovery");
    assert_eq!(
        before_control,
        reopened.read_control().expect("control after")
    );
    assert_eq!(
        before_bytes,
        fs::read(fixture.registry.path()).expect("registry bytes after")
    );
    let journal_after_len = journal
        .metadata()
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    eprintln!(
        "P13 journal_after_exists={} journal_after_bytes={journal_after_len}",
        journal.exists()
    );
    assert_eq!(
        journal_after_len, 0,
        "registry hot journal remains nonempty after recovery"
    );
    copy_fixture_evidence(
        "p13-after-recovery",
        &[("registry-after-recovery.sqlite", fixture.registry.path())],
    );
    eprintln!("P13 status=PASS SQLite-generated registry hot journal recovered");
}
