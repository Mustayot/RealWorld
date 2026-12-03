#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::ManagedChild as Child;

use realworld::{
    AUTHORITY_REGISTRY_VERSION, ActivationReceipt, AuthorityBootstrap, AuthorityKey,
    AuthorityRegistry, AuthorityState, DestinationBootstrap, DestinationOffer, DestinationState,
    FencePurpose, ProbeImportRecord, SourcePauseProbe, SourceSealReceipt, TransferBinding,
    TransferEvidence, TransferGrant, TransitionRequest, acquire_fences,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(label: &str) -> Self {
        let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "realworld-wp5b3b-subprocess-{label}-{}-{id}",
            std::process::id()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn key(suffix: &str) -> AuthorityKey {
    AuthorityKey::new(
        format!("device-{suffix}"),
        format!("world-{suffix}"),
        format!("branch-{suffix}"),
    )
    .expect("canonical authority key")
}

fn registry(root: &TempRoot, suffix: &str) -> AuthorityRegistry {
    AuthorityRegistry::initialize_new_world(root.path(), key(suffix), AuthorityBootstrap::default())
        .expect("new authority registry")
}

fn destination_registry(root: &TempRoot, suffix: &str) -> AuthorityRegistry {
    AuthorityRegistry::initialize_destination(
        root.path(),
        key(suffix),
        DestinationBootstrap::default(),
    )
    .expect("new destination registry")
}

fn request_with_binding(
    registry: &AuthorityRegistry,
    operation_id: &str,
    binding: TransferBinding,
    payload: serde_json::Value,
) -> TransitionRequest {
    let control = registry.read_control().expect("control");
    TransitionRequest::new_with_binding(
        operation_id,
        control.writer_generation,
        control.revision,
        binding,
        payload,
    )
    .expect("transition request")
}

fn evidence_hashes() -> (&'static str, &'static str, &'static str) {
    (
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    )
}

fn child_mode(expected: &str) -> bool {
    env::var("WP5B3B_CHILD_MODE").ok().as_deref() == Some(expected)
}

fn child_value(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("missing child environment variable {name}"))
}

fn child_path(name: &str) -> PathBuf {
    PathBuf::from(child_value(name))
}

fn child_registry() -> AuthorityRegistry {
    AuthorityRegistry::open_existing(
        &child_path("WP5B3B_CHILD_ROOT"),
        key(&child_value("WP5B3B_CHILD_SUFFIX")),
    )
    .expect("child registry")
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

fn wait_for_any(first: &Path, second: &Path, timeout: Duration) -> usize {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if first.is_file() {
            return 0;
        }
        if second.is_file() {
            return 1;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "timed out waiting for either {} or {}",
        first.display(),
        second.display()
    );
}

fn spawn_child(test_name: &str, variables: &[(&str, String)]) -> Child {
    let mut command = Command::new(env::current_exe().expect("test executable"));
    command
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture");
    for (name, value) in variables {
        command.env(name, value);
    }
    Child::spawn(&mut command).expect("spawn child test process")
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "child failed: status={:?}\nstdout={}\nstderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn file_digest(path: &Path) -> String {
    let bytes = fs::read(path).expect("digest file");
    format!("{:x}", Sha256::digest(bytes))
}

fn finish(child: Child) -> Output {
    let output = child.wait_with_output().expect("wait for child");
    eprintln!(
        "child-process exit={:?} stdout={:?} stderr={:?}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    output
}

fn spawn_open_error(root: &Path, suffix: &str, result: &Path) -> Child {
    let vars = [
        ("WP5B3B_CHILD_ROOT", root.display().to_string()),
        ("WP5B3B_CHILD_SUFFIX", suffix.to_owned()),
        ("WP5B3B_CHILD_MODE", "open-error".to_owned()),
        (
            "WP5B3B_CHILD_READY",
            root.join("unused-ready").display().to_string(),
        ),
        (
            "WP5B3B_CHILD_RELEASE",
            root.join("unused-release").display().to_string(),
        ),
        ("WP5B3B_CHILD_RESULT", result.display().to_string()),
    ];
    spawn_child("child_open_error", &vars)
}

fn common_child_variables(
    root: &Path,
    suffix: &str,
    mode: &str,
    ready: &Path,
    release: &Path,
) -> Vec<(&'static str, String)> {
    vec![
        ("WP5B3B_CHILD_ROOT", root.display().to_string()),
        ("WP5B3B_CHILD_SUFFIX", suffix.to_owned()),
        ("WP5B3B_CHILD_MODE", mode.to_owned()),
        ("WP5B3B_CHILD_READY", ready.display().to_string()),
        ("WP5B3B_CHILD_RELEASE", release.display().to_string()),
    ]
}

fn write_marker(name: &str) {
    fs::write(child_path(name), b"ready").expect("write child marker");
}

fn wait_for_release() {
    let release = child_path("WP5B3B_CHILD_RELEASE");
    while !release.is_file() {
        thread::sleep(Duration::from_millis(20));
    }
}

fn init_probe(path: &Path) {
    let connection = Connection::open(path).expect("probe database");
    connection
        .execute_batch(
            "CREATE TABLE probe_control (
                id INTEGER PRIMARY KEY CHECK(id=0),
                status TEXT NOT NULL,
                run_epoch TEXT NOT NULL,
                head_seq TEXT NOT NULL,
                operation_id TEXT NOT NULL,
                transfer_id TEXT NOT NULL DEFAULT '',
                activation_operation_id TEXT NOT NULL DEFAULT '',
                target_instance_id TEXT NOT NULL DEFAULT '',
                imported_probe_operation_id TEXT NOT NULL DEFAULT '',
                semantic_state_hash TEXT NOT NULL DEFAULT '',
                history_hash TEXT NOT NULL DEFAULT '',
                bundle_digest TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO probe_control(id,status,run_epoch,head_seq,operation_id)
            VALUES (0,'NEW','1','0','none');",
        )
        .expect("initialize probe database");
}

fn write_probe_import(
    path: &Path,
    transfer_id: &str,
    activation_operation_id: &str,
    target_instance_id: &str,
    imported_probe_operation_id: &str,
    semantic_state_hash: &str,
    history_hash: &str,
    bundle_digest: &str,
) {
    let connection = Connection::open(path).expect("probe database");
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("begin probe import transaction");
    connection
        .execute(
            "UPDATE probe_control
             SET status='IMPORTED',run_epoch='3',head_seq='99',operation_id=?1,
                 transfer_id=?2,activation_operation_id=?3,target_instance_id=?4,
                 imported_probe_operation_id=?5,semantic_state_hash=?6,
                 history_hash=?7,bundle_digest=?8
             WHERE id=0",
            rusqlite::params![
                imported_probe_operation_id,
                transfer_id,
                activation_operation_id,
                target_instance_id,
                imported_probe_operation_id,
                semantic_state_hash,
                history_hash,
                bundle_digest,
            ],
        )
        .expect("write imported probe row");
    connection
        .execute_batch("COMMIT")
        .expect("commit probe import transaction");
}

fn source_descriptor(registry: &AuthorityRegistry) -> (TransferBinding, DestinationOffer) {
    let offer = DestinationOffer::new(
        format!("transfer-{}", registry.key().world_id()),
        registry.key().device_instance_id(),
        format!("device-target-{}", registry.key().world_id()),
        "offer-nonce",
        registry.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("source offer");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        1,
        1,
    )
    .expect("source binding");
    (binding, offer)
}

fn prepare_source_transfer(
    root: &TempRoot,
    suffix: &str,
) -> (AuthorityRegistry, TransferBinding, DestinationOffer) {
    let source = registry(root, suffix);
    let target_key = AuthorityKey::new(
        format!("device-target-{}", source.key().world_id()),
        source.key().world_id(),
        source.key().branch_id(),
    )
    .expect("target key");
    let target = AuthorityRegistry::initialize_destination(
        root.path(),
        target_key,
        DestinationBootstrap::default(),
    )
    .expect("target registry");
    let (binding, offer) = source_descriptor(&source);
    target
        .create_destination_offer(
            &TransitionRequest::new("target-offer", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist target offer");
    (source, binding, offer)
}

fn write_probe(path: &Path, status: &str, run_epoch: &str, head_seq: &str, operation_id: &str) {
    let connection = Connection::open(path).expect("probe database");
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("begin probe transaction");
    connection
        .execute(
            "UPDATE probe_control
             SET status=?1,run_epoch=?2,head_seq=?3,operation_id=?4
             WHERE id=0",
            [status, run_epoch, head_seq, operation_id],
        )
        .expect("write probe database");
    connection
        .execute_batch("COMMIT")
        .expect("commit probe transaction");
}

fn write_pause_probe(
    path: &Path,
    transfer_id: &str,
    target_instance_id: &str,
    operation_id: &str,
    semantic_state_hash: &str,
    history_hash: &str,
    bundle_digest: &str,
) {
    write_pause_probe_state(
        path,
        transfer_id,
        target_instance_id,
        operation_id,
        "2",
        "42",
        semantic_state_hash,
        history_hash,
        bundle_digest,
    );
}

fn write_pause_probe_state(
    path: &Path,
    transfer_id: &str,
    target_instance_id: &str,
    operation_id: &str,
    run_epoch: &str,
    head_seq: &str,
    semantic_state_hash: &str,
    history_hash: &str,
    bundle_digest: &str,
) {
    let connection = Connection::open(path).expect("probe database");
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("begin pause transaction");
    connection
        .execute(
            "UPDATE probe_control
             SET status='PAUSED',run_epoch=?1,head_seq=?2,operation_id=?3,
                 transfer_id=?4,target_instance_id=?5,semantic_state_hash=?6,
                 history_hash=?7,bundle_digest=?8
             WHERE id=0",
            rusqlite::params![
                run_epoch,
                head_seq,
                operation_id,
                transfer_id,
                target_instance_id,
                semantic_state_hash,
                history_hash,
                bundle_digest,
            ],
        )
        .expect("write pause probe row");
    connection
        .execute_batch("COMMIT")
        .expect("commit pause transaction");
}

// Assertion-only summary; receipt construction uses SourcePauseProbe readback above.
fn read_probe_summary(path: &Path) -> (String, String, String, String) {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("read probe database");
    connection
        .query_row(
            "SELECT status,run_epoch,head_seq,operation_id FROM probe_control WHERE id=0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("probe row")
}

fn seal_receipt_from_probe(
    path: &Path,
    binding: &TransferBinding,
    source_sealing_operation_id: &str,
    expected_probe_operation_id: &str,
) -> SourceSealReceipt {
    let probe = SourcePauseProbe::read_paused_from_path(
        path,
        &binding.transfer_id,
        &binding.destination_instance_id,
        expected_probe_operation_id,
    )
    .expect("typed source pause readback");
    SourceSealReceipt::from_pause_probe(&probe, binding, source_sealing_operation_id)
        .expect("typed source seal receipt")
}

fn finish_source_sealing(registry: &AuthorityRegistry, operation_id: &str) {
    let (binding, offer) = source_descriptor(registry);
    registry
        .transition_source_with_offer(
            &request_with_binding(registry, operation_id, binding, json!({}))
                .with_evidence(TransferEvidence::DestinationOffer(offer))
                .expect("offer evidence"),
        )
        .expect("source sealing transition");
}

fn finish_destination_staged(
    registry: &AuthorityRegistry,
    expected_probe_operation_id: &str,
) -> (TransferBinding, TransferGrant) {
    let source_id = format!("source-{}", registry.key().world_id());
    let source = AuthorityRegistry::initialize_new_world(
        registry.root(),
        AuthorityKey::new(
            source_id.clone(),
            registry.key().world_id(),
            registry.key().branch_id(),
        )
        .expect("source key"),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let offer = DestinationOffer::new(
        format!("transfer-{}", registry.key().world_id()),
        source_id,
        registry.key().device_instance_id(),
        "offer-nonce",
        registry.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("destination offer");
    registry
        .create_destination_offer(
            &TransitionRequest::new("target-offered", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("destination offered transition");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        1,
        1,
    )
    .expect("destination binding");
    source
        .transition_source_with_offer(
            &request_with_binding(&source, "source-sealing", binding.clone(), json!({}))
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("source sealing");
    let pause_probe_path = registry
        .root()
        .join("finish-destination-staged-pause.sqlite");
    init_probe(&pause_probe_path);
    let (semantic, history, bundle) = evidence_hashes();
    write_pause_probe(
        &pause_probe_path,
        &binding.transfer_id,
        &binding.destination_instance_id,
        "pause-probe",
        semantic,
        history,
        bundle,
    );
    let pause_probe = SourcePauseProbe::read_paused_from_path(
        &pause_probe_path,
        &binding.transfer_id,
        &binding.destination_instance_id,
        "pause-probe",
    )
    .expect("source pause probe readback");
    let seal = SourceSealReceipt::from_pause_probe(&pause_probe, &binding, "source-sealing")
        .expect("source seal receipt");
    source
        .transition_source_sealed(
            &request_with_binding(&source, "source-sealed", binding.clone(), json!({}))
                .with_evidence(TransferEvidence::SourceSeal(seal))
                .expect("seal evidence"),
        )
        .expect("source sealed");
    let grant = source
        .issue_transfer_grant("source-sealed", offer)
        .expect("transfer grant");
    registry
        .stage_destination(
            &request_with_binding(registry, "target-staged", binding.clone(), json!({}))
                .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
                .expect("grant evidence"),
        )
        .expect("destination staged transition");
    // C2C4 guardrail: this legacy public admission is intentionally unavailable.
    // Do not set up a fake pending record: the subprocess tests now prove
    // that crashes and orphaned probe data cannot activate a STAGED target.
    let before_legacy = registry
        .read_control()
        .expect("staged control before legacy call");
    assert_eq!(
        registry
            .record_activation_pending(
                &request_with_binding(registry, "target-pending", binding.clone(), json!({}))
                    .with_evidence(TransferEvidence::ActivationPending {
                        grant: grant.clone(),
                        expected_probe_operation_id: expected_probe_operation_id.to_owned(),
                    })
                    .expect("pending evidence"),
            )
            .expect_err("legacy pending admission denied")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry
            .read_control()
            .expect("staged control still intact"),
        before_legacy
    );
    assert!(
        registry
            .read_operation("target-pending")
            .expect("pending lookup")
            .is_none()
    );
    (binding, grant)
}

fn activation_request(
    registry: &AuthorityRegistry,
    binding: TransferBinding,
    receipt: ActivationReceipt,
) -> TransitionRequest {
    let control = registry.read_control().expect("activation control");
    TransitionRequest::new_with_binding(
        "target-pending",
        control.writer_generation,
        control.revision,
        binding,
        json!({"target":"import-pending"}),
    )
    .expect("activation request")
    .with_evidence(TransferEvidence::Activation(receipt))
    .expect("activation evidence")
}

#[test]
fn child_hold_fence() {
    if !child_mode("hold") {
        return;
    }
    let registry = child_registry();
    let fence = registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("ordinary child fence");
    let _token = fence
        .authorize(1, FencePurpose::OrdinaryCommit)
        .expect("child token");
    write_marker("WP5B3B_CHILD_READY");
    wait_for_release();
    fence.release().expect("release child fence");
}

#[test]
fn child_try_fence() {
    if !child_mode("try") {
        return;
    }
    let result = child_path("WP5B3B_CHILD_RESULT");
    let outcome = match AuthorityRegistry::open_existing(
        &child_path("WP5B3B_CHILD_ROOT"),
        key(&child_value("WP5B3B_CHILD_SUFFIX")),
    ) {
        Ok(registry) => match registry.acquire_fence(FencePurpose::OrdinaryCommit) {
            Ok(fence) => {
                fence.release().expect("release contender fence");
                "OK"
            }
            Err(error) => error.code(),
        },
        Err(error) => error.code(),
    };
    fs::write(result, outcome.as_bytes()).expect("write child result");
}

#[test]
fn child_open_error() {
    if !child_mode("open-error") {
        return;
    }
    let outcome = AuthorityRegistry::open_existing(
        &child_path("WP5B3B_CHILD_ROOT"),
        key(&child_value("WP5B3B_CHILD_SUFFIX")),
    )
    .map(|_| "OK")
    .unwrap_or_else(|error| error.code());
    fs::write(child_path("WP5B3B_CHILD_RESULT"), outcome.as_bytes()).expect("write open result");
}

#[test]
fn child_multi_key_hold() {
    if !child_mode("multi") {
        return;
    }
    let root = child_path("WP5B3B_CHILD_ROOT");
    let first = AuthorityRegistry::open_existing(&root, key("multi-a")).expect("first registry");
    let second = AuthorityRegistry::open_existing(&root, key("multi-b")).expect("second registry");
    write_marker("WP5B3B_CHILD_START");
    while !child_path("WP5B3B_CHILD_GO").is_file() {
        thread::sleep(Duration::from_millis(20));
    }
    let fences = if child_value("WP5B3B_CHILD_ORDER") == "forward" {
        acquire_fences(&[&first, &second], FencePurpose::OrdinaryCommit)
    } else {
        acquire_fences(&[&second, &first], FencePurpose::OrdinaryCommit)
    }
    .expect("multi-key fences");
    write_marker("WP5B3B_CHILD_READY");
    wait_for_release();
    for fence in fences {
        fence.release().expect("release multi-key fence");
    }
}

#[test]
fn child_source_before_pause() {
    if !child_mode("source-before") {
        return;
    }
    let registry = child_registry();
    finish_source_sealing(&registry, "child-source-before-sealing");
    write_marker("WP5B3B_CHILD_READY");
    wait_for_release();
}

#[test]
fn child_source_after_pause() {
    if !child_mode("source-after") {
        return;
    }
    let registry = child_registry();
    finish_source_sealing(&registry, "child-source-after-sealing");
    let fence = registry
        .acquire_seal_fence("child-source-after-sealing")
        .expect("source pause fence");
    let _token = fence
        .authorize(1, FencePurpose::SealPause)
        .expect("source pause token");
    let (binding, _) = source_descriptor(&registry);
    let (semantic, history, bundle) = evidence_hashes();
    write_pause_probe(
        &child_path("WP5B3B_CHILD_PROBE"),
        &binding.transfer_id,
        &binding.destination_instance_id,
        "child-source-pause",
        semantic,
        history,
        bundle,
    );
    fence.release().expect("release source pause fence");
    write_marker("WP5B3B_CHILD_READY");
    wait_for_release();
}

#[test]
fn child_target_before_import() {
    if !child_mode("target-before") {
        return;
    }
    let registry = child_registry();
    assert_eq!(
        registry
            .read_control()
            .expect("target control")
            .destination_state,
        DestinationState::Staged
    );
    let ordinary_result = child_path("WP5B3B_CHILD_RESULT");
    let ordinary_code = registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect_err("staged target ordinary fence")
        .code();
    fs::write(ordinary_result, ordinary_code.as_bytes()).expect("write ordinary result");
    write_marker("WP5B3B_CHILD_READY");
    wait_for_release();
}

#[test]
fn child_target_after_import() {
    if !child_mode("target-after") {
        return;
    }
    let registry = child_registry();
    let wrong_code = registry
        .acquire_activation_fence("wrong-activation-operation")
        .expect_err("wrong activation operation denied")
        .code();
    assert_eq!(wrong_code, "REGISTRY_STATE");
    let pending_code = registry
        .acquire_activation_fence("target-pending")
        .expect_err("no verified pending exists")
        .code();
    assert_eq!(pending_code, "REGISTRY_STATE");
    fs::write(child_path("WP5B3B_CHILD_RESULT"), pending_code.as_bytes())
        .expect("write denied activation result");
    let control = registry.read_control().expect("target control");
    assert_eq!(control.destination_state, DestinationState::Staged);
    let binding = control.transfer_binding.expect("staged transfer binding");
    let (semantic, history, bundle) = evidence_hashes();
    // Test-only injection of orphaned probe material, not a legal activation
    // or an authorized import. A crash after these bytes must fail closed.
    write_probe_import(
        &child_path("WP5B3B_CHILD_PROBE"),
        &binding.transfer_id,
        "target-pending",
        &binding.destination_instance_id,
        "child-target-import",
        semantic,
        history,
        bundle,
    );
    write_marker("WP5B3B_CHILD_READY");
    wait_for_release();
}

#[test]
fn same_key_exclusive_subprocess() {
    let root = TempRoot::new("same-key");
    let _registry_a = registry(&root, "exclusive-a");
    let _registry_b = registry(&root, "exclusive-b");
    let holder_ready = root.path().join("holder-ready");
    let holder_release = root.path().join("holder-release");
    let holder = spawn_child(
        "child_hold_fence",
        &common_child_variables(
            root.path(),
            "exclusive-a",
            "hold",
            &holder_ready,
            &holder_release,
        ),
    );
    wait_for_file(&holder_ready);

    let contender_result = root.path().join("contender-result");
    let contender_ready = root.path().join("contender-ready");
    let contender_release = root.path().join("contender-release");
    let contender_vars = [
        ("WP5B3B_CHILD_ROOT", root.path().display().to_string()),
        ("WP5B3B_CHILD_SUFFIX", "exclusive-a".to_owned()),
        ("WP5B3B_CHILD_MODE", "try".to_owned()),
        ("WP5B3B_CHILD_READY", contender_ready.display().to_string()),
        (
            "WP5B3B_CHILD_RELEASE",
            contender_release.display().to_string(),
        ),
        (
            "WP5B3B_CHILD_RESULT",
            contender_result.display().to_string(),
        ),
    ];
    let contender = spawn_child("child_try_fence", &contender_vars);

    let distinct_ready = root.path().join("distinct-ready");
    let distinct_release = root.path().join("distinct-release");
    let distinct = spawn_child(
        "child_hold_fence",
        &common_child_variables(
            root.path(),
            "exclusive-b",
            "hold",
            &distinct_ready,
            &distinct_release,
        ),
    );
    wait_for_file_with_timeout(&distinct_ready, Duration::from_secs(3));
    fs::write(&distinct_release, b"release").expect("release distinct fence");
    assert_success(&finish(distinct));

    wait_for_file_with_timeout(&contender_result, Duration::from_secs(8));
    let contender_output = finish(contender);
    assert_success(&contender_output);
    assert_eq!(
        fs::read_to_string(&contender_result).expect("contender result"),
        "REGISTRY_BUSY"
    );

    fs::write(&holder_release, b"release").expect("release holder fence");
    assert_success(&finish(holder));
}

#[test]
fn kill_holder_releases_fence_subprocess() {
    let root = TempRoot::new("kill-holder");
    let registry = registry(&root, "kill-holder");
    let holder_ready = root.path().join("holder-ready");
    let holder_release = root.path().join("holder-release");
    let digest_before = file_digest(registry.path());
    let mut holder = spawn_child(
        "child_hold_fence",
        &common_child_variables(
            root.path(),
            "kill-holder",
            "hold",
            &holder_ready,
            &holder_release,
        ),
    );
    let holder_pid = holder.id();
    wait_for_file(&holder_ready);
    holder.kill().expect("kill holder");
    let holder_output = finish(holder);

    let result = root.path().join("reacquire-result");
    let vars = [
        ("WP5B3B_CHILD_ROOT", root.path().display().to_string()),
        ("WP5B3B_CHILD_SUFFIX", "kill-holder".to_owned()),
        ("WP5B3B_CHILD_MODE", "try".to_owned()),
        (
            "WP5B3B_CHILD_READY",
            root.path().join("reacquire-ready").display().to_string(),
        ),
        (
            "WP5B3B_CHILD_RELEASE",
            root.path().join("reacquire-release").display().to_string(),
        ),
        ("WP5B3B_CHILD_RESULT", result.display().to_string()),
    ];
    let reacquirer = spawn_child("child_try_fence", &vars);
    let reacquirer_pid = reacquirer.id();
    wait_for_file(&result);
    let reacquirer_output = finish(reacquirer);
    assert_success(&reacquirer_output);
    assert_eq!(fs::read_to_string(result).expect("reacquire result"), "OK");
    let control = registry.read_control().expect("control after holder kill");
    assert_eq!(control.state, AuthorityState::Active);
    assert_eq!(control.revision, 0);
    let digest_after = file_digest(registry.path());
    eprintln!(
        "kill-holder holder_pid={holder_pid} holder_exit={:?} reacquirer_pid={reacquirer_pid} reacquirer_exit={:?} state={:?} revision={} digest_before={} digest_after={}",
        holder_output.status.code(),
        reacquirer_output.status.code(),
        control.state,
        control.revision,
        digest_before,
        digest_after
    );
}

#[test]
fn distinct_keys_hold_concurrently_subprocess() {
    let root = TempRoot::new("distinct-keys");
    let _registry_a = registry(&root, "distinct-a");
    let _registry_b = registry(&root, "distinct-b");
    let first_ready = root.path().join("first-ready");
    let first_release = root.path().join("first-release");
    let second_ready = root.path().join("second-ready");
    let second_release = root.path().join("second-release");
    let first = spawn_child(
        "child_hold_fence",
        &common_child_variables(
            root.path(),
            "distinct-a",
            "hold",
            &first_ready,
            &first_release,
        ),
    );
    wait_for_file(&first_ready);
    let second = spawn_child(
        "child_hold_fence",
        &common_child_variables(
            root.path(),
            "distinct-b",
            "hold",
            &second_ready,
            &second_release,
        ),
    );
    wait_for_file_with_timeout(&second_ready, Duration::from_secs(3));
    fs::write(&first_release, b"release").expect("release first distinct fence");
    fs::write(&second_release, b"release").expect("release second distinct fence");
    assert_success(&finish(first));
    assert_success(&finish(second));
}

#[test]
fn ordinary_commit_fence_commits_probe_without_registry_progress() {
    let root = TempRoot::new("ordinary-commit");
    let registry = registry(&root, "ordinary-commit");
    let probe = root.path().join("ordinary-probe.sqlite");
    init_probe(&probe);
    let before = registry.read_control().expect("ordinary control before");
    let fence = registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("ordinary commit fence");
    let _token = fence
        .authorize(before.writer_generation, FencePurpose::OrdinaryCommit)
        .expect("ordinary commit token");
    write_probe(&probe, "COMMITTED", "1", "1", "ordinary-probe-commit");
    fence.release().expect("release ordinary commit fence");
    assert_eq!(read_probe_summary(&probe).0, "COMMITTED");
    assert_eq!(
        registry.read_control().expect("ordinary control after"),
        before
    );
    eprintln!(
        "ordinary-commit registry_revision={} probe_status=COMMITTED registry_digest={}",
        before.revision,
        file_digest(registry.path())
    );
}

#[test]
fn reversed_order_multi_key_subprocess() {
    let root = TempRoot::new("reversed-order");
    let _first = registry(&root, "multi-a");
    let _second = registry(&root, "multi-b");
    let first_start = root.path().join("first-start");
    let first_ready = root.path().join("first-ready");
    let first_release = root.path().join("first-release");
    let second_start = root.path().join("second-start");
    let second_ready = root.path().join("second-ready");
    let second_release = root.path().join("second-release");
    let go = root.path().join("go");
    let mut first_vars = common_child_variables(
        root.path(),
        "multi-a",
        "multi",
        &first_ready,
        &first_release,
    );
    first_vars.extend([
        ("WP5B3B_CHILD_ORDER", "forward".to_owned()),
        ("WP5B3B_CHILD_START", first_start.display().to_string()),
        ("WP5B3B_CHILD_GO", go.display().to_string()),
    ]);
    let mut second_vars = common_child_variables(
        root.path(),
        "multi-b",
        "multi",
        &second_ready,
        &second_release,
    );
    second_vars.extend([
        ("WP5B3B_CHILD_ORDER", "reverse".to_owned()),
        ("WP5B3B_CHILD_START", second_start.display().to_string()),
        ("WP5B3B_CHILD_GO", go.display().to_string()),
    ]);
    let first = spawn_child("child_multi_key_hold", &first_vars);
    let second = spawn_child("child_multi_key_hold", &second_vars);
    wait_for_file(&first_start);
    wait_for_file(&second_start);
    fs::write(&go, b"go").expect("start multi-key acquisition");
    let winner = wait_for_any(&first_ready, &second_ready, Duration::from_secs(8));
    if winner == 0 {
        fs::write(&first_release, b"release").expect("release first winner");
        assert_success(&finish(first));
        wait_for_file(&second_ready);
        fs::write(&second_release, b"release").expect("release second winner");
        assert_success(&finish(second));
    } else {
        fs::write(&second_release, b"release").expect("release second winner");
        assert_success(&finish(second));
        wait_for_file(&first_ready);
        fs::write(&first_release, b"release").expect("release first winner");
        assert_success(&finish(first));
    }
}

#[test]
fn source_crash_before_pause_fence_subprocess() {
    let root = TempRoot::new("source-before");
    let (registry, binding, _offer) = prepare_source_transfer(&root, "source-before");
    let probe = root.path().join("source-before-probe.sqlite");
    init_probe(&probe);
    let ready = root.path().join("source-before-ready");
    let release = root.path().join("source-before-release");
    let mut child = spawn_child(
        "child_source_before_pause",
        &common_child_variables(
            root.path(),
            "source-before",
            "source-before",
            &ready,
            &release,
        ),
    );
    wait_for_file(&ready);
    child.kill().expect("kill source before pause child");
    let _ = finish(child);
    assert_eq!(
        registry.read_control().expect("source control").state,
        AuthorityState::Sealing
    );
    assert_eq!(
        registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .expect_err("ordinary fence denied during sealing")
            .code(),
        "REGISTRY_STATE"
    );
    let fence = registry
        .acquire_seal_fence("child-source-before-sealing")
        .expect("recovery pause fence");
    let _token = fence
        .authorize(1, FencePurpose::SealPause)
        .expect("recovery pause token");
    let (semantic, history, bundle) = evidence_hashes();
    write_pause_probe_state(
        &probe,
        &binding.transfer_id,
        &binding.destination_instance_id,
        "recovery-source-pause",
        "2",
        "41",
        semantic,
        history,
        bundle,
    );
    fence.release().expect("release recovery pause fence");
    write_pause_probe_state(
        &probe,
        &binding.transfer_id,
        &binding.destination_instance_id,
        "recovery-source-pause",
        "2",
        "41",
        semantic,
        history,
        bundle,
    );
    let pause = read_probe_summary(&probe);
    assert_eq!(pause.0, "PAUSED");
    let seal = seal_receipt_from_probe(
        &probe,
        &binding,
        "child-source-before-sealing",
        "recovery-source-pause",
    );
    registry
        .transition_source_sealed(
            &request_with_binding(&registry, "source-before-sealed", binding, json!({}))
                .with_evidence(TransferEvidence::SourceSeal(seal))
                .expect("seal evidence"),
        )
        .expect("recover source to sealed");
    assert_eq!(pause.0, "PAUSED");
}

#[test]
fn source_crash_after_pause_commit_subprocess() {
    let root = TempRoot::new("source-after");
    let (registry, binding, _offer) = prepare_source_transfer(&root, "source-after");
    let probe = root.path().join("source-after-probe.sqlite");
    init_probe(&probe);
    let ready = root.path().join("source-after-ready");
    let release = root.path().join("source-after-release");
    let mut child_vars = common_child_variables(
        root.path(),
        "source-after",
        "source-after",
        &ready,
        &release,
    );
    child_vars.push(("WP5B3B_CHILD_PROBE", probe.display().to_string()));
    let mut child = spawn_child("child_source_after_pause", &child_vars);
    wait_for_file(&ready);
    child.kill().expect("kill source after pause child");
    let _ = finish(child);
    assert_eq!(
        registry.read_control().expect("source control").state,
        AuthorityState::Sealing
    );
    assert_eq!(
        read_probe_summary(&probe),
        (
            "PAUSED".to_owned(),
            "2".to_owned(),
            "42".to_owned(),
            "child-source-pause".to_owned()
        )
    );
    let fence = registry
        .acquire_seal_fence("child-source-after-sealing")
        .expect("recovery source pause fence");
    fence
        .release()
        .expect("release recovery source pause fence");
    let seal = seal_receipt_from_probe(
        &probe,
        &binding,
        "child-source-after-sealing",
        "child-source-pause",
    );
    registry
        .transition_source_sealed(
            &request_with_binding(&registry, "source-after-sealed", binding, json!({}))
                .with_evidence(TransferEvidence::SourceSeal(seal))
                .expect("seal evidence"),
        )
        .expect("recover source after pause");
}

#[test]
fn target_crash_before_import_subprocess() {
    let root = TempRoot::new("target-before");
    let registry = destination_registry(&root, "target-before");
    let (binding, grant) = finish_destination_staged(&registry, "recovery-target-import");
    let probe = root.path().join("target-before-probe.sqlite");
    init_probe(&probe);
    let ready = root.path().join("target-before-ready");
    let release = root.path().join("target-before-release");
    let mut child_vars = common_child_variables(
        root.path(),
        "target-before",
        "target-before",
        &ready,
        &release,
    );
    child_vars.push(("WP5B3B_CHILD_PROBE", probe.display().to_string()));
    let ordinary_result = root.path().join("ordinary-result");
    child_vars.push(("WP5B3B_CHILD_RESULT", ordinary_result.display().to_string()));
    let mut child = spawn_child("child_target_before_import", &child_vars);
    wait_for_file(&ready);
    wait_for_file(&ordinary_result);
    assert_eq!(
        fs::read_to_string(&ordinary_result).expect("ordinary result"),
        "REGISTRY_STATE"
    );
    child.kill().expect("kill target before import child");
    let _ = finish(child);
    let control = registry.read_control().expect("target control after kill");
    assert_eq!(control.destination_state, DestinationState::Staged);
    assert_eq!(control.state, AuthorityState::Inactive);
    assert_eq!(read_probe_summary(&probe).0, "NEW");
    assert!(
        registry
            .read_operation("target-pending")
            .expect("pending lookup")
            .is_none()
    );
    let before_orphan_probe = control;
    let (semantic, history, bundle) = evidence_hashes();
    write_probe_import(
        &probe,
        &grant.binding.transfer_id,
        "target-pending",
        &grant.binding.destination_instance_id,
        "recovery-target-import",
        semantic,
        history,
        bundle,
    );
    let imported = ProbeImportRecord::read_imported_from_path(
        &probe,
        &grant.binding.transfer_id,
        "target-pending",
    )
    .expect("read committed probe import");
    let activation = ActivationReceipt::from_probe_import(&imported, &grant)
        .expect("construct activation receipt from row");
    // A probe row written by the fixture must never authorize activation.
    assert_eq!(
        registry
            .transition_destination_from_probe(
                &activation_request(&registry, binding, activation.clone()),
                DestinationState::ActivePaused,
                Some(activation),
                Some(imported),
            )
            .expect_err("legacy finalizer remains blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("target still staged"),
        before_orphan_probe
    );
    assert!(
        registry
            .read_operation("target-pending")
            .expect("pending lookup")
            .is_none()
    );
}

#[test]
fn target_crash_after_import_subprocess() {
    let root = TempRoot::new("target-after");
    let registry = destination_registry(&root, "target-after");
    let (binding, grant) = finish_destination_staged(&registry, "child-target-import");
    let probe = root.path().join("target-after-probe.sqlite");
    init_probe(&probe);
    let ready = root.path().join("target-after-ready");
    let release = root.path().join("target-after-release");
    let mut child_vars = common_child_variables(
        root.path(),
        "target-after",
        "target-after",
        &ready,
        &release,
    );
    child_vars.push(("WP5B3B_CHILD_PROBE", probe.display().to_string()));
    let activation_result = root.path().join("activation-result");
    child_vars.push((
        "WP5B3B_CHILD_RESULT",
        activation_result.display().to_string(),
    ));
    let mut child = spawn_child("child_target_after_import", &child_vars);
    wait_for_file(&ready);
    wait_for_file(&activation_result);
    assert_eq!(
        fs::read_to_string(&activation_result).expect("activation result"),
        "REGISTRY_STATE"
    );
    child.kill().expect("kill target after import child");
    let _ = finish(child);
    assert_eq!(read_probe_summary(&probe).0, "IMPORTED");
    let before_legacy_finalization = registry.read_control().expect("target after kill");
    assert_eq!(
        before_legacy_finalization.destination_state,
        DestinationState::Staged
    );
    assert_eq!(before_legacy_finalization.state, AuthorityState::Inactive);
    assert!(
        registry
            .read_operation("target-pending")
            .expect("pending lookup")
            .is_none()
    );
    let imported = ProbeImportRecord::read_imported_from_path(
        &probe,
        &grant.binding.transfer_id,
        "target-pending",
    )
    .expect("read child committed probe import");
    assert_eq!(
        imported.record().imported_probe_operation_id,
        "child-target-import"
    );
    let activation = ActivationReceipt::from_probe_import(&imported, &grant)
        .expect("construct activation receipt from row");
    assert_eq!(
        registry
            .transition_destination_from_probe(
                &activation_request(&registry, binding, activation.clone()),
                DestinationState::ActivePaused,
                Some(activation),
                Some(imported),
            )
            .expect_err("orphaned probe cannot activate via legacy finalizer")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("target remains unchanged"),
        before_legacy_finalization
    );
    assert!(
        registry
            .read_operation("target-pending")
            .expect("pending lookup")
            .is_none()
    );
}

#[test]
fn subprocess_error_mapping_and_unchanged_digests() {
    let missing_root = TempRoot::new("error-missing");
    fs::create_dir_all(missing_root.path()).expect("missing registry root");
    let missing_result = missing_root.path().join("result");
    let missing_child = spawn_open_error(missing_root.path(), "missing", &missing_result);
    let missing_pid = missing_child.id();
    wait_for_file(&missing_result);
    let missing_output = finish(missing_child);
    assert_success(&missing_output);
    assert_eq!(missing_output.status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(&missing_result).expect("missing result"),
        "AUTHORITY_MISSING"
    );
    eprintln!(
        "error-probe case=missing pid={missing_pid} exit={:?} code=AUTHORITY_MISSING",
        missing_output.status.code()
    );

    let truncated_root = TempRoot::new("error-truncated");
    let truncated = registry(&truncated_root, "truncated");
    fs::write(truncated.path(), b"truncated registry").expect("truncate registry");
    let truncated_digest = file_digest(truncated.path());
    let truncated_result = truncated_root.path().join("result");
    let truncated_child = spawn_open_error(truncated_root.path(), "truncated", &truncated_result);
    let truncated_pid = truncated_child.id();
    wait_for_file(&truncated_result);
    let truncated_output = finish(truncated_child);
    assert_success(&truncated_output);
    assert_eq!(truncated_output.status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(&truncated_result).expect("truncated result"),
        "CORRUPT_STATE"
    );
    assert_eq!(file_digest(truncated.path()), truncated_digest);
    eprintln!(
        "error-probe case=truncated pid={truncated_pid} exit={:?} code=CORRUPT_STATE digest={truncated_digest}",
        truncated_output.status.code()
    );

    let version_root = TempRoot::new("error-version");
    let version_registry = registry(&version_root, "version");
    let version_connection = Connection::open(version_registry.path()).expect("version registry");
    version_connection
        .execute(
            "UPDATE registry_meta SET version=?1 WHERE id=0",
            ["r1.authority-registry/future"],
        )
        .expect("tamper version");
    drop(version_connection);
    let version_digest = file_digest(version_registry.path());
    let version_result = version_root.path().join("result");
    let version_child = spawn_open_error(&version_root.0, "version", &version_result);
    let version_pid = version_child.id();
    wait_for_file(&version_result);
    let version_output = finish(version_child);
    assert_success(&version_output);
    assert_eq!(version_output.status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(&version_result).expect("version result"),
        "UNSUPPORTED_VERSION"
    );
    assert_eq!(file_digest(version_registry.path()), version_digest);
    eprintln!(
        "error-probe case=unknown-version pid={version_pid} exit={:?} code=UNSUPPORTED_VERSION digest={version_digest}",
        version_output.status.code()
    );

    let mismatch_root = TempRoot::new("error-mismatch");
    let mismatch_registry = registry(&mismatch_root, "mismatch");
    let mismatch_connection =
        Connection::open(mismatch_registry.path()).expect("mismatch registry");
    mismatch_connection
        .execute(
            "UPDATE registry_meta SET key_json=?1 WHERE id=0",
            [r#"{"branch_id":"wrong","device_instance_id":"wrong","world_id":"wrong"}"#],
        )
        .expect("tamper key binding");
    drop(mismatch_connection);
    let mismatch_digest = file_digest(mismatch_registry.path());
    let mismatch_result = mismatch_root.path().join("result");
    let mismatch_child = spawn_open_error(&mismatch_root.0, "mismatch", &mismatch_result);
    let mismatch_pid = mismatch_child.id();
    wait_for_file(&mismatch_result);
    let mismatch_output = finish(mismatch_child);
    assert_success(&mismatch_output);
    assert_eq!(mismatch_output.status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(&mismatch_result).expect("mismatch result"),
        "CORRUPT_STATE"
    );
    assert_eq!(file_digest(mismatch_registry.path()), mismatch_digest);
    eprintln!(
        "error-probe case=mismatched-key pid={mismatch_pid} exit={:?} code=CORRUPT_STATE digest={mismatch_digest}",
        mismatch_output.status.code()
    );
}
