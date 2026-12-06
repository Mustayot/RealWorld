#[cfg(all(feature = "fault-injection", debug_assertions))]
#[path = "support/managed_child.rs"]
mod managed_child;
#[cfg(all(feature = "fault-injection", debug_assertions))]
use managed_child::{BoundedCommand, ManagedChild};

use realworld::bundle::{
    ExportOptions, export, export_managed_source, finalize_managed_source_seal,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    AuthorityState, DestinationBootstrap, DestinationOffer, DestinationState, MockEffect,
    MockScenario, MockTaskSpec, Runtime, SourceSealReceipt, TransferBinding, TransferEvidence,
    TransferPhase, TransitionRequest,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    world: PathBuf,
    registry: AuthorityRegistry,
    source_sealing_operation_id: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn child_value(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("missing child environment variable {name}"))
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn child_path(name: &str) -> PathBuf {
    PathBuf::from(child_value(name))
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if path.is_file() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {}", path.display());
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn spawn_seal_fault_child(
    fixture: &Fixture,
    candidate: &Path,
    gate: &str,
    sealed_operation_id: &str,
    ready: &Path,
    result: &Path,
    release: &Path,
) -> ManagedChild {
    let key = fixture.registry.key();
    let mut command = Command::new(env::current_exe().expect("source-seal test executable"));
    command
        .arg("--ignored")
        .arg("--exact")
        .arg("child_s11_seal")
        .arg("--nocapture")
        .env("WP5B4C2B_CHILD_GATE", gate)
        .env(
            "WP5B4C2B_CHILD_ROOT",
            fixture.registry.root().display().to_string(),
        )
        .env("WP5B4C2B_CHILD_DEVICE", key.device_instance_id())
        .env("WP5B4C2B_CHILD_WORLD_ID", key.world_id())
        .env("WP5B4C2B_CHILD_BRANCH_ID", key.branch_id())
        .env("WP5B4C2B_CHILD_WORLD", fixture.world.display().to_string())
        .env("WP5B4C2B_CHILD_CANDIDATE", candidate.display().to_string())
        .env(
            "WP5B4C2B_CHILD_SOURCE_OP",
            fixture.source_sealing_operation_id.as_str(),
        )
        .env("WP5B4C2B_CHILD_SEALED_OP", sealed_operation_id)
        .env("WP5B4C2B_CHILD_READY", ready.display().to_string())
        .env("WP5B4C2B_CHILD_RESULT", result.display().to_string())
        .env("WP5B4C2B_CHILD_RELEASE", release.display().to_string())
        .env("WP5B4C2B_SEAL_FAULT_GATE", gate)
        .env("WP5B4C2B_SEAL_FAULT_READY", ready.display().to_string())
        .env("WP5B4C2B_SEAL_FAULT_RELEASE", release.display().to_string());
    command.spawn_bounded().expect("spawn S11 child process")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn kill_after_child_ack(mut child: ManagedChild, ready: &Path, result: &Path) {
    wait_for_file(ready);
    assert!(
        !result.exists(),
        "child result must remain absent while finalizer is blocked"
    );
    child
        .kill()
        .expect("kill S11 child at explicit commit gate");
    let output = child.wait_with_output().expect("wait for killed S11 child");
    assert!(
        !output.status.success(),
        "child must be killed before finalizer returns: status={:?} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!(
        "S11 child killed and joined: status={:?} stdout={:?} stderr={:?}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn release_child(child: ManagedChild, release: &Path, result: &Path) -> String {
    fs::write(release, b"release").expect("release child gate");
    let output = child.wait_with_output().expect("wait for released child");
    assert!(
        output.status.success(),
        "released child failed: status={:?} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    wait_for_file(result);
    fs::read_to_string(result).expect("child result")
}

fn fixture(label: &str) -> Fixture {
    fixture_inner(label, false, true)
}

fn nonzero_fixture(label: &str) -> Fixture {
    fixture_inner(label, true, true)
}

fn active_fixture(label: &str) -> Fixture {
    fixture_inner(label, false, false)
}

fn fixture_inner(label: &str, nonzero_head: bool, enter_sealing: bool) -> Fixture {
    let root =
        std::env::temp_dir().join(format!("realworld-wp5b4c2b-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("fixture root");
    let world = root.join("world.sqlite");
    let scenario = if nonzero_head {
        MockScenario {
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
        }
    } else {
        MockScenario::default()
    };
    let mut runtime =
        Runtime::create_administration_scenario(&world, 17, scenario).expect("world fixture");
    if nonzero_head {
        let binding = runtime.run().expect("run nonzero fixture");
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
    }
    let identity = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("world identity");
    let world_id = identity["world_identity"]["world_id"]
        .as_str()
        .expect("world id")
        .to_owned();
    let branch_id = identity["world_identity"]["branch_id"]
        .as_str()
        .expect("branch id")
        .to_owned();
    drop(runtime);

    let key = AuthorityKey::new("device-wp5b4c2b", world_id, branch_id).expect("source key");
    let registry = AuthorityRegistry::initialize_new_world(
        root.join("authority"),
        key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let connection = Connection::open(&world).expect("marker connection");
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

    let target_key = AuthorityKey::new(
        "device-wp5b4c2b-target",
        key.world_id().to_owned(),
        key.branch_id().to_owned(),
    )
    .expect("target key");
    let target = AuthorityRegistry::initialize_destination(
        root.join("authority"),
        target_key,
        DestinationBootstrap::default(),
    )
    .expect("target registry");
    let source_sealing_operation_id = "source-sealing-wp5b4c2b".to_owned();
    let offer = DestinationOffer::new(
        "transfer-wp5b4c2b",
        key.device_instance_id(),
        "device-wp5b4c2b-target",
        "offer-wp5b4c2b",
        key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    target
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-wp5b4c2b", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist offer");
    let control = registry.read_control().expect("source control");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        control.writer_generation,
        offer.target_generation,
    )
    .expect("binding");
    if enter_sealing {
        let mut managed = Runtime::open_managed(&world, registry.clone()).expect("managed open");
        registry
            .transition_source_with_offer(
                &TransitionRequest::new_with_binding(
                    source_sealing_operation_id.clone(),
                    control.writer_generation,
                    control.revision,
                    binding,
                    json!({"reason":"wp5b4c2b test"}),
                )
                .expect("source sealing request")
                .with_evidence(TransferEvidence::DestinationOffer(offer))
                .expect("source sealing evidence"),
            )
            .expect("source enters sealing");
        managed
            .seal_pause_managed(&source_sealing_operation_id)
            .expect("managed pause");
        drop(managed);
    }

    Fixture {
        root,
        world,
        registry,
        source_sealing_operation_id,
    }
}

fn export_candidate(fixture: &Fixture) -> PathBuf {
    let candidate = fixture.root.join("candidate");
    export_managed_source(
        ExportOptions {
            source_db: fixture.world.clone(),
            output_dir: candidate.clone(),
            profile: "WORLD_DATA".into(),
            producer_revision: "0123456789abcdef0123456789abcdef01234567".into(),
        },
        &fixture.registry,
        &fixture.source_sealing_operation_id,
    )
    .expect("managed candidate export");
    candidate
}

fn assert_bundle_error<T: std::fmt::Debug>(
    result: Result<T, realworld::bundle::BundleError>,
    expected: &str,
) {
    let error = result.expect_err("expected B4C2B rejection");
    assert_eq!(error.code(), expected);
}

fn world_control(path: &Path) -> Value {
    let connection = Connection::open(path).expect("control connection");
    let raw: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("control row");
    serde_json::from_str(&raw).expect("control JSON")
}

fn update_world_control(path: &Path, update: impl FnOnce(&mut Value)) {
    let connection = Connection::open(path).expect("control update connection");
    let raw: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("control row");
    let mut control: Value = serde_json::from_str(&raw).expect("control JSON");
    update(&mut control);
    connection
        .execute(
            "UPDATE control SET json=?1 WHERE id=0",
            params![serde_json::to_string(&control).expect("control JSON")],
        )
        .expect("control update");
}

fn registry_control_json(path: &Path) -> String {
    let connection = Connection::open(path).expect("registry control connection");
    connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("registry control row")
}

fn update_registry_control(path: &Path, update: impl FnOnce(&mut Value)) {
    let connection = Connection::open(path).expect("registry control update connection");
    let raw = registry_control_json(path);
    let mut control: Value = serde_json::from_str(&raw).expect("registry control JSON");
    update(&mut control);
    connection
        .execute(
            "UPDATE writer_control SET json=?1 WHERE id=0",
            params![serde_json::to_string(&control).expect("registry control JSON")],
        )
        .expect("registry control update");
}

fn snapshot_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, current: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(current).expect("read evidence directory") {
            let entry = entry.expect("evidence entry");
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .expect("relative evidence path")
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = fs::symlink_metadata(&path).expect("evidence metadata");
            if metadata.file_type().is_dir() {
                visit(root, &path, files);
            } else {
                assert!(metadata.file_type().is_file(), "regular evidence file");
                files.insert(relative, fs::read(&path).expect("evidence bytes"));
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileFamilyEntry {
    file_type: String,
    byte_length: u64,
    bytes: Vec<u8>,
}

fn file_family_snapshot(main: &Path) -> BTreeMap<String, FileFamilyEntry> {
    let mut snapshot = BTreeMap::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = if suffix.is_empty() {
            main.to_path_buf()
        } else {
            PathBuf::from(format!("{}{}", main.display(), suffix))
        };
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        let file_type = metadata.file_type();
        let (kind, bytes) = if file_type.is_file() {
            ("regular".to_owned(), fs::read(&path).expect("family bytes"))
        } else if file_type.is_symlink() {
            (
                "symlink".to_owned(),
                fs::read_link(&path)
                    .expect("family symlink")
                    .to_string_lossy()
                    .as_bytes()
                    .to_vec(),
            )
        } else if file_type.is_dir() {
            ("directory".to_owned(), Vec::new())
        } else {
            ("non-regular".to_owned(), Vec::new())
        };
        snapshot.insert(
            path.to_string_lossy().replace('\\', "/"),
            FileFamilyEntry {
                file_type: kind,
                byte_length: metadata.len(),
                bytes,
            },
        );
    }
    snapshot
}

fn write_evidence_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("evidence parent")).expect("evidence directory");
    fs::write(path, bytes).expect("evidence file");
}

fn inventory_text(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let lines = files
        .iter()
        .map(|(relative, bytes)| {
            format!(
                "{}\t{}\t{}",
                relative,
                bytes.len(),
                Sha256::digest(bytes)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            )
        })
        .collect::<Vec<_>>();
    lines.join("\n").into_bytes()
}

fn write_seal_evidence_snapshot(
    fixture: &Fixture,
    candidate: &Path,
    candidate_before: &BTreeMap<String, Vec<u8>>,
    world_before: &[u8],
    external_before: &[u8],
    authority_before: &[u8],
    transition: &realworld::TransitionReceipt,
    persisted: &SourceSealReceipt,
) {
    let Ok(raw_root) = env::var("WP5B4C2B_EVIDENCE_DIR") else {
        return;
    };
    let root = PathBuf::from(raw_root);
    fs::create_dir_all(&root).expect("S01 evidence root");
    let external_after = fs::read(external_registry_path(&fixture.world)).expect("external after");
    let world_after = fs::read(&fixture.world).expect("world after");
    let authority_after = fs::read(fixture.registry.path()).expect("authority after");
    let candidate_after = snapshot_files(candidate);

    write_evidence_file(&root, "source_before/world.sqlite", world_before);
    write_evidence_file(
        &root,
        "source_before/world.wp3c-registry.sqlite",
        external_before,
    );
    write_evidence_file(&root, "source_before/authority.sqlite", authority_before);
    write_evidence_file(&root, "source_after/world.sqlite", &world_after);
    write_evidence_file(
        &root,
        "source_after/world.wp3c-registry.sqlite",
        &external_after,
    );
    write_evidence_file(&root, "source_after/authority.sqlite", &authority_after);
    for (relative, bytes) in candidate_before {
        write_evidence_file(&root, &format!("candidate_before/{relative}"), bytes);
    }
    for (relative, bytes) in &candidate_after {
        write_evidence_file(&root, &format!("candidate_after/{relative}"), bytes);
    }
    write_evidence_file(
        &root,
        "candidate_before_inventory.tsv",
        &inventory_text(candidate_before),
    );
    write_evidence_file(
        &root,
        "candidate_after_inventory.tsv",
        &inventory_text(&candidate_after),
    );

    let control = fixture
        .registry
        .read_control()
        .expect("sealed control evidence");
    let (operation_phase, operation_request, operation_receipt) =
        registry_operation_row(fixture, &transition.operation_id);
    write_evidence_file(
        &root,
        "registry/control.json",
        &serde_json::to_vec_pretty(&control).expect("control JSON"),
    );
    write_evidence_file(
        &root,
        "registry/source_sealed_operation.json",
        &serde_json::to_vec_pretty(&json!({
            "operation_id": transition.operation_id,
            "phase": operation_phase,
            "request_json": serde_json::from_str::<Value>(&operation_request)
                .expect("request JSON"),
            "receipt_json": operation_receipt
                .as_deref()
                .map(|raw| serde_json::from_str::<Value>(raw).expect("receipt JSON")),
        }))
        .expect("operation JSON"),
    );
    write_evidence_file(
        &root,
        "registry/transition_receipt.json",
        &serde_json::to_vec_pretty(transition).expect("transition JSON"),
    );
    write_evidence_file(
        &root,
        "registry/source_seal_receipt.json",
        &serde_json::to_vec_pretty(persisted).expect("source receipt JSON"),
    );
    let bundle_manifest = manifest(candidate);
    write_evidence_file(
        &root,
        "bundle_validator_output.json",
        &serde_json::to_vec_pretty(&json!({
            "validator": "finalize_managed_source_seal exact candidate inventory and strict Bundle verification",
            "root_digest": bundle_manifest["root_digest"],
            "candidate_file_count": candidate_after.len(),
            "candidate_bytes_unchanged": candidate_before == &candidate_after,
            "source_world_bytes_unchanged": world_before == world_after.as_slice(),
            "source_external_registry_bytes_unchanged": external_before == external_after.as_slice(),
            "source_authority_bytes_after_commit": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&authority_after))),
            "receipt_bundle_digest": persisted.bundle_digest.clone(),
        }))
        .expect("validator JSON"),
    );
    write_evidence_file(
        &root,
        "README.txt",
        b"S01 optional evidence snapshot produced by the focused WP5B4C2B test.\nThe before/after source and candidate files are byte snapshots; registry JSON is the durable SEALED readback.\n",
    );
}

fn external_registry_path(world: &Path) -> PathBuf {
    world.with_file_name("world.wp3c-registry.sqlite")
}

fn immutable_source_snapshot(fixture: &Fixture) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    (
        fs::read(&fixture.world).expect("world bytes"),
        fs::read(external_registry_path(&fixture.world)).expect("external registry bytes"),
        fs::read(fixture.registry.path()).expect("authority registry bytes"),
    )
}

fn registry_operation_row(
    fixture: &Fixture,
    operation_id: &str,
) -> (String, String, Option<String>) {
    let connection = Connection::open(fixture.registry.path()).expect("authority connection");
    connection
        .query_row(
            "SELECT phase,request_json,receipt_json FROM transfer_operations WHERE operation_id=?1",
            params![operation_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("registry operation row")
}

fn source_seal_receipt(fixture: &Fixture, operation_id: &str) -> SourceSealReceipt {
    let (_, _, raw_receipt) = registry_operation_row(fixture, operation_id);
    let raw_receipt = raw_receipt.expect("persisted SourceSeal receipt");
    match serde_json::from_str::<TransferEvidence>(&raw_receipt).expect("receipt evidence") {
        TransferEvidence::SourceSeal(receipt) => receipt,
        other => panic!("unexpected receipt evidence: {other:?}"),
    }
}

fn source_phase_rows(fixture: &Fixture) -> Vec<(String, String)> {
    let connection = Connection::open(fixture.registry.path()).expect("authority connection");
    let mut statement = connection
        .prepare(
            "SELECT operation_id,phase FROM transfer_operations
             ORDER BY CAST(revision AS INTEGER),phase,operation_id",
        )
        .expect("operation query");
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("operation rows")
        .map(|row| row.expect("operation row"))
        .collect()
}

fn raw_registry_state(path: &Path) -> String {
    let connection = Connection::open(path).expect("raw registry connection");
    connection
        .query_row(
            "SELECT source_state FROM writer_control WHERE id=0",
            [],
            |row| row.get(0),
        )
        .expect("raw source state")
}

fn raw_operation_exists(path: &Path, operation_id: &str) -> bool {
    let connection = Connection::open(path).expect("raw operation connection");
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM transfer_operations WHERE operation_id=?1",
            params![operation_id],
            |row| row.get(0),
        )
        .expect("raw operation count");
    count == 1
}

fn manifest(candidate: &Path) -> Value {
    serde_json::from_slice(&fs::read(candidate.join("manifest.json")).expect("manifest bytes"))
        .expect("manifest JSON")
}

fn write_canonical(path: &Path, value: &Value) {
    fs::write(
        path,
        realworld::canonical_json(value).expect("canonical JSON"),
    )
    .expect("write canonical JSON");
}

fn mutate_integrity_digest(candidate: &Path, field: &str) {
    let integrity_path = candidate.join("sections/10_integrity.json");
    let mut integrity: Value =
        serde_json::from_slice(&fs::read(&integrity_path).expect("integrity"))
            .expect("integrity JSON");
    integrity["digests"][field] = Value::String(format!("sha256:{}", "f".repeat(64)));
    write_canonical(&integrity_path, &integrity);

    let mut envelope = manifest(candidate);
    let integrity_bytes = fs::read(&integrity_path).expect("mutated integrity bytes");
    let descriptors = envelope["manifest_core"]["sections"]
        .as_array_mut()
        .expect("section descriptors");
    let descriptor = descriptors
        .iter_mut()
        .find(|descriptor| descriptor["path"] == "sections/10_integrity.json")
        .expect("integrity descriptor");
    descriptor["byte_length"] = Value::String(integrity_bytes.len().to_string());
    descriptor["digest"] = Value::String(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&integrity_bytes))
    ));
    let root_digest = realworld::bundle::canonical_digest(&envelope["manifest_core"])
        .expect("mutated root digest");
    envelope["root_digest"] = Value::String(root_digest);
    write_canonical(&candidate.join("manifest.json"), &envelope);
}

