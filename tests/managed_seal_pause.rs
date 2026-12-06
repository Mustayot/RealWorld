#[cfg(feature = "fault-injection")]
#[path = "support/managed_child.rs"]
mod managed_child;
#[cfg(feature = "fault-injection")]
use managed_child::ManagedChild as Child;

use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    AuthorityState, DestinationBootstrap, DestinationOffer, DestinationState, MockScenario,
    Runtime, TransferBinding, TransferEvidence, TransferPhase, TransitionRequest,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(feature = "fault-injection")]
use sha2::{Digest, Sha256};
#[cfg(feature = "fault-injection")]
use std::process::{Command, Output};
#[cfg(feature = "fault-injection")]
use std::{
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
        let path = env::temp_dir().join(format!(
            "realworld-wp5b4c1-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temporary root");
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
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Fixture {
    root: TempRoot,
    world: PathBuf,
    registry: AuthorityRegistry,
}

fn managed_fixture(label: &str) -> Fixture {
    let root = TempRoot::new(label);
    let world = root.world(label);
    let runtime = Runtime::create_administration_scenario(&world, 17, MockScenario::default())
        .expect("create managed world");
    let state = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("world identity");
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
        AuthorityKey::new("device-wp5b4c1", world_id, branch_id).expect("managed authority key");
    let registry = AuthorityRegistry::initialize_new_world(
        root.authority_root(),
        key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("authority registry");
    let connection = Connection::open(&world).expect("managed marker connection");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params!["authority_contract_version", "wp5b3b/managed"],
        )
        .expect("managed contract marker");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params!["authority_key_digest", key.key_digest()],
        )
        .expect("managed key marker");
    drop(connection);
    Fixture {
        root,
        world,
        registry,
    }
}

fn prepare_source_sealing_request(
    fixture: &Fixture,
    operation_id: &str,
) -> (DestinationOffer, TransitionRequest) {
    let destination_key = AuthorityKey::new(
        "device-wp5c1-target",
        fixture.registry.key().world_id().to_owned(),
        fixture.registry.key().branch_id().to_owned(),
    )
    .expect("destination key");
    let destination = AuthorityRegistry::initialize_destination(
        fixture.root.authority_root(),
        destination_key,
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let offer = DestinationOffer::new(
        format!("transfer-{operation_id}"),
        fixture.registry.key().device_instance_id(),
        "device-wp5c1-target",
        format!("offer-{operation_id}"),
        fixture.registry.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("destination offer");
    destination
        .create_destination_offer(
            &TransitionRequest::new(
                format!("destination-offer-{operation_id}"),
                1,
                0,
                json!({"reason":"wp5b4c1 test offer"}),
            )
            .expect("destination offer request")
            .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
            .expect("destination offer evidence"),
        )
        .expect("persist destination offer");
    let control = fixture.registry.read_control().expect("source control");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        control.writer_generation,
        offer.target_generation,
    )
    .expect("source binding");
    let request = TransitionRequest::new_with_binding(
        operation_id,
        control.writer_generation,
        control.revision,
        binding,
        json!({"reason":"wp5b4c1 source seal pause"}),
    )
    .expect("source sealing request")
    .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
    .expect("source sealing evidence");
    (offer, request)
}

fn transition_source_to_sealing(fixture: &Fixture, operation_id: &str) {
    let (_, request) = prepare_source_sealing_request(fixture, operation_id);
    fixture
        .registry
        .transition_source_with_offer(&request)
        .expect("source ACTIVE -> SEALING");
}

fn assert_source_sealing(fixture: &Fixture, operation_id: &str) {
    let control = fixture.registry.read_control().expect("registry control");
    assert_eq!(control.state, AuthorityState::Sealing);
    assert_eq!(control.destination_state, DestinationState::Empty);
    let operation = fixture
        .registry
        .read_operation(operation_id)
        .expect("source operation read")
        .expect("source operation");
    assert_eq!(operation.phase, TransferPhase::SourceSealing);
}

fn control_value(path: &Path) -> Value {
    let connection = Connection::open(path).expect("control connection");
    let serialized: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("control JSON");
    serde_json::from_str(&serialized).expect("control value")
}

fn control_u64(control: &Value, field: &str) -> u64 {
    control[field]
        .as_str()
        .unwrap_or_else(|| panic!("control field {field} is not a decimal string"))
        .parse()
        .expect("control counter")
}

fn event_count(path: &Path) -> i64 {
    Connection::open(path)
        .expect("event connection")
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .expect("event count")
}

#[cfg(feature = "fault-injection")]
fn sqlite_sibling(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("SQLite filename");
    path.with_file_name(format!("{name}{suffix}"))
}

fn assert_error<T: std::fmt::Debug>(result: realworld::Result<T>, expected: &str) {
    let error = result.expect_err("expected stable error");
    assert_eq!(error.code(), expected);
}

#[cfg(feature = "fault-injection")]
fn signal_paths(root: &Path, label: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
    (
        root.join(format!("{label}-opened")),
        root.join(format!("{label}-arm")),
        root.join(format!("{label}-signal")),
        root.join(format!("{label}-release")),
        root.join(format!("{label}-result")),
    )
}

#[cfg(feature = "fault-injection")]
fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if path.is_file() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {}", path.display());
}

#[cfg(feature = "fault-injection")]
fn spawn_child(
    fixture: &Fixture,
    mode: &str,
    operation_id: &str,
    hook: &str,
    opened: &Path,
    arm: &Path,
    signal: &Path,
    release: &Path,
    result: &Path,
    force_hot_journal: bool,
) -> Child {
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .arg("--exact")
        .arg("child_c1_managed_source_seal_pause")
        .arg("--nocapture")
        .env("WP5B4C1_CHILD_MODE", mode)
        .env("WP5B4C1_CHILD_WORLD", &fixture.world)
        .env(
            "WP5B4C1_CHILD_AUTHORITY_ROOT",
            fixture.root.authority_root(),
        )
        .env(
            "WP5B4C1_CHILD_DEVICE",
            fixture.registry.key().device_instance_id(),
        )
        .env("WP5B4C1_CHILD_WORLD_ID", fixture.registry.key().world_id())
        .env(
            "WP5B4C1_CHILD_BRANCH_ID",
            fixture.registry.key().branch_id(),
        )
        .env("WP5B4C1_CHILD_OPERATION", operation_id)
        .env("WP5B4B_MANAGED_TEST_HOOK", hook)
        .env("WP5B4B_MANAGED_TEST_OPENED", opened)
        .env("WP5B4B_MANAGED_TEST_ARM", arm)
        .env("WP5B4B_MANAGED_TEST_SIGNAL", signal)
        .env("WP5B4B_MANAGED_TEST_RELEASE", release)
        .env("WP5B4B_CHILD_RESULT", result);
    if force_hot_journal {
        command.env("WP5B4B_MANAGED_TEST_FORCE_HOT_JOURNAL", "1");
    }
    Child::spawn(&mut command).expect("spawn B4C1 child")
}

#[cfg(feature = "fault-injection")]
fn finish_child(child: Child) -> Output {
    let output = child.wait_with_output().expect("wait for B4C1 child");
    eprintln!(
        "B4C1 child exit={:?} stdout={:?} stderr={:?}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    output
}

#[cfg(feature = "fault-injection")]
fn copy_fixture(label: &str, files: &[(&str, &Path)]) {
    let Some(root) = env::var_os("WP5B4C1_EVIDENCE_FIXTURES") else {
        return;
    };
    let destination = PathBuf::from(root).join(label);
    fs::create_dir_all(&destination).expect("fixture destination");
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

#[test]
fn c1_01_valid_offer_enters_sealing_and_pauses_source() {
    let fixture = managed_fixture("c1-01");
    let operation_id = "source-seal-c1-01";
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    transition_source_to_sealing(&fixture, operation_id);
    assert_source_sealing(&fixture, operation_id);
    let before = control_value(&fixture.world);
    let ack = runtime
        .seal_pause_managed(operation_id)
        .expect("managed SealPause");
    assert_eq!(ack.run_epoch, control_u64(&before, "run_epoch") + 1);
    let after = control_value(&fixture.world);
    assert_eq!(after["run_state"], "PAUSED");
    assert_eq!(
        after["last_pause_reason"],
        format!("authority_seal:{operation_id}")
    );
    assert_eq!(
        control_u64(&after, "head_seq"),
        control_u64(&before, "head_seq")
    );
    assert_eq!(
        control_u64(&after, "sim_time_ms"),
        control_u64(&before, "sim_time_ms")
    );
    assert_source_sealing(&fixture, operation_id);
    eprintln!("C1-01/C1-14 status=PASS source remains SEALING and world is PAUSED");
}

#[test]
fn c1_03_stale_managed_handle_rejects_after_sealing() {
    let fixture = managed_fixture("c1-03");
    let operation_id = "source-seal-c1-03";
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    transition_source_to_sealing(&fixture, operation_id);
    let world_before = fs::read(&fixture.world).expect("world before stale write");
    assert_error(runtime.pause("user"), "REGISTRY_STATE");
    assert_eq!(
        world_before,
        fs::read(&fixture.world).expect("world after stale write")
    );
    assert_error(
        Runtime::open_managed(&fixture.world, fixture.registry.clone()),
        "REGISTRY_STATE",
    );
    eprintln!("C1-03 status=PASS stale ordinary handle denied after SEALING");
}

#[test]
fn c1_04_running_source_pause_preserves_world_history() {
    let fixture = managed_fixture("c1-04");
    let operation_id = "source-seal-c1-04";
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    runtime.run().expect("source running state");
    let before = control_value(&fixture.world);
    let events_before = event_count(&fixture.world);
    transition_source_to_sealing(&fixture, operation_id);
    runtime
        .seal_pause_managed(operation_id)
        .expect("running source seal pause");
    let after = control_value(&fixture.world);
    assert_eq!(after["run_state"], "PAUSED");
    assert_eq!(
        control_u64(&after, "run_epoch"),
        control_u64(&before, "run_epoch") + 1
    );
    assert_eq!(
        control_u64(&after, "head_seq"),
        control_u64(&before, "head_seq")
    );
    assert_eq!(
        control_u64(&after, "sim_time_ms"),
        control_u64(&before, "sim_time_ms")
    );
    assert_eq!(event_count(&fixture.world), events_before);
    eprintln!("C1-04 status=PASS RUNNING source paused with one epoch increment");
}

#[test]
fn c1_05_paused_source_still_increments_transfer_epoch_once() {
    let fixture = managed_fixture("c1-05");
    let operation_id = "source-seal-c1-05";
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    let before = runtime.status().expect("paused baseline");
    let events_before = event_count(&fixture.world);
    transition_source_to_sealing(&fixture, operation_id);
    let ack = runtime
        .seal_pause_managed(operation_id)
        .expect("paused source seal pause");
    assert_eq!(ack.run_epoch, before.run_epoch + 1);
    assert_eq!(
        runtime.status().expect("paused result").run_epoch,
        before.run_epoch + 1
    );
    assert_eq!(event_count(&fixture.world), events_before);
    eprintln!("C1-05 status=PASS PAUSED source received exactly one transfer epoch");
}

#[test]
fn c1_06_same_operation_retry_is_idempotent() {
    let fixture = managed_fixture("c1-06");
    let operation_id = "source-seal-c1-06";
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    transition_source_to_sealing(&fixture, operation_id);
    let first = runtime
        .seal_pause_managed(operation_id)
        .expect("first seal pause");
    let bytes_after_first = fs::read(&fixture.world).expect("world after first seal");
    let second = runtime
        .seal_pause_managed(operation_id)
        .expect("idempotent seal pause retry");
    assert_eq!(first, second);
    assert_eq!(
        bytes_after_first,
        fs::read(&fixture.world).expect("world after retry")
    );
    eprintln!("C1-06 status=PASS same operation returned the original PauseAck");
}

#[test]
fn c1_07_conflicting_marker_fails_closed_without_mutation() {
    let fixture = managed_fixture("c1-07");
    let operation_id = "source-seal-c1-07";
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    transition_source_to_sealing(&fixture, operation_id);
    runtime
        .seal_pause_managed(operation_id)
        .expect("initial seal pause");
    let connection = Connection::open(&fixture.world).expect("conflicting marker connection");
    let mut control = control_value(&fixture.world);
    control["last_pause_reason"] = json!("authority_seal:other-operation");
    connection
        .execute(
            "UPDATE control SET json=?1 WHERE id=0",
            params![serde_json::to_string(&control).expect("control JSON")],
        )
        .expect("write conflicting marker");
    drop(connection);
    let world_before = fs::read(&fixture.world).expect("world before conflict");
    assert_error(
        runtime.seal_pause_managed(operation_id),
        "TRANSFER_MISMATCH",
    );
    assert_eq!(
        world_before,
        fs::read(&fixture.world).expect("world after conflict")
    );
    eprintln!("C1-07 status=PASS conflicting seal marker denied without mutation");
}

#[test]
fn c1_11_wrong_recovery_operation_rejects_before_world_access() {
    let fixture = managed_fixture("c1-11");
    let operation_id = "source-seal-c1-11";
    let _runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    transition_source_to_sealing(&fixture, operation_id);
    let world_before = fs::read(&fixture.world).expect("world before wrong recovery");
    assert_error(
        Runtime::recover_source_seal_pause(
            &fixture.world,
            fixture.registry.clone(),
            "wrong-source-operation",
        ),
        "REGISTRY_STATE",
    );
    assert_eq!(
        world_before,
        fs::read(&fixture.world).expect("world after wrong recovery")
    );
    eprintln!("C1-11 status=PASS wrong recovery operation denied before world open");
}

#[test]
fn c1_12_closed_source_is_never_reopened_or_unclosed() {
    let fixture = managed_fixture("c1-12");
    let operation_id = "source-seal-c1-12";
    let mut runtime =
        Runtime::open_managed(&fixture.world, fixture.registry.clone()).expect("managed open");
    runtime.close().expect("close source before transfer");
    transition_source_to_sealing(&fixture, operation_id);
    let world_before = fs::read(&fixture.world).expect("closed world before seal pause");
    assert_error(runtime.seal_pause_managed(operation_id), "NOT_RUNNING");
    assert_eq!(
        world_before,
        fs::read(&fixture.world).expect("closed world after seal pause")
    );
    assert_eq!(control_value(&fixture.world)["run_state"], "CLOSED");
    assert_source_sealing(&fixture, operation_id);
    eprintln!("C1-12 status=PASS CLOSED source remained closed");
}

#[test]
fn c1_13_legacy_runtime_cannot_use_managed_seal_pause() {
    let root = TempRoot::new("c1-13");
    let world = root.world("legacy");
    let mut runtime = Runtime::create(&world, 17).expect("legacy world");
    assert_error(
        runtime.seal_pause_managed("legacy-seal-operation"),
        "AUTHORITY_REQUIRED",
    );
    eprintln!("C1-13 status=PASS Legacy runtime behavior remains unchanged");
}

#[cfg(feature = "fault-injection")]
#[test]
fn c1_02_transition_waits_behind_ordinary_commit() {
    use std::sync::mpsc::sync_channel;

    let fixture = managed_fixture("c1-02");
    let operation_id = "source-seal-c1-02";
    let (_, request) = prepare_source_sealing_request(&fixture, operation_id);
    let (opened, arm, signal, release, result) = signal_paths(&fixture.root.path, "ordinary-hold");
    let child = spawn_child(
        &fixture,
        "ordinary-hold",
        operation_id,
        "before-world-commit",
        &opened,
        &arm,
        &signal,
        &release,
        &result,
        false,
    );
    wait_for_file(&opened);
    fs::write(&arm, b"arm").expect("arm ordinary writer");
    wait_for_file(&signal);
    let registry = fixture.registry.clone();
    let (done_tx, done_rx) = sync_channel(1);
    let transition = thread::spawn(move || {
        let outcome = registry
            .transition_source_with_offer(&request)
            .map(|_| ())
            .map_err(|error| error.code().to_owned());
        done_tx.send(outcome).expect("transition completion signal");
    });
    assert!(
        done_rx.recv_timeout(Duration::from_millis(250)).is_err(),
        "transition unexpectedly completed while ordinary commit was held"
    );
    fs::write(&release, b"release").expect("release ordinary writer");
    let output = finish_child(child);
    assert!(output.status.success(), "ordinary writer child failed");
    assert_eq!(
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("transition completion")
            .expect("transition after ordinary commit"),
        ()
    );
    transition.join().expect("transition thread join");
    assert_source_sealing(&fixture, operation_id);
    eprintln!("C1-02 status=PASS registry transition waited behind OrdinaryCommit");
}

#[cfg(feature = "fault-injection")]
#[test]
fn c1_08_crash_after_sealing_before_world_begin_recovers_once() {
    run_crash_recovery_case("c1-08", "after-authorize-before-world-begin", false, false);
}

#[cfg(feature = "fault-injection")]
#[test]
fn c1_09_crash_during_world_transaction_has_real_hot_journal() {
    run_crash_recovery_case("c1-09", "before-world-commit", true, false);
}

#[cfg(feature = "fault-injection")]
#[test]
fn c1_10_crash_after_world_commit_is_idempotent() {
    run_crash_recovery_case("c1-10", "after-world-commit-before-return", false, true);
}

#[cfg(feature = "fault-injection")]
fn run_crash_recovery_case(
    label: &str,
    hook: &str,
    expect_hot_journal: bool,
    expect_committed_marker: bool,
) {
    let fixture = managed_fixture(label);
    let operation_id = format!("source-seal-{label}");
    let (opened, arm, signal, release, result) = signal_paths(&fixture.root.path, label);
    let mut child = spawn_child(
        &fixture,
        "seal-pause",
        &operation_id,
        hook,
        &opened,
        &arm,
        &signal,
        &release,
        &result,
        expect_hot_journal,
    );
    wait_for_file(&opened);
    let baseline = control_value(&fixture.world);
    transition_source_to_sealing(&fixture, &operation_id);
    assert_source_sealing(&fixture, &operation_id);
    fs::write(&arm, b"arm").expect("arm SealPause child");
    wait_for_file(&signal);
    child.kill().expect("kill SealPause crash child");
    let output = finish_child(child);
    assert!(
        !output.status.success(),
        "crash child unexpectedly succeeded"
    );

    let world_bytes = fs::read(&fixture.world).expect("post-crash world bytes");
    let journal = sqlite_sibling(&fixture.world, "-journal");
    let journal_bytes = fs::read(&journal).unwrap_or_default();
    assert!(!sqlite_sibling(&fixture.world, "-wal").exists());
    assert!(!sqlite_sibling(&fixture.world, "-shm").exists());
    if expect_hot_journal {
        let magic = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
        assert!(journal_bytes.len() > 512);
        assert!(journal_bytes.starts_with(&magic));
        assert!(journal_bytes[8..16].iter().any(|byte| *byte != 0));
        eprintln!(
            "{label}-A-pre status=PASS child_exit={:?} journal_bytes={} journal_sha256={:x} header28={}",
            output.status.code(),
            journal_bytes.len(),
            base16ct::HexDisplay(&Sha256::digest(&journal_bytes)),
            journal_bytes
                .iter()
                .take(28)
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
    } else {
        eprintln!(
            "{label}-A-pre status=PASS child_exit={:?} world_sha256={:x} journal_exists={}",
            output.status.code(),
            base16ct::HexDisplay(&Sha256::digest(&world_bytes)),
            journal.is_file()
        );
    }
    copy_fixture(
        &format!("{label}-before-recovery"),
        &[
            ("world.sqlite", &fixture.world),
            ("world.sqlite-journal", &journal),
        ],
    );

    let ack =
        Runtime::recover_source_seal_pause(&fixture.world, fixture.registry.clone(), &operation_id)
            .expect("source SealPause recovery");
    let after = control_value(&fixture.world);
    assert_eq!(after["run_state"], "PAUSED");
    assert_eq!(
        after["last_pause_reason"],
        format!("authority_seal:{operation_id}")
    );
    assert_eq!(
        control_u64(&after, "run_epoch"),
        control_u64(&baseline, "run_epoch") + 1
    );
    assert_eq!(
        control_u64(&after, "head_seq"),
        control_u64(&baseline, "head_seq")
    );
    assert_eq!(
        control_u64(&after, "sim_time_ms"),
        control_u64(&baseline, "sim_time_ms")
    );
    assert_eq!(
        ack.run_epoch,
        control_u64(&baseline, "run_epoch") + 1,
        "recovery returned wrong epoch"
    );
    if expect_committed_marker {
        assert!(!world_bytes.is_empty(), "committed world bytes missing");
    }
    assert!(!journal.exists(), "recovery left a world journal");
    assert_source_sealing(&fixture, &operation_id);
    copy_fixture(
        &format!("{label}-after-recovery"),
        &[("world-after-recovery.sqlite", &fixture.world)],
    );
    eprintln!(
        "{label} status=PASS recovery returned epoch={} with source registry SEALING",
        ack.run_epoch
    );
}

#[cfg(feature = "fault-injection")]
#[test]
fn child_c1_managed_source_seal_pause() {
    let Some(mode) = env::var_os("WP5B4C1_CHILD_MODE") else {
        return;
    };
    let world = PathBuf::from(env::var_os("WP5B4C1_CHILD_WORLD").expect("child world"));
    let authority_root =
        PathBuf::from(env::var_os("WP5B4C1_CHILD_AUTHORITY_ROOT").expect("child authority"));
    let key = AuthorityKey::new(
        env::var("WP5B4C1_CHILD_DEVICE").expect("child device"),
        env::var("WP5B4C1_CHILD_WORLD_ID").expect("child world id"),
        env::var("WP5B4C1_CHILD_BRANCH_ID").expect("child branch id"),
    )
    .expect("child authority key");
    let registry = AuthorityRegistry::open_existing(authority_root, key).expect("child registry");
    let mut runtime = Runtime::open_managed(&world, registry).expect("child managed open");
    let opened = PathBuf::from(env::var_os("WP5B4B_MANAGED_TEST_OPENED").expect("opened path"));
    let arm = PathBuf::from(env::var_os("WP5B4B_MANAGED_TEST_ARM").expect("arm path"));
    let result = PathBuf::from(env::var_os("WP5B4B_CHILD_RESULT").expect("result path"));
    fs::write(opened, b"opened").expect("child opened signal");
    wait_for_file(&arm);
    let outcome = if mode == "ordinary-hold" {
        runtime.run().map(|_| "OK".to_owned())
    } else {
        let operation = env::var("WP5B4C1_CHILD_OPERATION").expect("child operation");
        runtime
            .seal_pause_managed(&operation)
            .map(|ack| format!("OK:{}", ack.run_epoch))
    };
    fs::write(
        result,
        outcome
            .map(|value| value.into_bytes())
            .unwrap_or_else(|error| error.code().as_bytes().to_vec()),
    )
    .expect("child result");
}
