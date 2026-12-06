#[cfg(all(feature = "fault-injection", debug_assertions))]
#[path = "support/managed_child.rs"]
mod managed_child;
#[cfg(all(feature = "fault-injection", debug_assertions))]
use managed_child::{BoundedCommand, ManagedChild};

use realworld::bundle::{
    ExportOptions, export, export_managed_source, finalize_managed_source_seal,
    issue_managed_transfer_grant_verified,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    AuthorityState, DestinationBootstrap, DestinationOffer, DestinationState, MockScenario,
    Runtime, SourceSealReceipt, TransferEvidence, TransferPhase, TransitionRequest,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::{
    env,
    process::Command,
    thread,
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    world: PathBuf,
    registry: AuthorityRegistry,
    offer: DestinationOffer,
    source_sealing_operation_id: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn fixture(label: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c1-{label}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("fixture root");
    let world = root.join("world.sqlite");
    let runtime = Runtime::create_administration_scenario(&world, 17, MockScenario::default())
        .expect("world fixture");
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

    let key = AuthorityKey::new("device-wp5b4c2c1", world_id, branch_id).expect("source key");
    let registry = AuthorityRegistry::initialize_new_world(
        root.join("authority"),
        key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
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

    let target_key = AuthorityKey::new(
        "device-wp5b4c2c1-target",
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
    let source_sealing_operation_id = "source-sealing-wp5b4c2c1".to_owned();
    let offer = DestinationOffer::new(
        "transfer-wp5b4c2c1",
        key.device_instance_id(),
        "device-wp5b4c2c1-target",
        "offer-wp5b4c2c1",
        key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    target
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-wp5b4c2c1", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist offer");
    let control = registry.read_control().expect("source control");
    let binding = realworld::TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        control.writer_generation,
        offer.target_generation,
    )
    .expect("binding");
    let mut managed = Runtime::open_managed(&world, registry.clone()).expect("managed open");
    registry
        .transition_source_with_offer(
            &TransitionRequest::new_with_binding(
                source_sealing_operation_id.clone(),
                control.writer_generation,
                control.revision,
                binding,
                json!({"reason":"wp5b4c2c1 test"}),
            )
            .expect("source sealing request")
            .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
            .expect("source sealing evidence"),
        )
        .expect("source enters sealing");
    managed
        .seal_pause_managed(&source_sealing_operation_id)
        .expect("managed pause");
    drop(managed);

    Fixture {
        root,
        world,
        registry,
        offer,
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

fn snapshot_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, current: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(current).expect("evidence directory") {
            let path = entry.expect("evidence entry").path();
            let relative = path
                .strip_prefix(root)
                .expect("relative path")
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = fs::symlink_metadata(&path).expect("evidence metadata");
            if metadata.file_type().is_dir() {
                visit(root, &path, files);
            } else {
                assert!(metadata.file_type().is_file(), "regular evidence file");
                files.insert(relative, fs::read(path).expect("evidence bytes"));
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FamilyEntry {
    file_type: String,
    byte_length: u64,
    bytes: Vec<u8>,
}

fn family_snapshot(main: &Path) -> BTreeMap<String, FamilyEntry> {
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
            ("regular".into(), fs::read(&path).expect("family bytes"))
        } else if file_type.is_dir() {
            ("directory".into(), Vec::new())
        } else if file_type.is_symlink() {
            (
                "symlink".into(),
                fs::read_link(&path)
                    .expect("family link")
                    .to_string_lossy()
                    .as_bytes()
                    .to_vec(),
            )
        } else {
            ("non-regular".into(), Vec::new())
        };
        snapshot.insert(
            path.to_string_lossy().replace('\\', "/"),
            FamilyEntry {
                file_type: kind,
                byte_length: metadata.len(),
                bytes,
            },
        );
    }
    snapshot
}

fn external_registry_path(world: &Path) -> PathBuf {
    world.with_file_name("world.wp3c-registry.sqlite")
}

fn persisted_offer(fixture: &Fixture) -> DestinationOffer {
    let connection = Connection::open(fixture.registry.path()).expect("authority connection");
    let raw: String = connection
        .query_row(
            "SELECT request_json FROM transfer_operations WHERE operation_id=?1",
            params![fixture.source_sealing_operation_id],
            |row| row.get(0),
        )
        .expect("source sealing request");
    let request: Value = serde_json::from_str(&raw).expect("request JSON");
    serde_json::from_value(request["evidence"]["value"].clone())
        .expect("destination offer evidence")
}

fn persisted_source_seal_receipt(fixture: &Fixture, operation_id: &str) -> SourceSealReceipt {
    let connection = Connection::open(fixture.registry.path()).expect("authority connection");
    let raw: String = connection
        .query_row(
            "SELECT receipt_json FROM transfer_operations WHERE operation_id=?1",
            params![operation_id],
            |row| row.get(0),
        )
        .expect("source seal receipt");
    match serde_json::from_str::<TransferEvidence>(&raw).expect("receipt evidence") {
        TransferEvidence::SourceSeal(receipt) => receipt,
        other => panic!("unexpected evidence: {other:?}"),
    }
}

fn manifest_root(candidate: &Path) -> String {
    serde_json::from_slice::<Value>(&fs::read(candidate.join("manifest.json")).expect("manifest"))
        .expect("manifest JSON")["root_digest"]
        .as_str()
        .expect("root digest")
        .to_owned()
}

fn registry_operation_ids(fixture: &Fixture) -> Vec<String> {
    let connection = Connection::open(fixture.registry.path()).expect("authority connection");
    let mut statement = connection
        .prepare("SELECT operation_id FROM transfer_operations ORDER BY operation_id")
        .expect("operation list");
    statement
        .query_map([], |row| row.get(0))
        .expect("operation rows")
        .collect::<Result<Vec<String>, _>>()
        .expect("operation ids")
}

fn grant_bytes(grant: &realworld::TransferGrant) -> Vec<u8> {
    realworld::canonical_json(&serde_json::to_value(grant).expect("grant value"))
        .expect("canonical grant JSON")
}

fn sealed_fixture(
    label: &str,
) -> (
    Fixture,
    PathBuf,
    String,
    BTreeMap<String, Vec<u8>>,
    Vec<String>,
) {
    let fixture = fixture(label);
    let candidate = export_candidate(&fixture);
    let source_sealed_operation_id = format!("source-sealed-{label}");
    finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .expect("source seal");
    let authority_root = fixture.registry.path().parent().expect("authority parent");
    let authority_snapshot = snapshot_files(authority_root);
    let operation_ids = registry_operation_ids(&fixture);
    (
        fixture,
        candidate,
        source_sealed_operation_id,
        authority_snapshot,
        operation_ids,
    )
}

fn active_fixture(label: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c1-{label}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("active fixture root");
    let world = root.join("world.sqlite");
    let runtime = Runtime::create_administration_scenario(&world, 17, MockScenario::default())
        .expect("active world fixture");
    let identity = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("active world identity");
    let world_id = identity["world_identity"]["world_id"]
        .as_str()
        .expect("active world id")
        .to_owned();
    let branch_id = identity["world_identity"]["branch_id"]
        .as_str()
        .expect("active branch id")
        .to_owned();
    drop(runtime);

    let key =
        AuthorityKey::new("device-wp5b4c2c1-active", world_id, branch_id).expect("active key");
    let registry = AuthorityRegistry::initialize_new_world(
        root.join("authority"),
        key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("active registry");
    let connection = Connection::open(&world).expect("active marker connection");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params!["authority_contract_version", "wp5b3b/managed"],
        )
        .expect("active contract marker");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params!["authority_key_digest", key.key_digest()],
        )
        .expect("active key marker");
    drop(connection);

    let offer = DestinationOffer::new(
        "transfer-wp5b4c2c1-active",
        key.device_instance_id(),
        "device-wp5b4c2c1-active-target",
        "offer-wp5b4c2c1-active",
        key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("active offer");
    Fixture {
        root,
        world,
        registry,
        offer,
        source_sealing_operation_id: "source-sealing-wp5b4c2c1-active".into(),
    }
}

fn update_registry_control(fixture: &Fixture, update: impl FnOnce(&mut Value)) {
    let connection =
        Connection::open(fixture.registry.path()).expect("registry control connection");
    let raw: String = connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("registry control JSON");
    let mut control: Value = serde_json::from_str(&raw).expect("registry control value");
    update(&mut control);
    let state = control["state"].as_str().expect("registry state");
    let destination_state = control["destination_state"]
        .as_str()
        .expect("registry destination state");
    let generation = control["writer_generation"]
        .as_u64()
        .expect("registry generation")
        .to_string();
    let revision = control["revision"]
        .as_u64()
        .expect("registry revision")
        .to_string();
    connection
        .execute(
            "UPDATE writer_control
             SET json=?1, source_state=?2, destination_state=?3, writer_generation=?4, revision=?5
             WHERE id=0",
            params![
                serde_json::to_string(&control).expect("registry control JSON"),
                state,
                destination_state,
                generation,
                revision,
            ],
        )
        .expect("registry control update");
}

fn append_file(path: &Path, bytes: &[u8]) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("append drift file");
    file.write_all(bytes).expect("append drift bytes");
}

fn mutate_candidate_object(candidate: &Path) {
    let (path, mut bytes) = snapshot_files(candidate)
        .into_iter()
        .find(|(path, bytes)| path.starts_with("objects/sha256/") && !bytes.is_empty())
        .map(|(path, bytes)| (candidate.join(path), bytes))
        .expect("candidate object");
    bytes[0] ^= 0xff;
    fs::write(path, bytes).expect("mutate candidate object");
}

fn mutate_candidate_section(candidate: &Path) {
    let path = candidate.join("sections/01_identity.json");
    let mut bytes = fs::read(&path).expect("candidate section");
    bytes.push(b' ');
    fs::write(path, bytes).expect("mutate candidate section");
}

fn mutate_candidate_manifest(candidate: &Path) {
    let path = candidate.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).expect("candidate manifest"))
        .expect("candidate manifest JSON");
    manifest["root_digest"] = Value::String(format!("sha256:{}", "0".repeat(64)));
    fs::write(
        path,
        realworld::canonical_json(&manifest).expect("candidate manifest JSON"),
    )
    .expect("mutate candidate manifest");
}

fn mutate_candidate_extra(candidate: &Path) {
    fs::write(candidate.join("extra.txt"), b"undeclared").expect("candidate extra");
}

fn assert_rejected_with_operation_ids(
    fixture: &Fixture,
    candidate: &Path,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    offer: DestinationOffer,
) {
    let source_before = family_snapshot(&fixture.world);
    let external_before = family_snapshot(&external_registry_path(&fixture.world));
    let authority_root = fixture.registry.path().parent().expect("authority parent");
    let authority_before = snapshot_files(authority_root);
    let candidate_before = snapshot_files(candidate);
    let operations_before = registry_operation_ids(fixture);

    let error = issue_managed_transfer_grant_verified(
        &fixture.world,
        candidate,
        &fixture.registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        offer,
    )
    .expect_err("negative matrix case must reject");
    assert!(!error.code().is_empty());
    assert_eq!(source_before, family_snapshot(&fixture.world));
    assert_eq!(
        external_before,
        family_snapshot(&external_registry_path(&fixture.world))
    );
    assert_eq!(authority_before, snapshot_files(authority_root));
    assert_eq!(candidate_before, snapshot_files(candidate));
    assert_eq!(operations_before, registry_operation_ids(fixture));
}

fn assert_rejected_without_mutation(
    fixture: &Fixture,
    candidate: &Path,
    source_sealed_operation_id: &str,
    offer: DestinationOffer,
) {
    assert_rejected_with_operation_ids(
        fixture,
        candidate,
        &fixture.source_sealing_operation_id,
        source_sealed_operation_id,
        offer,
    );
}

fn snapshot_descriptor(files: &BTreeMap<String, Vec<u8>>) -> Value {
    let entries = files.iter().map(|(path, bytes)| {
        (
            path.clone(),
            json!({
                "file_type": "regular",
                "byte_length": bytes.len(),
                "sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
            }),
        )
    });
    Value::Object(entries.collect())
}

fn family_descriptor(files: &BTreeMap<String, FamilyEntry>) -> Value {
    let entries = files.iter().map(|(path, entry)| {
        (
            path.clone(),
            json!({
                "file_type": entry.file_type,
                "byte_length": entry.byte_length,
                "sha256": if entry.bytes.is_empty() {
                    Value::Null
                } else {
                    Value::String(format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&entry.bytes))))
                },
            }),
        )
    });
    Value::Object(entries.collect())
}