fn mutate_object(candidate: &Path) {
    let object = snapshot_files(candidate)
        .into_iter()
        .find(|(path, _)| path.starts_with("objects/sha256/"))
        .map(|(path, bytes)| (candidate.join(path), bytes))
        .expect("candidate object");
    let mut bytes = object.1;
    bytes[0] ^= 0xff;
    fs::write(object.0, bytes).expect("mutate object");
}

fn mutate_manifest(candidate: &Path) {
    let mut envelope = manifest(candidate);
    envelope["root_digest"] = Value::String(format!("sha256:{}", "0".repeat(64)));
    write_canonical(&candidate.join("manifest.json"), &envelope);
}

fn assert_sealing(fixture: &Fixture) {
    let control = fixture.registry.read_control().expect("control");
    assert_eq!(control.state, AuthorityState::Sealing);
    assert_eq!(control.destination_state, DestinationState::Empty);
    let operation = fixture
        .registry
        .read_operation(&fixture.source_sealing_operation_id)
        .expect("sealing operation read")
        .expect("sealing operation");
    assert_eq!(operation.phase, TransferPhase::SourceSealing);
}

fn assert_sealed(fixture: &Fixture, source_sealed_operation_id: &str) -> SourceSealReceipt {
    let control = fixture.registry.read_control().expect("sealed control");
    assert_eq!(control.state, AuthorityState::Sealed);
    assert_eq!(control.destination_state, DestinationState::Empty);
    let operation = fixture
        .registry
        .read_operation(source_sealed_operation_id)
        .expect("sealed operation read")
        .expect("sealed operation");
    assert_eq!(operation.phase, TransferPhase::SourceSealed);
    let receipt = source_seal_receipt(fixture, source_sealed_operation_id);
    assert_eq!(
        receipt.source_sealing_operation_id,
        fixture.source_sealing_operation_id
    );
    receipt
}

#[test]
fn s01_valid_candidate_seals_source_durably() {
    let fixture = fixture("s01");
    let candidate = export_candidate(&fixture);
    let (world_before, external_before, authority_before) = immutable_source_snapshot(&fixture);
    let candidate_before = snapshot_files(&candidate);
    let source_sealed_operation_id = "source-sealed-wp5b4c2b";
    let receipt = finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        source_sealed_operation_id,
    )
    .expect("source seal finalization");
    assert_eq!(receipt.operation_id, source_sealed_operation_id);
    let persisted = assert_sealed(&fixture, source_sealed_operation_id);
    assert_eq!(
        persisted,
        source_seal_receipt(&fixture, source_sealed_operation_id)
    );
    assert_eq!(persisted.sealed_head, 0);
    let bundle_manifest = manifest(&candidate);
    assert_eq!(bundle_manifest["root_digest"], persisted.bundle_digest);
    assert_eq!(
        bundle_manifest["manifest_core"]["closure"]["event_head_seq"],
        "0"
    );
    let (world_after, external_after, _) = immutable_source_snapshot(&fixture);
    assert_eq!(world_before, world_after);
    assert_eq!(external_before, external_after);
    assert_eq!(candidate_before, snapshot_files(&candidate));
    write_seal_evidence_snapshot(
        &fixture,
        &candidate,
        &candidate_before,
        &world_before,
        &external_before,
        &authority_before,
        &receipt,
        &persisted,
    );
    eprintln!("S01 PASS durable SourceSealed receipt, unchanged source and candidate");
}