fn write_state_snapshot(fixture: &Fixture, candidate: &Path, label: &str, stage: &str) {
    let Ok(evidence_root) = std::env::var("WP5B4C2C1_EVIDENCE_DIR") else {
        return;
    };
    let directory = PathBuf::from(evidence_root).join(label);
    fs::create_dir_all(&directory).expect("snapshot directory");
    let control = fixture.registry.read_control().expect("snapshot control");
    let value = json!({
        "schema": "wp5b4c2c1/s01-state-snapshot/1",
        "label": label,
        "stage": stage,
        "control": control,
        "operation_ids": registry_operation_ids(fixture),
        "world_file_family": family_descriptor(&family_snapshot(&fixture.world)),
        "external_registry_file_family": family_descriptor(&family_snapshot(&external_registry_path(&fixture.world))),
        "authority_file_family": snapshot_descriptor(&snapshot_files(fixture.registry.path().parent().expect("authority parent"))),
        "candidate_files": snapshot_descriptor(&snapshot_files(candidate)),
    });
    fs::write(
        directory.join(format!("{stage}.json")),
        serde_json::to_vec_pretty(&value).expect("snapshot JSON"),
    )
    .expect("snapshot bytes");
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
fn spawn_g09_child(
    fixture: &Fixture,
    candidate: &Path,
    source_sealed_operation_id: &str,
    ready: &Path,
    release: &Path,
    result: &Path,
) -> ManagedChild {
    let key = fixture.registry.key();
    let mut command = Command::new(env::current_exe().expect("grant test executable"));
    command
        .arg("--ignored")
        .arg("--exact")
        .arg("child_g09_grant")
        .arg("--nocapture")
        .env(
            "WP5B4C2C1_CHILD_ROOT",
            fixture.registry.root().display().to_string(),
        )
        .env("WP5B4C2C1_CHILD_DEVICE", key.device_instance_id())
        .env("WP5B4C2C1_CHILD_WORLD_ID", key.world_id())
        .env("WP5B4C2C1_CHILD_BRANCH_ID", key.branch_id())
        .env("WP5B4C2C1_CHILD_WORLD", fixture.world.display().to_string())
        .env("WP5B4C2C1_CHILD_CANDIDATE", candidate.display().to_string())
        .env(
            "WP5B4C2C1_CHILD_SOURCE_OP",
            fixture.source_sealing_operation_id.as_str(),
        )
        .env("WP5B4C2C1_CHILD_SEALED_OP", source_sealed_operation_id)
        .env("WP5B4C2C1_CHILD_READY", ready.display().to_string())
        .env("WP5B4C2C1_CHILD_RELEASE", release.display().to_string())
        .env("WP5B4C2C1_CHILD_RESULT", result.display().to_string())
        .env("WP5B4C2C1_GRANT_FAULT_GATE", "PRE_FINAL_READBACK")
        .env("WP5B4C2C1_GRANT_FAULT_READY", ready.display().to_string())
        .env(
            "WP5B4C2C1_GRANT_FAULT_RELEASE",
            release.display().to_string(),
        );
    command.spawn_bounded().expect("spawn G09 child process")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn release_g09_child(child: ManagedChild, release: &Path, result: &Path) -> String {
    fs::write(release, b"release").expect("release G09 child");
    let output = child.wait_with_output().expect("wait for G09 child");
    assert!(
        output.status.success(),
        "G09 child failed: status={:?} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    wait_for_file(result);
    fs::read_to_string(result).expect("G09 child result")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
#[ignore = "spawned with --ignored by the transfer grant parent fixture"]
fn child_g09_grant() {
    let key = AuthorityKey::new(
        child_value("WP5B4C2C1_CHILD_DEVICE"),
        child_value("WP5B4C2C1_CHILD_WORLD_ID"),
        child_value("WP5B4C2C1_CHILD_BRANCH_ID"),
    )
    .expect("child key");
    let registry = AuthorityRegistry::open_existing(&child_path("WP5B4C2C1_CHILD_ROOT"), key)
        .expect("child registry");
    let outcome = match issue_managed_transfer_grant_verified(
        &child_path("WP5B4C2C1_CHILD_WORLD"),
        &child_path("WP5B4C2C1_CHILD_CANDIDATE"),
        &registry,
        &child_value("WP5B4C2C1_CHILD_SOURCE_OP"),
        &child_value("WP5B4C2C1_CHILD_SEALED_OP"),
        registry
            .read_control()
            .expect("child control")
            .transfer_binding
            .as_ref()
            .map(|binding| {
                DestinationOffer::new(
                    binding.transfer_id.clone(),
                    binding.source_instance_id.clone(),
                    binding.destination_instance_id.clone(),
                    binding.offer_nonce.clone(),
                    binding.branch_id.clone(),
                    binding.target_generation,
                    AUTHORITY_REGISTRY_VERSION,
                )
                .expect("child offer")
            })
            .expect("child binding"),
    ) {
        Ok(_) => "OK".to_owned(),
        Err(error) => error.code().to_owned(),
    };
    fs::write(child_path("WP5B4C2C1_CHILD_READY"), b"child-result-ready")
        .expect("child ready fallback");
    fs::write(child_path("WP5B4C2C1_CHILD_RESULT"), outcome).expect("child result");
}

#[test]
fn g01_valid_sealed_source_returns_exact_typed_grant() {
    let fixture = fixture("g01");
    let candidate = export_candidate(&fixture);
    let source_sealed_operation_id = "source-sealed-g01";
    finalize_managed_source_seal(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        source_sealed_operation_id,
    )
    .expect("source seal");

    let control = fixture.registry.read_control().expect("sealed control");
    assert_eq!(control.state, AuthorityState::Sealed);
    assert_eq!(control.destination_state, DestinationState::Empty);
    let persisted_offer = persisted_offer(&fixture);
    let persisted_receipt = persisted_source_seal_receipt(&fixture, source_sealed_operation_id);
    let grant = issue_managed_transfer_grant_verified(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        source_sealed_operation_id,
        persisted_offer.clone(),
    )
    .expect("verified TransferGrant");

    assert_eq!(
        grant.binding,
        control.transfer_binding.expect("sealed binding")
    );
    assert_eq!(grant.offer, persisted_offer);
    assert_eq!(
        grant.source_seal_operation_id,
        fixture.source_sealing_operation_id
    );
    assert_eq!(grant.source_seal_receipt, persisted_receipt);
    assert_eq!(
        grant.source_seal_receipt.bundle_digest,
        manifest_root(&candidate)
    );
    assert_eq!(grant.phase, TransferPhase::SourceSealed);
    assert_eq!(
        fixture
            .registry
            .read_operation(source_sealed_operation_id)
            .expect("sealed operation")
            .expect("sealed operation")
            .phase,
        TransferPhase::SourceSealed
    );
    assert_eq!(fixture.offer, grant.offer);
}

#[test]
fn g02_repeat_issue_is_byte_identical_and_read_only() {
    let (fixture, candidate, source_sealed_operation_id, authority_before, operations_before) =
        sealed_fixture("g02");
    let source_before = family_snapshot(&fixture.world);
    let external_before = family_snapshot(&external_registry_path(&fixture.world));
    let candidate_before = snapshot_files(&candidate);
    write_state_snapshot(&fixture, &candidate, "g02", "before");

    let first = issue_managed_transfer_grant_verified(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        &source_sealed_operation_id,
        fixture.offer.clone(),
    )
    .expect("first verified grant");
    let first_bytes = grant_bytes(&first);
    let second = issue_managed_transfer_grant_verified(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        &source_sealed_operation_id,
        fixture.offer.clone(),
    )
    .expect("repeat verified grant");
    write_state_snapshot(&fixture, &candidate, "g02", "after");

    assert_eq!(first_bytes, grant_bytes(&second));
    assert_eq!(source_before, family_snapshot(&fixture.world));
    assert_eq!(
        external_before,
        family_snapshot(&external_registry_path(&fixture.world))
    );
    assert_eq!(candidate_before, snapshot_files(&candidate));
    assert_eq!(
        authority_before,
        snapshot_files(fixture.registry.path().parent().unwrap())
    );
    assert_eq!(operations_before, registry_operation_ids(&fixture));
}

#[test]
fn g10_success_preserves_sealed_empty_and_has_no_destination_work() {
    let (fixture, candidate, source_sealed_operation_id, authority_before, operations_before) =
        sealed_fixture("g10");
    let source_before = family_snapshot(&fixture.world);
    let external_before = family_snapshot(&external_registry_path(&fixture.world));
    let candidate_before = snapshot_files(&candidate);
    write_state_snapshot(&fixture, &candidate, "g10", "before");

    let grant = issue_managed_transfer_grant_verified(
        &fixture.world,
        &candidate,
        &fixture.registry,
        &fixture.source_sealing_operation_id,
        &source_sealed_operation_id,
        fixture.offer.clone(),
    )
    .expect("verified grant");

    let control = fixture.registry.read_control().expect("final control");
    write_state_snapshot(&fixture, &candidate, "g10", "after");
    assert_eq!(control.state, AuthorityState::Sealed);
    assert_eq!(control.destination_state, DestinationState::Empty);
    assert_eq!(grant.phase, TransferPhase::SourceSealed);
    assert!(!candidate.join("transfer_grant.json").exists());
    assert_eq!(operations_before, registry_operation_ids(&fixture));
    assert_eq!(
        authority_before,
        snapshot_files(fixture.registry.path().parent().unwrap())
    );
    assert_eq!(source_before, family_snapshot(&fixture.world));
    assert_eq!(
        external_before,
        family_snapshot(&external_registry_path(&fixture.world))
    );
    assert_eq!(candidate_before, snapshot_files(&candidate));
}

#[test]
fn g03_wrong_offer_fields_fail_closed_without_mutation() {
    let cases: [(&str, fn(&mut DestinationOffer)); 4] = [
        ("nonce", |offer: &mut DestinationOffer| {
            offer.offer_nonce.push_str("-wrong");
        }),
        ("target", |offer: &mut DestinationOffer| {
            offer.destination_instance_id = "device-wp5b4c2c1-other".into();
        }),
        ("content", |offer: &mut DestinationOffer| {
            offer.protocol_version = "r1.authority-registry/invalid".into();
        }),
        ("transfer", |offer: &mut DestinationOffer| {
            offer.transfer_id.push_str("-wrong");
        }),
    ];
    for (label, mutate) in cases {
        let (fixture, candidate, source_sealed_operation_id, _, _) =
            sealed_fixture(&format!("g03-{label}"));
        let mut offer = fixture.offer.clone();
        mutate(&mut offer);
        assert_rejected_without_mutation(&fixture, &candidate, &source_sealed_operation_id, offer);
    }
}

#[test]
fn g04_wrong_operation_ids_fail_closed_without_mutation() {
    let cases = [
        (
            "sealing",
            "source-sealing-wp5b4c2c1-wrong",
            "source-sealed-g04-sealing",
        ),
        (
            "sealed",
            "source-sealing-wp5b4c2c1",
            "source-sealed-wp5b4c2c1-wrong",
        ),
    ];
    for (label, sealing_id, sealed_id) in cases {
        let (fixture, candidate, source_sealed_operation_id, _, _) =
            sealed_fixture(&format!("g04-{label}"));
        let call_sealing_id = if label == "sealing" {
            sealing_id
        } else {
            fixture.source_sealing_operation_id.as_str()
        };
        let call_sealed_id = if label == "sealing" {
            &source_sealed_operation_id
        } else {
            sealed_id
        };
        assert_rejected_with_operation_ids(
            &fixture,
            &candidate,
            call_sealing_id,
            call_sealed_id,
            fixture.offer.clone(),
        );
    }
}

#[test]
fn g05_candidate_manifest_object_section_and_extra_mutations_fail_closed() {
    let mutations: [(&str, fn(&Path)); 4] = [
        ("manifest", mutate_candidate_manifest),
        ("object", mutate_candidate_object),
        ("section", mutate_candidate_section),
        ("extra", mutate_candidate_extra),
    ];
    for (label, mutate) in mutations {
        let (fixture, candidate, source_sealed_operation_id, _, _) =
            sealed_fixture(&format!("g05-{label}"));
        mutate(&candidate);
        assert_rejected_without_mutation(
            &fixture,
            &candidate,
            &source_sealed_operation_id,
            fixture.offer.clone(),
        );
    }
}

#[test]
fn g06_source_world_and_sqlite_family_drift_fail_closed() {
    let cases: [(&str, fn(&Fixture)); 2] = [
        ("world", |fixture| {
            append_file(&fixture.world, b"wp5b4c2c1-world-drift")
        }),
        ("external", |fixture| {
            append_file(
                &external_registry_path(&fixture.world),
                b"wp5b4c2c1-external-drift",
            )
        }),
    ];
    for (label, mutate) in cases {
        let (fixture, candidate, source_sealed_operation_id, _, _) =
            sealed_fixture(&format!("g06-{label}"));
        mutate(&fixture);
        assert_rejected_without_mutation(
            &fixture,
            &candidate,
            &source_sealed_operation_id,
            fixture.offer.clone(),
        );
    }
}

#[test]
fn g07_non_sealed_or_non_empty_registry_states_reject_without_mutation() {
    let fixture = fixture("g07-sealing");
    let candidate = export_candidate(&fixture);
    assert_rejected_without_mutation(
        &fixture,
        &candidate,
        "source-sealed-g07-sealing",
        fixture.offer.clone(),
    );

    let fixture = active_fixture("g07-active");
    let candidate = fixture.root.join("candidate");
    fs::create_dir_all(&candidate).expect("active candidate");
    assert_rejected_without_mutation(
        &fixture,
        &candidate,
        "source-sealed-g07-active",
        fixture.offer.clone(),
    );

    let (fixture, candidate, source_sealed_operation_id, _, _) = sealed_fixture("g07-uncertain");
    let control = fixture.registry.read_control().expect("uncertain control");
    fixture
        .registry
        .mark_transfer_uncertain(
            &TransitionRequest::new_with_binding(
                "transfer-uncertain-g07",
                control.writer_generation,
                control.revision,
                control.transfer_binding.clone().expect("uncertain binding"),
                json!({"reason":"g07"}),
            )
            .expect("uncertain request"),
        )
        .expect("mark uncertain");
    assert_rejected_without_mutation(
        &fixture,
        &candidate,
        &source_sealed_operation_id,
        fixture.offer.clone(),
    );

    let (fixture, candidate, source_sealed_operation_id, _, _) = sealed_fixture("g07-destination");
    let control = fixture
        .registry
        .read_control()
        .expect("destination control");
    fixture
        .registry
        .mark_transfer_uncertain(
            &TransitionRequest::new_with_binding(
                "transfer-uncertain-g07-destination",
                control.writer_generation,
                control.revision,
                control
                    .transfer_binding
                    .clone()
                    .expect("destination binding"),
                json!({"reason":"g07 destination"}),
            )
            .expect("destination uncertain request"),
        )
        .expect("mark destination uncertain");
    let destination_offer = DestinationOffer::new(
        "destination-offer-g07",
        "other-source-g07",
        fixture.registry.key().device_instance_id(),
        "destination-nonce-g07",
        fixture.registry.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("nonempty destination offer");
    update_registry_control(&fixture, |control| {
        control["destination_state"] = json!("OFFERED");
        control["destination_offer"] = serde_json::to_value(destination_offer).unwrap();
    });
    assert_rejected_without_mutation(
        &fixture,
        &candidate,
        &source_sealed_operation_id,
        fixture.offer.clone(),
    );
}

#[test]
fn g08_binding_generation_branch_head_and_digest_drift_fail_closed() {
    let cases: [(&str, fn(&mut Value)); 4] = [
        ("generation", |control| {
            control["transfer_binding"]["source_generation"] = json!(999);
        }),
        ("branch", |control| {
            control["transfer_binding"]["branch_id"] = json!("branch-g08-tampered");
        }),
        ("head", |control| {
            control["transfer_binding"]["sealed_head"] = json!(1);
        }),
        ("digest", |control| {
            control["transfer_binding"]["bundle_digest"] =
                json!(format!("sha256:{}", "0".repeat(64)));
        }),
    ];
    for (label, mutate) in cases {
        let (fixture, candidate, source_sealed_operation_id, _, _) =
            sealed_fixture(&format!("g08-{label}"));
        update_registry_control(&fixture, mutate);
        assert_rejected_without_mutation(
            &fixture,
            &candidate,
            &source_sealed_operation_id,
            fixture.offer.clone(),
        );
    }
}

#[test]
fn g09_competing_registry_readback_is_rejected_or_stale_competitor_loses() {
    #[cfg(not(all(feature = "fault-injection", debug_assertions)))]
    {
        let (fixture, candidate, source_sealed_operation_id, _, _) = sealed_fixture("g09-default");
        write_state_snapshot(&fixture, &candidate, "g09-default", "before");
        issue_managed_transfer_grant_verified(
            &fixture.world,
            &candidate,
            &fixture.registry,
            &fixture.source_sealing_operation_id,
            &source_sealed_operation_id,
            fixture.offer.clone(),
        )
        .expect("default build grant");
        write_state_snapshot(&fixture, &candidate, "g09-default", "after");
    }

    #[cfg(all(feature = "fault-injection", debug_assertions))]
    {
        let (race_fixture, candidate, source_sealed_operation_id, _, _) =
            sealed_fixture("g09-race");
        write_state_snapshot(&race_fixture, &candidate, "g09-race", "before");
        let ready = race_fixture.root.join("g09-ready");
        let release = race_fixture.root.join("g09-release");
        let result = race_fixture.root.join("g09-result");
        let child = spawn_g09_child(
            &race_fixture,
            &candidate,
            &source_sealed_operation_id,
            &ready,
            &release,
            &result,
        );
        wait_for_file(&ready);
        assert!(
            !result.exists(),
            "child must be blocked before final readback"
        );
        let control = race_fixture.registry.read_control().expect("race control");
        let binding = control.transfer_binding.clone().expect("race binding");
        let competitor = TransitionRequest::new_with_binding(
            "competing-transition-g09",
            control.writer_generation,
            control.revision,
            binding,
            json!({"reason":"g09 competitor before final readback"}),
        )
        .expect("race competitor request");
        race_fixture
            .registry
            .mark_transfer_uncertain(&competitor)
            .expect("race competitor transition");
        assert_eq!(
            release_g09_child(child, &release, &result),
            "REGISTRY_STATE"
        );
        write_state_snapshot(&race_fixture, &candidate, "g09-race", "after");
        assert_eq!(
            race_fixture
                .registry
                .read_control()
                .expect("race final control")
                .state,
            AuthorityState::TransferUncertain
        );
        assert!(
            race_fixture
                .registry
                .read_operation("source-sealed-g09-race")
                .expect("race sealed operation")
                .is_some()
        );
        assert!(
            race_fixture
                .registry
                .read_operation("competing-transition-g09")
                .expect("race competitor operation")
                .is_some()
        );
        assert!(!candidate.join("transfer_grant.json").exists());

        let final_wins = fixture("g09-stale-after-return");
        let final_candidate = export_candidate(&final_wins);
        let stale_control = final_wins.registry.read_control().expect("stale control");
        let stale_binding = stale_control
            .transfer_binding
            .clone()
            .expect("stale binding");
        let sealed_id = "source-sealed-g09-stale";
        finalize_managed_source_seal(
            &final_wins.world,
            &final_candidate,
            &final_wins.registry,
            &final_wins.source_sealing_operation_id,
            sealed_id,
        )
        .expect("stale ordering seal");
        issue_managed_transfer_grant_verified(
            &final_wins.world,
            &final_candidate,
            &final_wins.registry,
            &final_wins.source_sealing_operation_id,
            sealed_id,
            final_wins.offer.clone(),
        )
        .expect("grant before stale competitor");
        let authority_before = snapshot_files(final_wins.registry.path().parent().unwrap());
        let stale_error = final_wins
            .registry
            .mark_transfer_uncertain(
                &TransitionRequest::new_with_binding(
                    "stale-competitor-g09",
                    stale_control.writer_generation,
                    stale_control.revision,
                    stale_binding,
                    json!({"reason":"g09 stale competitor after return"}),
                )
                .expect("stale competitor request"),
            )
            .expect_err("stale competitor must lose after grant return");
        assert!(matches!(
            stale_error.code(),
            "STALE_REVISION" | "REGISTRY_STATE"
        ));
        assert_eq!(
            authority_before,
            snapshot_files(final_wins.registry.path().parent().unwrap())
        );
        assert_eq!(
            final_wins
                .registry
                .read_control()
                .expect("stale final control")
                .state,
            AuthorityState::Sealed
        );
    }
}

#[allow(dead_code)]
fn _independent_snapshot_shape(fixture: &Fixture, candidate: &Path) {
    let _ = (
        family_snapshot(&fixture.world),
        family_snapshot(&external_registry_path(&fixture.world)),
        family_snapshot(fixture.registry.path()),
        snapshot_files(candidate),
    );
}

#[test]
fn g11_legacy_export_regression_does_not_produce_managed_grant() {
    let root = std::env::temp_dir().join(format!("realworld-wp5b4c2c1-g11-{}", std::process::id()));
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
    assert!(!output.join("transfer_grant.json").exists());
    let _ = fs::remove_dir_all(root);
}