#[test]
fn s02_genesis_head_zero_is_sealed_without_fabricated_event() {
    let fixture = fixture("s02");
    let candidate = export_candidate(&fixture);
    assert_eq!(
        Connection::open(&fixture.world)
            .expect("world")
            .query_row("SELECT COUNT(*) FROM events", [], |row| row
                .get::<_, i64>(0),)
            .expect("event count"),
        0
    );
    finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        "source-sealed-s02",
    )
    .expect("genesis source seal");
    let receipt = assert_sealed(&fixture, "source-sealed-s02");
    assert_eq!(receipt.sealed_head, 0);
    eprintln!("S02 PASS head_seq=0 genesis/history closure preserved");
}

#[test]
fn s03_nonzero_head_keeps_digest_domains_distinct() {
    let fixture = nonzero_fixture("s03");
    let candidate = export_candidate(&fixture);
    let head = world_control(&fixture.world)["head_seq"]
        .as_str()
        .expect("head string")
        .parse::<u64>()
        .expect("head counter");
    assert!(head > 0, "fixture must contain a committed event");
    finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        "source-sealed-s03",
    )
    .expect("nonzero source seal");
    let receipt = assert_sealed(&fixture, "source-sealed-s03");
    let bundle_manifest = manifest(&candidate);
    assert_eq!(receipt.sealed_head, head);
    assert_eq!(
        bundle_manifest["manifest_core"]["closure"]["event_head_seq"],
        head.to_string()
    );
    assert_eq!(
        receipt.history_hash,
        bundle_manifest["manifest_core"]["closure"]["event_head_digest"]
    );
    assert_ne!(receipt.semantic_state_hash, receipt.history_hash);
    assert_ne!(receipt.bundle_digest, receipt.history_hash);
    assert_ne!(receipt.bundle_digest, receipt.semantic_state_hash);
    eprintln!("S03 PASS nonzero head and source/semantic/history/Bundle digests remain distinct");
}

#[test]
fn s04_active_uncertain_and_sealed_different_operation_fail_closed() {
    let active = active_fixture("s04-active");
    let before = immutable_source_snapshot(&active);
    assert_bundle_error(
        finalize_managed_source_seal(
            &active.world,
            active.root.join("missing-candidate"),
            &active.registry,
            &active.source_sealing_operation_id,
            "source-sealed-s04-active",
        ),
        "REGISTRY_STATE",
    );
    assert_eq!(before, immutable_source_snapshot(&active));

    let uncertain = fixture("s04-uncertain");
    let control = uncertain
        .registry
        .read_control()
        .expect("uncertain control");
    let binding = control.transfer_binding.clone().expect("sealing binding");
    uncertain
        .registry
        .mark_transfer_uncertain(
            &TransitionRequest::new_with_binding(
                "competing-uncertain-s04",
                control.writer_generation,
                control.revision,
                binding,
                json!({"reason":"s04"}),
            )
            .expect("uncertain request"),
        )
        .expect("mark uncertain");
    assert_bundle_error(
        finalize_managed_source_seal(
            &uncertain.world,
            uncertain.root.join("missing-candidate"),
            &uncertain.registry,
            &uncertain.source_sealing_operation_id,
            "source-sealed-s04-uncertain",
        ),
        "REGISTRY_STATE",
    );

    let sealed = fixture("s04-sealed");
    let candidate = export_candidate(&sealed);
    finalize_managed_source_seal(
        &sealed.world,
        &candidate,
        &sealed.registry,
        &sealed.source_sealing_operation_id,
        "source-sealed-s04-sealed",
    )
    .expect("initial seal");
    let before = immutable_source_snapshot(&sealed);
    assert_bundle_error(
        finalize_managed_source_seal(
            &sealed.world,
            &candidate,
            &sealed.registry,
            &sealed.source_sealing_operation_id,
            "different-sealed-operation",
        ),
        "REGISTRY_STATE",
    );
    assert_eq!(before, immutable_source_snapshot(&sealed));
    eprintln!("S04 PASS ACTIVE/uncertain/different SEALED operation rejected without mutation");
}

#[test]
fn s05_missing_operation_and_cross_world_candidate_fail_closed() {
    let missing_fixture = fixture("s05-missing");
    let candidate = export_candidate(&missing_fixture);
    let before = immutable_source_snapshot(&missing_fixture);
    assert_bundle_error(
        finalize_managed_source_seal(
            &missing_fixture.world,
            &candidate,
            &missing_fixture.registry,
            "missing-source-sealing-operation",
            "source-sealed-s05-missing",
        ),
        "REGISTRY_STATE",
    );
    assert_eq!(before, immutable_source_snapshot(&missing_fixture));

    let source_a = fixture("s05-a");
    let candidate_a = export_candidate(&source_a);
    let source_b = fixture("s05-b");
    let before_b = immutable_source_snapshot(&source_b);
    assert_bundle_error(
        finalize_managed_source_seal(
            &source_b.world,
            &candidate_a,
            &source_b.registry,
            &source_b.source_sealing_operation_id,
            "source-sealed-s05-cross-world",
        ),
        "DIGEST_MISMATCH",
    );
    assert_eq!(before_b, immutable_source_snapshot(&source_b));
    assert_sealing(&source_b);

    let dimensions = [
        ("transfer_id", json!("transfer-wp5b4c2b-tampered")),
        (
            "destination_instance_id",
            json!("device-wp5b4c2b-other-target"),
        ),
        ("offer_nonce", json!("offer-wp5b4c2b-tampered")),
        ("source_generation", json!(2)),
        ("target_generation", json!(2)),
        ("branch_id", json!("branch-wp5b4c2b-other")),
        ("source_instance_id", json!("device-wp5b4c2b-other-source")),
        ("revision", json!(2)),
    ];
    for (index, (dimension, replacement)) in dimensions.into_iter().enumerate() {
        let fixture = fixture(&format!("s05-binding-{index}"));
        let candidate = export_candidate(&fixture);
        let world_before = file_family_snapshot(&fixture.world);
        let external_before = file_family_snapshot(&external_registry_path(&fixture.world));
        let candidate_before = snapshot_files(&candidate);
        update_registry_control(&fixture.registry.path(), |control| {
            if dimension == "revision" {
                control["revision"] = replacement.clone();
            } else {
                control["transfer_binding"][dimension] = replacement.clone();
            }
        });
        let registry_before = file_family_snapshot(fixture.registry.path());
        let error = finalize_managed_source_seal(
            &fixture.world,
            &candidate,
            &fixture.registry,
            &fixture.source_sealing_operation_id,
            &format!("source-sealed-s05-binding-{index}"),
        )
        .expect_err("binding mutation must reject");
        assert_ne!(error.code(), "", "binding rejection must be explicit");
        assert_eq!("SEALING", raw_registry_state(fixture.registry.path()));
        assert!(!raw_operation_exists(
            fixture.registry.path(),
            &format!("source-sealed-s05-binding-{index}")
        ));
        assert_eq!(world_before, file_family_snapshot(&fixture.world));
        assert_eq!(
            external_before,
            file_family_snapshot(&external_registry_path(&fixture.world))
        );
        assert_eq!(candidate_before, snapshot_files(&candidate));
        assert_eq!(
            registry_before,
            file_family_snapshot(fixture.registry.path())
        );
    }

    for (index, source_operation_id) in ["missing-source-sealing-s05", "wrong-source-sealing-s05"]
        .into_iter()
        .enumerate()
    {
        let fixture = fixture(&format!("s05-source-op-{index}"));
        let candidate = export_candidate(&fixture);
        let world_before = file_family_snapshot(&fixture.world);
        let external_before = file_family_snapshot(&external_registry_path(&fixture.world));
        let candidate_before = snapshot_files(&candidate);
        let registry_before = file_family_snapshot(fixture.registry.path());
        let error = finalize_managed_source_seal(
            &fixture.world,
            &candidate,
            &fixture.registry,
            source_operation_id,
            &format!("source-sealed-s05-source-op-{index}"),
        )
        .expect_err("missing or wrong source operation must reject");
        assert_ne!(
            error.code(),
            "",
            "source-operation rejection must be explicit"
        );
        assert_eq!("SEALING", raw_registry_state(fixture.registry.path()));
        assert!(!raw_operation_exists(
            fixture.registry.path(),
            &format!("source-sealed-s05-source-op-{index}")
        ));
        assert_eq!(world_before, file_family_snapshot(&fixture.world));
        assert_eq!(
            external_before,
            file_family_snapshot(&external_registry_path(&fixture.world))
        );
        assert_eq!(candidate_before, snapshot_files(&candidate));
        assert_eq!(
            registry_before,
            file_family_snapshot(fixture.registry.path())
        );
    }
    eprintln!("S05 PASS complete binding and source-operation rejection matrix");
}

#[test]
fn s06_pause_marker_epoch_and_head_changes_are_rejected() {
    let marker = fixture("s06-marker");
    let marker_candidate = export_candidate(&marker);
    update_world_control(&marker.world, |control| {
        control["last_pause_reason"] = Value::String("authority_seal:other-operation".into());
    });
    assert_bundle_error(
        finalize_managed_source_seal(
            &marker.world,
            &marker_candidate,
            &marker.registry,
            &marker.source_sealing_operation_id,
            "source-sealed-s06-marker",
        ),
        "TRANSFER_MISMATCH",
    );
    assert_sealing(&marker);

    let epoch = fixture("s06-epoch");
    let epoch_candidate = export_candidate(&epoch);
    update_world_control(&epoch.world, |control| {
        let value = control["run_epoch"]
            .as_str()
            .expect("epoch")
            .parse::<u64>()
            .expect("epoch");
        control["run_epoch"] = Value::String((value + 1).to_string());
    });
    assert_bundle_error(
        finalize_managed_source_seal(
            &epoch.world,
            &epoch_candidate,
            &epoch.registry,
            &epoch.source_sealing_operation_id,
            "source-sealed-s06-epoch",
        ),
        "DIGEST_MISMATCH",
    );
    assert_sealing(&epoch);

    let head = fixture("s06-head");
    let head_candidate = export_candidate(&head);
    update_world_control(&head.world, |control| {
        control["head_seq"] = Value::String("1".into());
    });
    assert_bundle_error(
        finalize_managed_source_seal(
            &head.world,
            &head_candidate,
            &head.registry,
            &head.source_sealing_operation_id,
            "source-sealed-s06-head",
        ),
        "HISTORY_INVALID",
    );
    assert_sealing(&head);
    eprintln!("S06 PASS pause marker, stale epoch and changed head fail closed");
}

#[test]
fn s07_valid_but_wrong_semantic_history_and_bundle_digests_rejected() {
    for (index, field) in ["semantic_hash", "history_hash", "bundle_digest"]
        .into_iter()
        .enumerate()
    {
        let fixture = fixture(&format!("s07-{index}"));
        let candidate = export_candidate(&fixture);
        mutate_integrity_digest(&candidate, field);
        assert_bundle_error(
            finalize_managed_source_seal(
                &fixture.world,
                &candidate,
                &fixture.registry,
                &fixture.source_sealing_operation_id,
                &format!("source-sealed-s07-{index}"),
            ),
            "DIGEST_MISMATCH",
        );
        assert_sealing(&fixture);
    }
    eprintln!("S07 PASS independently valid wrong semantic/history/Bundle digests rejected");
}

#[test]
fn s08_candidate_object_section_manifest_and_extra_entry_rejected() {
    let mutations: [fn(&Path); 4] = [
        mutate_object,
        |candidate| {
            let section = candidate.join("sections/01_identity.json");
            let mut bytes = fs::read(&section).expect("identity section");
            bytes.push(b' ');
            fs::write(section, bytes).expect("mutate section");
        },
        mutate_manifest,
        |candidate| {
            fs::write(candidate.join("extra.txt"), b"undeclared").expect("extra candidate file");
        },
    ];
    for (index, mutation) in mutations.into_iter().enumerate() {
        let fixture = fixture(&format!("s08-{index}"));
        let candidate = export_candidate(&fixture);
        mutation(&candidate);
        let expected = if index == 3 {
            "UNDECLARED_ENTRY"
        } else {
            "DIGEST_MISMATCH"
        };
        assert_bundle_error(
            finalize_managed_source_seal(
                &fixture.world,
                &candidate,
                &fixture.registry,
                &fixture.source_sealing_operation_id,
                &format!("source-sealed-s08-{index}"),
            ),
            expected,
        );
        assert_sealing(&fixture);
    }
    eprintln!("S08 PASS candidate object/section/manifest/extra-entry tampering rejected");
}

#[test]
fn s09_sqlite_file_family_sidecars_fail_before_world_open() {
    for (index, (database, suffix)) in [
        ("world", "-wal"),
        ("world", "-shm"),
        ("world", "-journal"),
        ("external", "-wal"),
        ("external", "-shm"),
        ("external", "-journal"),
    ]
    .into_iter()
    .enumerate()
    {
        let fixture = fixture(&format!("s09-sidecar-{index}"));
        let candidate = export_candidate(&fixture);
        let main = if database == "world" {
            fixture.world.clone()
        } else {
            external_registry_path(&fixture.world)
        };
        let sidecar_path = PathBuf::from(format!("{}{}", main.display(), suffix));
        let sidecar_bytes = format!("unsafe {database} sqlite sidecar {suffix}").into_bytes();
        fs::write(&sidecar_path, &sidecar_bytes).expect("sidecar");
        let world_before = file_family_snapshot(&fixture.world);
        let external_before = file_family_snapshot(&external_registry_path(&fixture.world));
        let authority_before = file_family_snapshot(fixture.registry.path());
        let candidate_before = snapshot_files(&candidate);
        assert_bundle_error(
            finalize_managed_source_seal(
                &fixture.world,
                &candidate,
                &fixture.registry,
                &fixture.source_sealing_operation_id,
                &format!("source-sealed-s09-{index}"),
            ),
            "SOURCE_FILE_FAMILY_UNCERTAIN",
        );
        assert_eq!(world_before, file_family_snapshot(&fixture.world));
        assert_eq!(
            external_before,
            file_family_snapshot(&external_registry_path(&fixture.world))
        );
        assert_eq!(
            authority_before,
            file_family_snapshot(fixture.registry.path())
        );
        assert_eq!(candidate_before, snapshot_files(&candidate));
        assert_sealing(&fixture);
    }

    for (index, database) in ["world", "external"].into_iter().enumerate() {
        let fixture = fixture(&format!("s09-unsafe-main-{index}"));
        let candidate = export_candidate(&fixture);
        let main = if database == "world" {
            fixture.world.clone()
        } else {
            external_registry_path(&fixture.world)
        };
        let backup = PathBuf::from(format!("{}.regular-backup", main.display()));
        fs::rename(&main, &backup).expect("move regular main aside");
        fs::create_dir(&main).expect("unsafe main directory");
        let world_before = file_family_snapshot(&fixture.world);
        let external_before = file_family_snapshot(&external_registry_path(&fixture.world));
        let authority_before = file_family_snapshot(fixture.registry.path());
        let candidate_before = snapshot_files(&candidate);
        assert_bundle_error(
            finalize_managed_source_seal(
                &fixture.world,
                &candidate,
                &fixture.registry,
                &fixture.source_sealing_operation_id,
                &format!("source-sealed-s09-unsafe-{index}"),
            ),
            "UNSAFE_PATH",
        );
        assert_eq!(world_before, file_family_snapshot(&fixture.world));
        assert_eq!(
            external_before,
            file_family_snapshot(&external_registry_path(&fixture.world))
        );
        assert_eq!(
            authority_before,
            file_family_snapshot(fixture.registry.path())
        );
        assert_eq!(candidate_before, snapshot_files(&candidate));
        fs::remove_dir(&main).expect("remove unsafe main directory");
        fs::rename(&backup, &main).expect("restore regular main");
        assert_sealing(&fixture);
    }
    eprintln!("S09 PASS complete world/external file-family and unsafe-main matrix");
}

#[test]
fn s10_same_operation_retry_after_sealed_is_idempotent() {
    let fixture = fixture("s10");
    let candidate = export_candidate(&fixture);
    let sealed_operation = "source-sealed-s10";
    let first = finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        sealed_operation,
    )
    .expect("first seal");
    let before_source = immutable_source_snapshot(&fixture);
    let before_candidate = snapshot_files(&candidate);
    let before_revision = fixture.registry.read_control().expect("control").revision;
    let second = finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        sealed_operation,
    )
    .expect("idempotent sealed retry");
    assert_eq!(first, second);
    assert_eq!(
        before_revision,
        fixture.registry.read_control().expect("control").revision
    );
    assert_eq!(before_source, immutable_source_snapshot(&fixture));
    assert_eq!(before_candidate, snapshot_files(&candidate));
    eprintln!("S10 PASS SEALED retry returned same committed receipt without mutation");
}

#[test]
fn s10b_sealed_retry_rejects_each_tampered_control_evidence_field() {
    for field in [
        "sealed_head",
        "semantic_state_hash",
        "history_hash",
        "bundle_digest",
    ] {
        let fixture = fixture(&format!("s10b-{field}"));
        let candidate = export_candidate(&fixture);
        let sealed_operation = format!("source-sealed-s10b-{field}");
        finalize_managed_source_seal(
            &fixture.world,
            &candidate,
            &fixture.registry,
            &fixture.source_sealing_operation_id,
            &sealed_operation,
        )
        .expect("initial seal");
        let world_before = fs::read(&fixture.world).expect("world before tamper retry");
        let external_before =
            fs::read(external_registry_path(&fixture.world)).expect("external before tamper retry");
        let candidate_before = snapshot_files(&candidate);
        update_registry_control(&fixture.registry.path(), |control| {
            let value = &mut control["transfer_binding"][field];
            if field == "sealed_head" {
                *value = json!(value.as_u64().expect("sealed head") + 1);
            } else {
                *value = Value::String(format!("sha256:{}", "f".repeat(64)));
            }
        });
        let injected_control = registry_control_json(&fixture.registry.path());
        let authority_before = file_family_snapshot(fixture.registry.path());
        assert_bundle_error(
            finalize_managed_source_seal(
                &fixture.world,
                &candidate,
                &fixture.registry,
                &fixture.source_sealing_operation_id,
                &sealed_operation,
            ),
            "CORRUPT_STATE",
        );
        assert_eq!(
            injected_control,
            registry_control_json(&fixture.registry.path())
        );
        assert_eq!(
            authority_before,
            file_family_snapshot(fixture.registry.path())
        );
        assert_eq!(
            world_before,
            fs::read(&fixture.world).expect("world after tamper retry")
        );
        assert_eq!(
            external_before,
            fs::read(external_registry_path(&fixture.world)).expect("external after tamper retry")
        );
        assert_eq!(candidate_before, snapshot_files(&candidate));
    }
    eprintln!("S10b PASS SEALED retry rejects each tampered control evidence field");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
#[ignore = "spawned with --ignored by the source seal parent fixture"]
fn child_s11_seal() {
    let gate = child_value("WP5B4C2B_CHILD_GATE");
    assert!(
        gate == "PRE_REGISTRY_COMMIT" || gate == "POST_REGISTRY_COMMIT_PRE_REPLY",
        "unknown S11 gate: {gate}"
    );
    let key = AuthorityKey::new(
        child_value("WP5B4C2B_CHILD_DEVICE"),
        child_value("WP5B4C2B_CHILD_WORLD_ID"),
        child_value("WP5B4C2B_CHILD_BRANCH_ID"),
    )
    .expect("child authority key");
    let registry = AuthorityRegistry::open_existing(&child_path("WP5B4C2B_CHILD_ROOT"), key)
        .expect("child source registry");
    let outcome = match finalize_managed_source_seal(
        &child_path("WP5B4C2B_CHILD_WORLD"),
        &child_path("WP5B4C2B_CHILD_CANDIDATE"),
        &registry,
        &child_value("WP5B4C2B_CHILD_SOURCE_OP"),
        &child_value("WP5B4C2B_CHILD_SEALED_OP"),
    ) {
        Ok(_) => "SEALED_OK".to_owned(),
        Err(error) => error.code().to_owned(),
    };
    fs::write(child_path("WP5B4C2B_CHILD_RESULT"), outcome).expect("child result");
}

#[test]
fn s11_precommit_failure_then_durable_retry_has_one_seal() {
    #[cfg(not(all(feature = "fault-injection", debug_assertions)))]
    {
        let fixture = fixture("s11-default");
        let candidate = export_candidate(&fixture);
        let first = finalize_managed_source_seal(
            &fixture.world,
            &candidate,
            &fixture.registry,
            &fixture.source_sealing_operation_id,
            "source-sealed-s11-default",
        )
        .expect("default source seal");
        let second = finalize_managed_source_seal(
            &fixture.world,
            &candidate,
            &fixture.registry,
            &fixture.source_sealing_operation_id,
            "source-sealed-s11-default",
        )
        .expect("default retry");
        assert_eq!(first, second);
        assert_eq!(source_phase_rows(&fixture).len(), 2);
        eprintln!("S11 PASS default build preserves durable retry idempotency");
    }

    #[cfg(all(feature = "fault-injection", debug_assertions))]
    {
        let fixture = fixture("s11");
        let candidate = export_candidate(&fixture);
        let world_before = file_family_snapshot(&fixture.world);
        let external_before = file_family_snapshot(&external_registry_path(&fixture.world));
        let authority_before = fs::read(fixture.registry.path()).expect("authority before S11");
        let candidate_before = snapshot_files(&candidate);
        let precommit_ready = fixture.root.join("s11-precommit-ready");
        let precommit_result = fixture.root.join("s11-precommit-result");
        let precommit_release = fixture.root.join("s11-precommit-release");
        let precommit_child = spawn_seal_fault_child(
            &fixture,
            &candidate,
            "PRE_REGISTRY_COMMIT",
            "source-sealed-s11",
            &precommit_ready,
            &precommit_result,
            &precommit_release,
        );
        kill_after_child_ack(precommit_child, &precommit_ready, &precommit_result);
        assert_sealing(&fixture);
        assert!(
            fixture
                .registry
                .read_operation("source-sealed-s11")
                .expect("precommit operation lookup")
                .is_none()
        );
        assert_eq!(world_before, file_family_snapshot(&fixture.world));
        assert_eq!(
            external_before,
            file_family_snapshot(&external_registry_path(&fixture.world))
        );
        assert_eq!(
            authority_before,
            fs::read(fixture.registry.path()).expect("authority after precommit crash")
        );
        assert_eq!(candidate_before, snapshot_files(&candidate));

        let postcommit_ready = fixture.root.join("s11-postcommit-ready");
        let postcommit_result = fixture.root.join("s11-postcommit-result");
        let postcommit_release = fixture.root.join("s11-postcommit-release");
        let postcommit_child = spawn_seal_fault_child(
            &fixture,
            &candidate,
            "POST_REGISTRY_COMMIT_PRE_REPLY",
            "source-sealed-s11",
            &postcommit_ready,
            &postcommit_result,
            &postcommit_release,
        );
        kill_after_child_ack(postcommit_child, &postcommit_ready, &postcommit_result);
        let _committed = assert_sealed(&fixture, "source-sealed-s11");
        assert_eq!(world_before, file_family_snapshot(&fixture.world));
        assert_eq!(
            external_before,
            file_family_snapshot(&external_registry_path(&fixture.world))
        );
        assert_eq!(candidate_before, snapshot_files(&candidate));
        let first = finalize_managed_source_seal(
            &fixture.world,
            &candidate,
            &fixture.registry,
            &fixture.source_sealing_operation_id,
            "source-sealed-s11",
        )
        .expect("postcommit retry after child crash");
        let second = finalize_managed_source_seal(
            &fixture.world,
            &candidate,
            &fixture.registry,
            &fixture.source_sealing_operation_id,
            "source-sealed-s11",
        )
        .expect("second postcommit retry");
        assert_eq!(first, second);
        assert_eq!(
            source_phase_rows(&fixture),
            vec![
                (
                    fixture.source_sealing_operation_id.clone(),
                    "SOURCE_SEALING".into()
                ),
                ("source-sealed-s11".into(), "SOURCE_SEALED".into()),
            ]
        );
        eprintln!(
            "S11 PASS child crash before commit and after durable commit both retry without double seal"
        );
    }
}

#[test]
fn s12_competing_registry_transition_wins_or_final_seal_is_rejected() {
    #[cfg(not(all(feature = "fault-injection", debug_assertions)))]
    {
        let fixture = fixture("s12");
        let candidate = export_candidate(&fixture);
        let before_world = fs::read(&fixture.world).expect("world before competitor");
        let control = fixture.registry.read_control().expect("control");
        let binding = control.transfer_binding.clone().expect("sealing binding");
        fixture
            .registry
            .mark_transfer_uncertain(
                &TransitionRequest::new_with_binding(
                    "competing-transition-s12",
                    control.writer_generation,
                    control.revision,
                    binding,
                    json!({"reason":"competing registry transition"}),
                )
                .expect("competing request"),
            )
            .expect("competing transition");
        assert_bundle_error(
            finalize_managed_source_seal(
                &fixture.world,
                &candidate,
                &fixture.registry,
                &fixture.source_sealing_operation_id,
                "source-sealed-s12",
            ),
            "REGISTRY_STATE",
        );
        assert_eq!(
            before_world,
            fs::read(&fixture.world).expect("world after competitor")
        );
        assert!(
            fixture
                .registry
                .read_operation("source-sealed-s12")
                .expect("sealed operation lookup")
                .is_none()
        );
        eprintln!("S12 PASS competing Registry transition prevents a second accepted seal");
    }

    #[cfg(all(feature = "fault-injection", debug_assertions))]
    {
        let competitor_wins = fixture("s12-competitor-wins");
        let competitor_candidate = export_candidate(&competitor_wins);
        let competitor_world_before = file_family_snapshot(&competitor_wins.world);
        let competitor_external_before =
            file_family_snapshot(&external_registry_path(&competitor_wins.world));
        let competitor_candidate_before = snapshot_files(&competitor_candidate);
        let pre_ready = competitor_wins.root.join("s12-pre-ready");
        let pre_result = competitor_wins.root.join("s12-pre-result");
        let pre_release = competitor_wins.root.join("s12-pre-release");
        let pre_child = spawn_seal_fault_child(
            &competitor_wins,
            &competitor_candidate,
            "PRE_REGISTRY_COMMIT",
            "source-sealed-s12-pre",
            &pre_ready,
            &pre_result,
            &pre_release,
        );
        wait_for_file(&pre_ready);
        assert!(
            !pre_result.exists(),
            "S12 child result must be absent at PRE gate"
        );
        let control = competitor_wins
            .registry
            .read_control()
            .expect("S12 pre control");
        let binding = control.transfer_binding.clone().expect("S12 pre binding");
        competitor_wins
            .registry
            .mark_transfer_uncertain(
                &TransitionRequest::new_with_binding(
                    "competing-transition-s12-pre",
                    control.writer_generation,
                    control.revision,
                    binding,
                    json!({"reason":"competing registry transition at PRE gate"}),
                )
                .expect("S12 pre competitor request"),
            )
            .expect("S12 pre competitor transition");
        let child_outcome = release_child(pre_child, &pre_release, &pre_result);
        assert!(
            child_outcome == "STALE_REVISION" || child_outcome == "REGISTRY_STATE",
            "stale child outcome: {child_outcome}"
        );
        assert!(
            competitor_wins
                .registry
                .read_operation("competing-transition-s12-pre")
                .expect("S12 pre competing operation")
                .is_some()
        );
        assert!(
            competitor_wins
                .registry
                .read_operation("source-sealed-s12-pre")
                .expect("S12 pre source-sealed lookup")
                .is_none()
        );
        assert_eq!(
            competitor_wins
                .registry
                .read_control()
                .expect("S12 pre final control")
                .state,
            AuthorityState::TransferUncertain
        );
        assert_eq!(
            competitor_world_before,
            file_family_snapshot(&competitor_wins.world)
        );
        assert_eq!(
            competitor_external_before,
            file_family_snapshot(&external_registry_path(&competitor_wins.world))
        );
        assert_eq!(
            competitor_candidate_before,
            snapshot_files(&competitor_candidate)
        );

        let final_wins = fixture("s12-final-wins");
        let final_candidate = export_candidate(&final_wins);
        let final_world_before = file_family_snapshot(&final_wins.world);
        let final_external_before =
            file_family_snapshot(&external_registry_path(&final_wins.world));
        let final_candidate_before = snapshot_files(&final_candidate);
        let stale_control = final_wins
            .registry
            .read_control()
            .expect("S12 post control");
        let stale_binding = stale_control
            .transfer_binding
            .clone()
            .expect("S12 post binding");
        let post_ready = final_wins.root.join("s12-post-ready");
        let post_result = final_wins.root.join("s12-post-result");
        let post_release = final_wins.root.join("s12-post-release");
        let post_child = spawn_seal_fault_child(
            &final_wins,
            &final_candidate,
            "PRE_REGISTRY_COMMIT",
            "source-sealed-s12-post",
            &post_ready,
            &post_result,
            &post_release,
        );
        wait_for_file(&post_ready);
        assert!(
            !post_result.exists(),
            "S12 post child result must be absent at PRE gate"
        );
        assert_eq!(
            release_child(post_child, &post_release, &post_result),
            "SEALED_OK"
        );
        assert_sealed(&final_wins, "source-sealed-s12-post");
        let authority_after_seal =
            fs::read(final_wins.registry.path()).expect("S12 post authority after seal");
        let stale_error = final_wins
            .registry
            .mark_transfer_uncertain(
                &TransitionRequest::new_with_binding(
                    "competing-transition-s12-post",
                    stale_control.writer_generation,
                    stale_control.revision,
                    stale_binding,
                    json!({"reason":"stale competitor after final seal"}),
                )
                .expect("S12 post stale request"),
            )
            .expect_err("stale competitor must lose after final seal");
        assert!(
            stale_error.code() == "STALE_REVISION" || stale_error.code() == "REGISTRY_STATE",
            "unexpected stale competitor outcome: {}",
            stale_error.code()
        );
        assert!(
            final_wins
                .registry
                .read_operation("competing-transition-s12-post")
                .expect("S12 post competing operation")
                .is_none()
        );
        assert_eq!(
            authority_after_seal,
            fs::read(final_wins.registry.path())
                .expect("S12 post authority after stale competitor")
        );
        assert_eq!(final_world_before, file_family_snapshot(&final_wins.world));
        assert_eq!(
            final_external_before,
            file_family_snapshot(&external_registry_path(&final_wins.world))
        );
        assert_eq!(final_candidate_before, snapshot_files(&final_candidate));
        eprintln!("S12 PASS PRE-gated competing transition and opposite final-seal ordering");
    }
}

#[test]
fn s13_sealed_source_has_no_grant_activation_or_release_and_is_not_writable() {
    let fixture = fixture("s13");
    let candidate = export_candidate(&fixture);
    let source_before = fs::read(&fixture.world).expect("world before sealed boundary");
    finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        "source-sealed-s13",
    )
    .expect("seal source");
    assert_eq!(
        source_phase_rows(&fixture),
        vec![
            (
                fixture.source_sealing_operation_id.clone(),
                "SOURCE_SEALING".into()
            ),
            ("source-sealed-s13".into(), "SOURCE_SEALED".into()),
        ]
    );
    assert!(Runtime::open_managed(&fixture.world, fixture.registry.clone()).is_err());
    assert_eq!(
        source_before,
        fs::read(&fixture.world).expect("world after sealed boundary")
    );
    eprintln!(
        "S13 PASS only SourceSealed exists; no grant/activation/release and writer is fenced"
    );
}

#[test]
fn s14_legacy_export_regression_remains_available() {
    let root = std::env::temp_dir().join(format!("realworld-wp5b4c2b-s14-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("legacy root");
    let source = root.join("world.sqlite");
    let output = root.join("bundle");
    let runtime = Runtime::create_administration_scenario(&source, 17, MockScenario::default())
        .expect("legacy world");
    drop(runtime);
    export(ExportOptions {
        source_db: source,
        output_dir: output.clone(),
        profile: "WORLD_DATA".into(),
        producer_revision: "0123456789abcdef0123456789abcdef01234567".into(),
    })
    .expect("legacy export");
    assert!(output.join("manifest.json").is_file());
    let _ = fs::remove_dir_all(&root);
    eprintln!("S14 PASS legacy export regression remains available");
}
