#[cfg(all(feature = "fault-injection", debug_assertions))]
#[path = "support/managed_child.rs"]
mod managed_child;
#[cfg(all(feature = "fault-injection", debug_assertions))]
use managed_child::{BoundedCommand, ManagedChild};

use realworld::bundle::{
    ExportOptions, export_managed_source, finalize_managed_source_seal,
    issue_managed_transfer_grant_verified,
};
use realworld::bundle_import::{
    ImportOptions, import, prepare_managed_destination_verified,
    verify_managed_destination_prepared,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, ActivationReceipt, AuthContext, AuthorityBootstrap, AuthorityKey,
    AuthorityRegistry, DestinationBootstrap, DestinationOffer, DestinationState, MockScenario,
    ProbeImportRecord, ProbeStatus, Runtime, TransferEvidence, TransitionRequest, canonical_json,
};
use rusqlite::{Connection, OpenFlags, params};
#[cfg(all(feature = "fault-injection", debug_assertions))]
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::{
    io::Write,
    process::{Command, Output},
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    world: PathBuf,
    candidate: PathBuf,
    source_registry: AuthorityRegistry,
    destination_registry: AuthorityRegistry,
    offer: DestinationOffer,
    source_sealing_operation_id: String,
    source_sealed_operation_id: String,
    target_parent: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(&self.target_parent);
    }
}

fn fixture(label: &str) -> Fixture {
    fixture_with_external(label, true)
}

fn fixture_without_external(label: &str) -> Fixture {
    fixture_with_external(label, false)
}

fn fixture_with_external(label: &str, with_external: bool) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c2-{label}-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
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

    let source_key =
        AuthorityKey::new("device-wp5b4c2c2-source", world_id, branch_id).expect("source key");
    let source_registry = AuthorityRegistry::initialize_new_world(
        root.join("authority"),
        source_key.clone(),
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
            params!["authority_key_digest", source_key.key_digest()],
        )
        .expect("managed key marker");
    drop(connection);

    let destination_key = AuthorityKey::new(
        "device-wp5b4c2c2-target",
        source_key.world_id().to_owned(),
        source_key.branch_id().to_owned(),
    )
    .expect("destination key");
    let destination_registry = AuthorityRegistry::initialize_destination(
        root.join("authority"),
        destination_key,
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let source_sealing_operation_id = "source-sealing-wp5b4c2c2".to_owned();
    let offer = DestinationOffer::new(
        "transfer-wp5b4c2c2",
        source_key.device_instance_id(),
        "device-wp5b4c2c2-target",
        "offer-wp5b4c2c2",
        source_key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    destination_registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-wp5b4c2c2", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist offer");
    let control = source_registry.read_control().expect("source control");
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
    let mut managed = Runtime::open_managed(&world, source_registry.clone()).expect("managed open");
    source_registry
        .transition_source_with_offer(
            &TransitionRequest::new_with_binding(
                source_sealing_operation_id.clone(),
                control.writer_generation,
                control.revision,
                binding,
                json!({"reason":"wp5b4c2c2 test"}),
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

    if !with_external {
        let external = world.with_file_name("world.wp3c-registry.sqlite");
        fs::remove_file(&external).expect("remove optional external registry");
    }

    let candidate = root.join("candidate");
    export_managed_source(
        ExportOptions {
            source_db: world.clone(),
            output_dir: candidate.clone(),
            profile: "WORLD_DATA".into(),
            producer_revision: "0123456789abcdef0123456789abcdef01234567".into(),
        },
        &source_registry,
        &source_sealing_operation_id,
    )
    .expect("managed candidate export");
    let source_sealed_operation_id = "source-sealed-wp5b4c2c2".to_owned();
    finalize_managed_source_seal(
        &world,
        &candidate,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .expect("source seal");

    let target_parent = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c2-target-parent-{label}-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&target_parent).expect("target parent");
    Fixture {
        root,
        world,
        candidate,
        source_registry,
        destination_registry,
        offer,
        source_sealing_operation_id,
        source_sealed_operation_id,
        target_parent,
    }
}

fn unique_suffix() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos()
}

fn target_dir(fixture: &Fixture, name: &str) -> PathBuf {
    fixture.target_parent.join(name)
}

fn external_registry_path(world: &Path) -> PathBuf {
    world.with_file_name("world.wp3c-registry.sqlite")
}

#[cfg(windows)]
fn create_file_symlink(source: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(source, link)
}

#[cfg(unix)]
fn create_file_symlink(source: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, link)
}

#[cfg(windows)]
fn create_dir_symlink(source: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(source, link)
}

#[cfg(unix)]
fn create_dir_symlink(source: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, link)
}

/// Remove a link entry that points at a directory.
///
/// The entry itself is a symlink, not a directory, so the removal primitive
/// differs per platform: Windows deletes the reparse point with
/// `remove_dir`, while on Unix `remove_dir` is `rmdir(2)` and fails with
/// `ENOTDIR` on a symlink, so the link must be unlinked instead. Neither
/// variant follows the link, which is what P11 needs to prove that the
/// rejected backing tree survives.
#[cfg(windows)]
fn remove_dir_symlink(link: &Path) -> std::io::Result<()> {
    fs::remove_dir(link)
}

#[cfg(unix)]
fn remove_dir_symlink(link: &Path) -> std::io::Result<()> {
    fs::remove_file(link)
}

fn prepare(
    fixture: &Fixture,
    operation_id: &str,
    target: &Path,
) -> realworld::bundle_import::ManagedDestinationPrepareReport {
    let grant = grant(fixture);
    prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        operation_id,
        target,
    )
    .expect("managed prepare")
}

fn grant(fixture: &Fixture) -> realworld::TransferGrant {
    issue_managed_transfer_grant_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        fixture.offer.clone(),
    )
    .expect("verified grant")
}

fn manifest(candidate: &Path) -> Value {
    serde_json::from_slice(&fs::read(candidate.join("manifest.json")).expect("manifest bytes"))
        .expect("manifest JSON")
}

fn write_canonical(path: &Path, value: &Value) {
    fs::write(path, canonical_json(value).expect("canonical JSON")).expect("write canonical JSON");
}

fn rewrite_section_and_manifest(
    candidate: &Path,
    section_path: &str,
    mutate: impl FnOnce(&mut Value),
) {
    let section = candidate.join(section_path);
    let mut value: Value =
        serde_json::from_slice(&fs::read(&section).expect("section bytes")).expect("section JSON");
    mutate(&mut value);
    write_canonical(&section, &value);
    let bytes = fs::read(&section).expect("rewritten section bytes");
    let mut envelope = manifest(candidate);
    let descriptors = envelope["manifest_core"]["sections"]
        .as_array_mut()
        .expect("section descriptors");
    let descriptor = descriptors
        .iter_mut()
        .find(|descriptor| descriptor["path"] == section_path)
        .expect("section descriptor");
    descriptor["byte_length"] = json!(bytes.len().to_string());
    descriptor["digest"] = json!(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&bytes))
    ));
    envelope["root_digest"] = json!(
        realworld::bundle::canonical_digest(&envelope["manifest_core"])
            .expect("rewritten root digest")
    );
    write_canonical(&candidate.join("manifest.json"), &envelope);
}

fn mutate_candidate_for_p05(candidate: &Path, mutation: &str) {
    match mutation {
        "manifest-root" => {
            let mut envelope = manifest(candidate);
            envelope["root_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
            write_canonical(&candidate.join("manifest.json"), &envelope);
        }
        "object-bytes" => {
            let object = snapshot_files(candidate)
                .into_iter()
                .find(|(path, bytes)| path.starts_with("objects/sha256/") && !bytes.is_empty())
                .map(|(path, mut bytes)| {
                    bytes[0] ^= 0xff;
                    (candidate.join(path), bytes)
                })
                .expect("non-empty candidate object");
            fs::write(object.0, object.1).expect("mutate candidate object");
        }
        "section-bytes" => {
            let section = candidate.join("sections/01_identity.json");
            let mut bytes = fs::read(&section).expect("identity section");
            bytes.push(b' ');
            fs::write(section, bytes).expect("mutate candidate section");
        }
        "extra-file" => {
            fs::write(candidate.join("unexpected.txt"), b"undeclared")
                .expect("extra candidate file");
        }
        "missing-file" => {
            fs::remove_file(candidate.join("sections/01_identity.json"))
                .expect("remove candidate section");
        }
        "profile-mismatch" => {
            let mut envelope = manifest(candidate);
            envelope["manifest_core"]["profile"] = json!("NOT_WORLD_DATA");
            envelope["root_digest"] = json!(
                realworld::bundle::canonical_digest(&envelope["manifest_core"])
                    .expect("profile root digest")
            );
            write_canonical(&candidate.join("manifest.json"), &envelope);
        }
        "identity-world-mismatch" => {
            rewrite_section_and_manifest(candidate, "sections/01_identity.json", |section| {
                section["identity"]["world_id"] = json!("world-mismatch");
            });
        }
        "identity-branch-mismatch" => {
            rewrite_section_and_manifest(candidate, "sections/01_identity.json", |section| {
                section["identity"]["branch_id"] = json!("branch-mismatch");
            });
        }
        _ => unreachable!("unknown P05 mutation: {mutation}"),
    }
}

fn snapshot_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, current: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(current).expect("snapshot directory") {
            let path = entry.expect("snapshot entry").path();
            let relative = path
                .strip_prefix(root)
                .expect("snapshot relative")
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = fs::symlink_metadata(&path).expect("snapshot metadata");
            if metadata.file_type().is_dir() {
                visit(root, &path, files);
            } else {
                assert!(metadata.file_type().is_file(), "regular snapshot file");
                files.insert(relative, fs::read(path).expect("snapshot bytes"));
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn snapshot_summary(snapshot: &BTreeMap<String, Vec<u8>>) -> Value {
    let mut digest_input = Vec::new();
    let files = snapshot
        .iter()
        .map(|(path, bytes)| {
            digest_input.extend_from_slice(path.as_bytes());
            digest_input.push(0);
            digest_input.extend_from_slice(bytes);
            digest_input.push(0);
            (
                path.clone(),
                json!({
                    "byte_length": bytes.len(),
                    "sha256": digest_bytes(bytes),
                }),
            )
        })
        .collect::<Map<String, Value>>();
    json!({
        "file_count": snapshot.len(),
        "tree_sha256": digest_bytes(&digest_input),
        "files": files,
    })
}

fn path_summary(path: &Path) -> Value {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => snapshot_summary(&snapshot_files(path)),
        Ok(metadata) if metadata.file_type().is_symlink() => json!({
            "exists": true,
            "kind": "symlink",
            "target": fs::read_link(path)
                .ok()
                .map(|value| value.to_string_lossy().into_owned()),
        }),
        Ok(metadata) => json!({
            "exists": true,
            "kind": "other",
            "file_type": format!("{:?}", metadata.file_type()),
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            json!({"exists": false})
        }
        Err(error) => json!({
            "exists": false,
            "error": error.to_string(),
        }),
    }
}

fn disk_tree_summary(path: &Path) -> Value {
    fn visit(root: &Path, current: &Path, entries: &mut BTreeMap<String, Value>) {
        let metadata = fs::symlink_metadata(current).expect("tree metadata");
        let relative = current
            .strip_prefix(root)
            .expect("tree relative")
            .to_string_lossy()
            .replace('\\', "/");
        let relative = if relative.is_empty() {
            ".".to_owned()
        } else {
            relative
        };
        let file_type = metadata.file_type();
        if file_type.is_dir() {
            entries.insert(relative, json!({"kind": "directory"}));
            let mut children = fs::read_dir(current)
                .expect("tree directory")
                .map(|entry| entry.expect("tree entry").path())
                .collect::<Vec<_>>();
            children.sort();
            for child in children {
                visit(root, &child, entries);
            }
        } else if file_type.is_symlink() {
            entries.insert(
                relative,
                json!({
                    "kind": "symlink",
                    "target": fs::read_link(current)
                        .expect("symlink target")
                        .to_string_lossy(),
                }),
            );
        } else if file_type.is_file() {
            let bytes = fs::read(current).expect("tree file");
            entries.insert(
                relative,
                json!({
                    "kind": "file",
                    "byte_length": bytes.len(),
                    "sha256": digest_bytes(&bytes),
                }),
            );
        } else {
            entries.insert(relative, json!({"kind": format!("other:{:?}", file_type)}));
        }
    }

    let Ok(_) = fs::symlink_metadata(path) else {
        return json!({"exists": false});
    };
    let mut entries = BTreeMap::new();
    visit(path, path, &mut entries);
    let entries_value = serde_json::to_value(&entries).expect("tree entries JSON");
    json!({
        "exists": true,
        "tree_sha256": digest_bytes(&canonical_json(&entries_value).expect("tree canonical JSON")),
        "entries": entries_value,
    })
}

fn mutate_file_byte_or_create(path: &Path) -> &'static str {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            let mut bytes = fs::read(path).expect("database family bytes");
            assert!(
                !bytes.is_empty(),
                "database family member must be non-empty"
            );
            bytes[0] ^= 0xff;
            fs::write(path, bytes).expect("mutate database family member");
            "flipped"
        }
        Ok(metadata) if metadata.file_type().is_symlink() => {
            panic!(
                "database family member is unexpectedly a symlink: {}",
                path.display()
            )
        }
        Ok(_) => panic!(
            "database family member is not a regular file: {}",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::write(path, b"unexpected database sidecar").expect("create database sidecar");
            "created"
        }
        Err(error) => panic!("database family metadata: {error}"),
    }
}

fn authority_summary(registry: &AuthorityRegistry) -> Value {
    let operations = operation_ids(registry);
    json!({
        "file_family": snapshot_summary(&family_snapshot(registry.path())),
        "control": serde_json::to_value(registry.read_control().expect("authority control"))
            .expect("authority control JSON"),
        "operation_ids": operations,
        "operation_count": operations.len(),
    })
}

fn write_machine_evidence(name: &str, value: &Value) {
    let Some(root) = std::env::var_os("WP5B4C2C2_EVIDENCE_DIR") else {
        return;
    };
    let path = PathBuf::from(root).join(name);
    fs::create_dir_all(path.parent().expect("evidence parent")).expect("evidence directory");
    fs::write(
        path,
        serde_json::to_vec_pretty(value).expect("machine evidence JSON"),
    )
    .expect("machine evidence file");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn managed_staging_dirs(parent: &Path, target: &Path) -> Vec<PathBuf> {
    let name = target.file_name().expect("target name").to_string_lossy();
    let marker = format!(".{name}.wp5b4c2c2-stage-");
    fs::read_dir(parent)
        .expect("target parent")
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            (metadata.is_dir() && entry_name.contains(&marker)).then_some(entry.path())
        })
        .collect()
}

fn family_snapshot(path: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let member = PathBuf::from(format!("{}{}", path.display(), suffix));
        if fs::symlink_metadata(&member).is_ok() {
            files.insert(
                member
                    .file_name()
                    .expect("family filename")
                    .to_string_lossy()
                    .into_owned(),
                fs::read(&member).expect("family bytes"),
            );
        }
    }
    files
}

fn operation_ids(registry: &AuthorityRegistry) -> Vec<String> {
    let connection = Connection::open(registry.path()).expect("registry connection");
    let mut statement = connection
        .prepare("SELECT operation_id FROM transfer_operations ORDER BY operation_id")
        .expect("operation query");
    statement
        .query_map([], |row| row.get(0))
        .expect("operation rows")
        .collect::<Result<Vec<String>, _>>()
        .expect("operation ids")
}

fn force_destination_empty(registry: &AuthorityRegistry) {
    let connection = Connection::open(registry.path()).expect("destination connection");
    let json_text: String = connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("destination control JSON");
    let mut value: Value = serde_json::from_str(&json_text).expect("destination control object");
    value["destination_state"] = json!("EMPTY");
    value["destination_offer"] = Value::Null;
    value["transfer_binding"] = Value::Null;
    value["revision"] = json!(0);
    let canonical = canonical_json(&value).expect("canonical destination control");
    let canonical = String::from_utf8(canonical).expect("UTF-8 destination control");
    connection
        .execute(
            "UPDATE writer_control SET json=?1,destination_state='EMPTY',revision='0' WHERE id=0",
            params![canonical],
        )
        .expect("empty destination control");
    connection
        .execute("DELETE FROM transfer_operations", [])
        .expect("empty destination operations");
}

fn force_destination_staged(fixture: &Fixture, grant: &realworld::TransferGrant) {
    let control = fixture
        .destination_registry
        .read_control()
        .expect("destination control");
    let request = TransitionRequest::new_with_binding(
        "destination-staged-p07",
        control.writer_generation,
        control.revision,
        grant.binding.clone(),
        json!({}),
    )
    .expect("destination staged request")
    .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
    .expect("destination staged evidence");
    fixture
        .destination_registry
        .stage_destination(&request)
        .expect("destination staged");
}

fn assert_legacy_activation_bypass_blocked(fixture: &Fixture, grant: &realworld::TransferGrant) {
    force_destination_staged(fixture, grant);
    let semantic = grant
        .binding
        .semantic_state_hash
        .clone()
        .expect("semantic hash");
    let history = grant.binding.history_hash.clone().expect("history hash");
    let bundle = grant.binding.bundle_digest.clone().expect("bundle digest");
    let probe_record = ProbeImportRecord::new(
        grant.binding.transfer_id.clone(),
        "activation-p07",
        grant.binding.destination_instance_id.clone(),
        ProbeStatus::Imported,
        "probe-p07",
        semantic,
        history,
        bundle,
    )
    .expect("probe record");
    let probe_path = fixture.root.join("p07-probe.sqlite");
    let probe_connection = Connection::open(&probe_path).expect("probe database");
    probe_connection
        .execute_batch(
            "CREATE TABLE probe_control (
                id INTEGER PRIMARY KEY CHECK (id = 0),
                transfer_id TEXT NOT NULL,
                activation_operation_id TEXT NOT NULL,
                target_instance_id TEXT NOT NULL,
                status TEXT NOT NULL,
                imported_probe_operation_id TEXT NOT NULL,
                semantic_state_hash TEXT NOT NULL,
                history_hash TEXT NOT NULL,
                bundle_digest TEXT NOT NULL
            );
            INSERT INTO probe_control
                (id,transfer_id,activation_operation_id,target_instance_id,status,
                 imported_probe_operation_id,semantic_state_hash,history_hash,bundle_digest)
            VALUES (0,'','','','NEW','','','','');",
        )
        .expect("probe schema");
    drop(probe_connection);
    ProbeImportRecord::commit_import_to_path(&probe_path, &probe_record)
        .expect("commit probe import");
    let control = fixture
        .destination_registry
        .read_control()
        .expect("staged destination control");
    let pending = TransitionRequest::new_with_binding(
        "activation-p07",
        control.writer_generation,
        control.revision,
        grant.binding.clone(),
        json!({}),
    )
    .expect("activation pending request")
    .with_evidence(TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: "probe-p07".to_owned(),
    })
    .expect("activation pending evidence");
    let destination_before = fixture
        .destination_registry
        .read_control()
        .expect("destination before blocked admission");
    let source_before = fixture
        .source_registry
        .read_control()
        .expect("source before blocked admission");
    let source_operations_before = operation_ids(&fixture.source_registry);
    let destination_operations_before = operation_ids(&fixture.destination_registry);
    let pending_error = fixture
        .destination_registry
        .record_activation_pending(&pending)
        .expect_err("legacy pending must not mutate authority");
    assert_eq!(pending_error.code(), "AUTHORITY_OPERATION_UNSUPPORTED");
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination remains staged"),
        destination_before
    );
    let probe = ProbeImportRecord::read_imported_from_path(
        &probe_path,
        &grant.binding.transfer_id,
        "activation-p07",
    )
    .expect("read probe")
    .clone();
    let receipt = ActivationReceipt::from_probe_import(&probe, grant).expect("activation receipt");
    let control = fixture
        .destination_registry
        .read_control()
        .expect("pending destination control");
    let activation = TransitionRequest::new_with_binding(
        "activation-p07",
        control.writer_generation,
        control.revision,
        grant.binding.clone(),
        json!({}),
    )
    .expect("activation request")
    .with_evidence(TransferEvidence::Activation(receipt.clone()))
    .expect("activation evidence");
    let finalization_error = fixture
        .destination_registry
        .transition_destination_from_probe(
            &activation,
            DestinationState::ActivePaused,
            Some(receipt.clone()),
            Some(probe),
        )
        .expect_err("legacy probe finalization must be blocked");
    assert_eq!(finalization_error.code(), "AUTHORITY_OPERATION_UNSUPPORTED");
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination remains staged"),
        destination_before
    );
    let release_request = TransitionRequest::new_with_binding(
        "legacy-release-p07",
        source_before.writer_generation,
        source_before.revision,
        grant.binding.clone(),
        json!({}),
    )
    .expect("release request")
    .with_evidence(TransferEvidence::Release(receipt.clone()))
    .expect("release evidence");
    let release_error = fixture
        .source_registry
        .release_source(&release_request, receipt)
        .expect_err("unverified release must be blocked");
    assert_eq!(release_error.code(), "AUTHORITY_OPERATION_UNSUPPORTED");
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source stays sealed"),
        source_before
    );
    assert_eq!(
        operation_ids(&fixture.source_registry),
        source_operations_before
    );
    assert_eq!(
        operation_ids(&fixture.destination_registry),
        destination_operations_before
    );
}

#[test]
fn p01_valid_prepare_returns_exact_report_and_readback() {
    let fixture = fixture("p01");
    let grant = grant(&fixture);
    let target = target_dir(&fixture, "p01-final");
    let destination_control_before = fixture
        .destination_registry
        .read_control()
        .expect("destination control before");
    let destination_files_before = snapshot_files(
        fixture
            .destination_registry
            .path()
            .parent()
            .expect("authority root"),
    );
    let destination_operations_before = operation_ids(&fixture.destination_registry);

    let report = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p01",
        &target,
    )
    .expect("managed prepare");

    assert_eq!(report.prepare_operation_id, "prepare-p01");
    assert_eq!(report.transfer_id, grant.binding.transfer_id);
    assert_eq!(
        report.bundle_digest,
        grant.binding.bundle_digest.clone().expect("digest")
    );
    assert_eq!(report.receipt_file, "managed_prepare_receipt.json");
    assert_eq!(report.authority_stage_transition, "NOT_ATTEMPTED");
    assert!(target.is_dir());
    assert!(target.join(&report.stage_db_file).is_file());
    assert!(target.join("stage_receipt.json").is_file());
    assert!(target.join(&report.receipt_file).is_file());

    let conn = Connection::open_with_flags(
        target.join(&report.stage_db_file),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("stage readback");
    let control_json: String = conn
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("stage control");
    let control: Value = serde_json::from_str(&control_json).expect("stage control JSON");
    assert_eq!(control["run_state"], "PAUSED");
    assert_eq!(control["writer_state"], "REVOKED");
    drop(conn);

    assert_eq!(
        destination_control_before,
        fixture
            .destination_registry
            .read_control()
            .expect("destination control after")
    );
    assert_eq!(
        destination_files_before,
        snapshot_files(
            fixture
                .destination_registry
                .path()
                .parent()
                .expect("authority root")
        )
    );
    assert_eq!(
        destination_operations_before,
        operation_ids(&fixture.destination_registry)
    );

    let readback = verify_managed_destination_prepared(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p01",
        &target,
    )
    .expect("managed readback");
    assert_eq!(readback, report);
}

#[test]
fn p12_missing_parent_is_rejected_before_any_output() {
    let fixture = fixture("p12");
    let grant = grant(&fixture);
    let missing_parent = fixture.root.join("missing-parent");
    let target = missing_parent.join("final");
    let world_before = family_snapshot(&fixture.world);
    let external_before = family_snapshot(&external_registry_path(&fixture.world));
    let source_authority_before = authority_summary(&fixture.source_registry);
    let destination_authority_before = authority_summary(&fixture.destination_registry);
    let candidate_before = snapshot_files(&fixture.candidate);
    let target_parent_before = path_summary(&missing_parent);
    let target_before = path_summary(&target);
    let operation_count_before = operation_ids(&fixture.destination_registry).len();

    let error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p12",
        &target,
    )
    .expect_err("missing parent must fail closed");
    assert_eq!(error.code(), "OUTPUT_WRITE_FAILED");
    assert!(!missing_parent.exists());
    assert!(!target.exists());
    assert_eq!(world_before, family_snapshot(&fixture.world));
    assert_eq!(
        external_before,
        family_snapshot(&external_registry_path(&fixture.world))
    );
    assert_eq!(
        source_authority_before,
        authority_summary(&fixture.source_registry)
    );
    assert_eq!(
        destination_authority_before,
        authority_summary(&fixture.destination_registry)
    );
    assert_eq!(candidate_before, snapshot_files(&fixture.candidate));
    assert_eq!(target_parent_before, path_summary(&missing_parent));
    assert_eq!(target_before, path_summary(&target));
    assert_eq!(
        operation_count_before,
        operation_ids(&fixture.destination_registry).len()
    );
    write_machine_evidence(
        "p12-missing-parent.json",
        &json!({
            "oracle": "P12",
            "mutation": "missing-target-parent",
            "mutation_timing": "before-prepare",
            "error_code": error.code(),
            "source_world_before": snapshot_summary(&world_before),
            "source_world_after": snapshot_summary(&family_snapshot(&fixture.world)),
            "source_external_before": snapshot_summary(&external_before),
            "source_external_after": snapshot_summary(&family_snapshot(&external_registry_path(&fixture.world))),
            "source_authority_before": source_authority_before,
            "source_authority_after": authority_summary(&fixture.source_registry),
            "destination_authority_before": destination_authority_before,
            "destination_authority_after": authority_summary(&fixture.destination_registry),
            "candidate_before": snapshot_summary(&candidate_before),
            "candidate_after": snapshot_summary(&snapshot_files(&fixture.candidate)),
            "target_parent_before": target_parent_before,
            "target_parent_after": path_summary(&missing_parent),
            "target_before": target_before,
            "target_after": path_summary(&target),
            "new_operation_count": operation_ids(&fixture.destination_registry).len() as i64
                - operation_count_before as i64,
        }),
    );
}

#[test]
fn p02_exact_replay_is_read_only_and_byte_identical() {
    let fixture = fixture("p02");
    let target = target_dir(&fixture, "p02-final");
    let first = prepare(&fixture, "prepare-p02", &target);
    let before = snapshot_files(&target);
    let operations_before = operation_ids(&fixture.destination_registry);
    let second = prepare(&fixture, "prepare-p02", &target);
    assert_eq!(first, second);
    assert_eq!(before, snapshot_files(&target));
    assert_eq!(
        operations_before,
        operation_ids(&fixture.destination_registry)
    );
}

#[test]
fn p03_different_prepare_id_cannot_replay_existing_target() {
    let fixture = fixture("p03");
    let target = target_dir(&fixture, "p03-final");
    prepare(&fixture, "prepare-p03", &target);
    let before = snapshot_files(&target);
    let grant = grant(&fixture);
    let error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p03-other",
        &target,
    )
    .expect_err("different operation must reject");
    assert_eq!(error.code(), "PREPARE_CONFLICT");
    assert_eq!(before, snapshot_files(&target));
}

#[test]
fn p04_source_operation_ids_are_distinct_and_not_interchangeable() {
    let fixture = fixture("p04");
    let target = target_dir(&fixture, "p04-final");
    let grant = grant(&fixture);
    let error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealed_operation_id,
        &fixture.source_sealing_operation_id,
        &grant,
        "prepare-p04",
        &target,
    )
    .expect_err("swapped source operation ids must reject");
    assert!(!error.code().is_empty());
    assert!(!target.exists());
}

#[test]
fn p05_candidate_tamper_matrix_is_rejected_before_target_creation() {
    for mutation in [
        "manifest-root",
        "object-bytes",
        "section-bytes",
        "extra-file",
        "missing-file",
        "profile-mismatch",
        "identity-world-mismatch",
        "identity-branch-mismatch",
    ] {
        let fixture = fixture(&format!("p05-{mutation}"));
        let target = target_dir(&fixture, &format!("p05-{mutation}-final"));
        let grant = grant(&fixture);
        let world_before = family_snapshot(&fixture.world);
        let external_before = family_snapshot(&external_registry_path(&fixture.world));
        let source_authority_before = authority_summary(&fixture.source_registry);
        let destination_authority_before = authority_summary(&fixture.destination_registry);
        let candidate_before = snapshot_files(&fixture.candidate);
        let target_parent_before = snapshot_files(&fixture.target_parent);
        let operation_count_before = operation_ids(&fixture.destination_registry).len();
        mutate_candidate_for_p05(&fixture.candidate, mutation);
        let candidate_injected = snapshot_files(&fixture.candidate);
        let error = prepare_managed_destination_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &format!("prepare-p05-{mutation}"),
            &target,
        )
        .expect_err("candidate tamper must reject");
        assert!(!error.code().is_empty(), "{mutation}");
        assert!(!target.exists(), "{mutation} target");
        assert_eq!(
            world_before,
            family_snapshot(&fixture.world),
            "{mutation} world"
        );
        assert_eq!(
            external_before,
            family_snapshot(&external_registry_path(&fixture.world)),
            "{mutation} external"
        );
        assert_eq!(
            source_authority_before,
            authority_summary(&fixture.source_registry),
            "{mutation} source authority"
        );
        assert_eq!(
            destination_authority_before,
            authority_summary(&fixture.destination_registry),
            "{mutation} destination authority"
        );
        assert_eq!(
            candidate_injected,
            snapshot_files(&fixture.candidate),
            "{mutation} candidate"
        );
        assert_eq!(
            target_parent_before,
            snapshot_files(&fixture.target_parent),
            "{mutation} target parent"
        );
        assert_eq!(
            operation_count_before,
            operation_ids(&fixture.destination_registry).len(),
            "{mutation} operations"
        );
        write_machine_evidence(
            &format!("p05-{mutation}.json"),
            &json!({
                "oracle": "P05",
                "mutation": mutation,
                "mutation_is_the_only_candidate_change": candidate_before != candidate_injected,
                "candidate_before": snapshot_summary(&candidate_before),
                "candidate_after_injection": snapshot_summary(&candidate_injected),
                "source_world_before": snapshot_summary(&world_before),
                "source_world_after": snapshot_summary(&family_snapshot(&fixture.world)),
                "source_external_before": snapshot_summary(&external_before),
                "source_external_after": snapshot_summary(&family_snapshot(&external_registry_path(&fixture.world))),
                "source_authority_before": source_authority_before,
                "source_authority_after": authority_summary(&fixture.source_registry),
                "destination_authority_before": destination_authority_before,
                "destination_authority_after": authority_summary(&fixture.destination_registry),
                "target": path_summary(&target),
                "target_parent_before": snapshot_summary(&target_parent_before),
                "target_parent_after": snapshot_summary(&snapshot_files(&fixture.target_parent)),
                "error_code": error.code(),
                "new_operation_count": operation_ids(&fixture.destination_registry).len() as i64
                    - operation_count_before as i64,
            }),
        );
    }
}

#[test]
fn p06_world_sqlite_file_family_drift_is_rejected() {
    let fixture = fixture("p06-world");
    let target = target_dir(&fixture, "p06-world-final");
    let grant = grant(&fixture);
    fs::write(
        PathBuf::from(format!("{}-wal", fixture.world.display())),
        b"world drift",
    )
    .expect("world sidecar");
    let error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p06-world",
        &target,
    )
    .expect_err("world file-family drift must reject");
    assert!(!error.code().is_empty());
    assert!(!target.exists());
}

#[test]
fn p06_external_sqlite_file_family_drift_is_rejected() {
    let fixture = fixture("p06-external");
    let target = target_dir(&fixture, "p06-external-final");
    let grant = grant(&fixture);
    let external = external_registry_path(&fixture.world);
    assert!(external.is_file(), "fixture must include external registry");
    fs::write(
        PathBuf::from(format!("{}-shm", external.display())),
        b"external drift",
    )
    .expect("external sidecar");
    let error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p06-external",
        &target,
    )
    .expect_err("external file-family drift must reject");
    assert!(!error.code().is_empty());
    assert!(!target.exists());
}

#[test]
fn p07_destination_empty_staged_and_legacy_bypass_are_rejected_independently() {
    for label in ["empty", "staged", "legacy-bypass"] {
        let fixture = fixture(&format!("p07-{label}"));
        let grant = grant(&fixture);
        match label {
            "empty" => force_destination_empty(&fixture.destination_registry),
            "staged" => force_destination_staged(&fixture, &grant),
            "legacy-bypass" => assert_legacy_activation_bypass_blocked(&fixture, &grant),
            _ => unreachable!(),
        }
        assert_eq!(
            fixture
                .source_registry
                .read_control()
                .expect("source remains sealed")
                .state,
            realworld::AuthorityState::Sealed
        );
        let target = target_dir(&fixture, &format!("p07-{label}-final"));
        let error = prepare_managed_destination_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &format!("prepare-p07-{label}"),
            &target,
        )
        .expect_err("non-offered destination must reject");
        assert_eq!(error.code(), "REGISTRY_STATE", "{label}");
        assert!(!target.exists());
    }
}

#[test]
fn p08_grant_identity_and_digest_mismatches_fail_closed() {
    for mutation in [
        "offer_nonce",
        "transfer_id",
        "source_instance_id",
        "destination_instance_id",
        "source_generation",
        "target_generation",
        "branch_id",
        "sealed_head",
        "semantic_state_hash",
        "history_hash",
        "bundle_digest",
    ] {
        let fixture = fixture(&format!("p08-{mutation}"));
        let original = grant(&fixture);
        let mut tampered = original.clone();
        match mutation {
            "offer_nonce" => tampered.binding.offer_nonce.push_str("-wrong"),
            "transfer_id" => tampered.binding.transfer_id.push_str("-wrong"),
            "source_instance_id" => tampered.binding.source_instance_id.push_str("-wrong"),
            "destination_instance_id" => {
                tampered.binding.destination_instance_id.push_str("-wrong")
            }
            "source_generation" => tampered.binding.source_generation += 1,
            "target_generation" => tampered.binding.target_generation += 1,
            "branch_id" => tampered.binding.branch_id.push_str("-wrong"),
            "sealed_head" => {
                tampered.binding.sealed_head = tampered.binding.sealed_head.map(|head| head + 1)
            }
            "semantic_state_hash" => {
                tampered.binding.semantic_state_hash = Some(format!("sha256:{}", "f".repeat(64)))
            }
            "history_hash" => {
                tampered.binding.history_hash = Some(format!("sha256:{}", "f".repeat(64)))
            }
            "bundle_digest" => {
                tampered.binding.bundle_digest = Some(format!("sha256:{}", "f".repeat(64)))
            }
            _ => unreachable!(),
        }
        let world_before = family_snapshot(&fixture.world);
        let external_before = family_snapshot(&external_registry_path(&fixture.world));
        let source_authority_before = authority_summary(&fixture.source_registry);
        let destination_authority_before = authority_summary(&fixture.destination_registry);
        let candidate_before = snapshot_files(&fixture.candidate);
        let target_parent_before = snapshot_files(&fixture.target_parent);
        let operation_count_before = operation_ids(&fixture.destination_registry).len();
        let target = target_dir(&fixture, &format!("p08-{mutation}-final"));
        let error = prepare_managed_destination_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &tampered,
            &format!("prepare-p08-{mutation}"),
            &target,
        )
        .expect_err("tampered grant must reject");
        assert!(!error.code().is_empty(), "{mutation}");
        assert!(!target.exists(), "{mutation}");
        assert_eq!(
            world_before,
            family_snapshot(&fixture.world),
            "{mutation} world"
        );
        assert_eq!(
            external_before,
            family_snapshot(&external_registry_path(&fixture.world)),
            "{mutation} external"
        );
        assert_eq!(
            source_authority_before,
            authority_summary(&fixture.source_registry),
            "{mutation} source authority"
        );
        assert_eq!(
            destination_authority_before,
            authority_summary(&fixture.destination_registry),
            "{mutation} destination authority"
        );
        assert_eq!(
            candidate_before,
            snapshot_files(&fixture.candidate),
            "{mutation} candidate"
        );
        assert_eq!(
            target_parent_before,
            snapshot_files(&fixture.target_parent),
            "{mutation} target parent"
        );
        assert_eq!(
            operation_count_before,
            operation_ids(&fixture.destination_registry).len(),
            "{mutation} operations"
        );
        write_machine_evidence(
            &format!("p08-binding-{mutation}.json"),
            &json!({
                "oracle": "P08",
                "mutation": mutation,
                "binding_before": serde_json::to_value(&original.binding).expect("binding JSON"),
                "binding_after": serde_json::to_value(&tampered.binding).expect("tampered binding JSON"),
                "error_code": error.code(),
                "target_after": path_summary(&target),
                "source_world_before": snapshot_summary(&world_before),
                "source_world_after": snapshot_summary(&family_snapshot(&fixture.world)),
                "source_external_before": snapshot_summary(&external_before),
                "source_external_after": snapshot_summary(&family_snapshot(&external_registry_path(&fixture.world))),
                "source_authority_before": source_authority_before,
                "source_authority_after": authority_summary(&fixture.source_registry),
                "destination_authority_before": destination_authority_before,
                "destination_authority_after": authority_summary(&fixture.destination_registry),
                "candidate_before": snapshot_summary(&candidate_before),
                "candidate_after": snapshot_summary(&snapshot_files(&fixture.candidate)),
                "target_parent_before": snapshot_summary(&target_parent_before),
                "target_parent_after": snapshot_summary(&snapshot_files(&fixture.target_parent)),
                "new_operation_count": operation_ids(&fixture.destination_registry).len() as i64
                    - operation_count_before as i64,
            }),
        );
    }
}

#[test]
fn p08_registry_key_and_canonical_root_mismatches_fail_closed() {
    let fixture = fixture("p08-registry");
    let grant = grant(&fixture);
    let same_key_target = target_dir(&fixture, "p08-same-key-final");
    let same_key_error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.source_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p08-same-key",
        &same_key_target,
    )
    .expect_err("same authority key must reject");
    assert_eq!(same_key_error.code(), "MANAGED_PREPARE_INVALID");
    assert!(!same_key_target.exists());

    let other_root = fixture.root.join("other-authority");
    let other_registry = AuthorityRegistry::initialize_destination(
        &other_root,
        fixture.destination_registry.key().clone(),
        DestinationBootstrap::default(),
    )
    .expect("other-root registry");
    let other_root_target = target_dir(&fixture, "p08-other-root-final");
    let other_root_error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &other_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p08-other-root",
        &other_root_target,
    )
    .expect_err("different canonical authority root must reject");
    assert_eq!(other_root_error.code(), "MANAGED_PREPARE_INVALID");
    assert!(!other_root_target.exists());

    let different_key = AuthorityRegistry::initialize_destination(
        fixture.root.join("authority"),
        AuthorityKey::new("device-other", "world-other", "branch-other").expect("other key"),
        DestinationBootstrap::default(),
    )
    .expect("different-key registry");
    let different_key_target = target_dir(&fixture, "p08-different-key-final");
    let different_key_error = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &different_key,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p08-different-key",
        &different_key_target,
    )
    .expect_err("different authority identity must reject");
    assert_eq!(different_key_error.code(), "TRANSFER_MISMATCH");
    assert!(!different_key_target.exists());
}

#[test]
fn p09_stage_is_paused_revoked_and_runtime_open_fails_closed() {
    let fixture = fixture("p09");
    let target = target_dir(&fixture, "p09-final");
    let report = prepare(&fixture, "prepare-p09", &target);
    let stage_db = target.join(&report.stage_db_file);
    let stage_receipt: Value = serde_json::from_slice(
        &fs::read(target.join("stage_receipt.json")).expect("stage receipt"),
    )
    .expect("stage receipt JSON");
    assert_eq!(stage_receipt["stage_status"], "STAGED");
    assert_eq!(stage_receipt["run_state"], "PAUSED");
    assert_eq!(stage_receipt["writer_state"], "REVOKED");
    assert_eq!(
        Runtime::open(&stage_db).expect_err("runtime open").code(),
        "BRANCH_NOT_PUBLISHED"
    );
    assert_eq!(
        Runtime::open_read_only(&stage_db)
            .expect_err("runtime read-only open")
            .code(),
        "BRANCH_NOT_PUBLISHED"
    );
    assert_eq!(
        Runtime::open_managed(&stage_db, fixture.source_registry.clone())
            .expect_err("managed runtime open")
            .code(),
        "BRANCH_NOT_PUBLISHED"
    );
}

#[test]
fn p10_stage_and_managed_receipts_are_strict_and_exact() {
    for (label, file_name, mutate) in [
        ("extra", "managed_prepare_receipt.json", 0_u8),
        ("missing", "managed_prepare_receipt.json", 1_u8),
        ("wrong", "managed_prepare_receipt.json", 2_u8),
        ("duplicate", "managed_prepare_receipt.json", 3_u8),
        ("stage-extra", "stage_receipt.json", 4_u8),
    ] {
        let fixture = fixture(&format!("p10-{label}"));
        let target = target_dir(&fixture, &format!("p10-{label}-final"));
        let report = prepare(&fixture, &format!("prepare-p10-{label}"), &target);
        let path = target.join(file_name);
        let original = fs::read(&path).expect("receipt");
        let replacement = if mutate == 3 {
            let text = String::from_utf8(original.clone()).expect("canonical receipt");
            text.replacen(
                "\"run_state\":\"PAUSED\"",
                "\"run_state\":\"PAUSED\",\"run_state\":\"PAUSED\"",
                1,
            )
            .into_bytes()
        } else {
            let mut value: Value = serde_json::from_slice(&original).expect("receipt JSON");
            match mutate {
                0 => value["extra"] = json!("unexpected"),
                1 => {
                    value
                        .as_object_mut()
                        .expect("receipt object")
                        .remove("run_state");
                }
                2 => value["run_state"] = json!(3),
                4 => value["extra"] = json!("unexpected"),
                _ => unreachable!(),
            }
            serde_json::to_vec(&value).expect("tampered receipt")
        };
        fs::write(&path, replacement).expect("write tampered receipt");
        let grant = grant(&fixture);
        let error = verify_managed_destination_prepared(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &report.prepare_operation_id,
            &target,
        )
        .expect_err("tampered receipt must reject");
        assert_eq!(error.code(), "MANAGED_PREPARE_INVALID", "{label}");
    }
}

#[test]
fn p11_stage_sidecar_and_extra_file_are_read_only_rejections() {
    for (label, suffix) in [("sidecar", "-wal"), ("extra", ".unexpected")] {
        let fixture = fixture(&format!("p11-{label}"));
        let target = target_dir(&fixture, &format!("p11-{label}-final"));
        let report = prepare(&fixture, &format!("prepare-p11-{label}"), &target);
        let stage = target.join(&report.stage_db_file);
        let mutation = if suffix == "-wal" {
            PathBuf::from(format!("{}-wal", stage.display()))
        } else {
            target.join("unexpected.extra")
        };
        fs::write(&mutation, b"unexpected").expect("tamper output directory");
        let before = snapshot_files(&target);
        let grant = grant(&fixture);
        let error = verify_managed_destination_prepared(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &report.prepare_operation_id,
            &target,
        )
        .expect_err("output contamination must reject");
        assert!(!error.code().is_empty());
        assert_eq!(before, snapshot_files(&target));
    }
}

#[test]
fn p11_symlink_inside_final_stage_is_rejected_without_mutation() {
    let fixture = fixture("p11-symlink");
    let target = target_dir(&fixture, "p11-symlink-final");
    let report = prepare(&fixture, "prepare-p11-symlink", &target);
    let link = target.join("unexpected-symlink");
    create_file_symlink(target.join(&report.stage_db_file).as_path(), &link)
        .expect("symlink support is required for P11");
    let stage_before = fs::read(target.join(&report.stage_db_file)).expect("stage bytes");
    let grant = grant(&fixture);
    let error = verify_managed_destination_prepared(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &report.prepare_operation_id,
        &target,
    )
    .expect_err("symlink contamination must reject");
    assert_eq!(error.code(), "MANAGED_PREPARE_INVALID");
    assert_eq!(
        stage_before,
        fs::read(target.join(&report.stage_db_file)).expect("stage bytes")
    );
    assert!(
        fs::symlink_metadata(&link)
            .expect("symlink metadata")
            .file_type()
            .is_symlink()
    );
}

#[test]
fn p11_final_disk_tamper_matrix_is_read_only_rejected() {
    for mutation in [
        "stage-db",
        "stage-wal",
        "stage-shm",
        "stage-journal",
        "external-db",
        "external-wal",
        "external-shm",
        "external-journal",
        "stage-receipt-missing",
        "stage-receipt-wrong",
        "stage-receipt-duplicate",
        "stage-receipt-noncanonical",
        "managed-receipt-missing",
        "managed-receipt-wrong",
        "managed-receipt-duplicate",
        "managed-receipt-noncanonical",
        "extra-file",
        "extra-dir",
        "stage-symlink",
        "target-root-symlink",
    ] {
        let fixture = fixture(&format!("p11-matrix-{mutation}"));
        let target = target_dir(&fixture, &format!("p11-{mutation}-final"));
        let target_before_prepare = disk_tree_summary(&target);
        let (report, verification_target, backing_target) = if mutation == "target-root-symlink" {
            let backing = target_dir(&fixture, &format!("p11-{mutation}-backing"));
            let report = prepare(&fixture, &format!("prepare-p11-{mutation}"), &backing);
            create_dir_symlink(&backing, &target).expect("directory symlink support is required");
            (report, target.clone(), Some(backing))
        } else {
            (
                prepare(&fixture, &format!("prepare-p11-{mutation}"), &target),
                target.clone(),
                None,
            )
        };
        let target_before_mutation = disk_tree_summary(&verification_target);
        let mutation_detail = match mutation {
            "stage-db" => {
                let path = verification_target.join(&report.stage_db_file);
                json!({"path": path, "mode": mutate_file_byte_or_create(&path)})
            }
            "stage-wal" | "stage-shm" | "stage-journal" => {
                let suffix = &mutation["stage".len()..];
                let path = PathBuf::from(format!(
                    "{}{}",
                    verification_target.join(&report.stage_db_file).display(),
                    suffix
                ));
                json!({"path": path, "mode": mutate_file_byte_or_create(&path)})
            }
            "external-db" | "external-wal" | "external-shm" | "external-journal" => {
                let external = verification_target.join(
                    report
                        .registry_db_file
                        .as_ref()
                        .expect("external registry report"),
                );
                let path = if mutation == "external-db" {
                    external
                } else {
                    let suffix = &mutation["external".len()..];
                    PathBuf::from(format!("{}{}", external.display(), suffix))
                };
                json!({"path": path, "mode": mutate_file_byte_or_create(&path)})
            }
            "stage-symlink" => {
                let link = verification_target.join("unexpected-symlink");
                create_file_symlink(
                    verification_target.join(&report.stage_db_file).as_path(),
                    &link,
                )
                .expect("file symlink support is required");
                json!({"path": link, "target": report.stage_db_file})
            }
            "extra-file" => {
                let path = verification_target.join("unexpected.extra");
                fs::write(&path, b"unexpected").expect("extra final file");
                json!({"path": path})
            }
            "extra-dir" => {
                let path = verification_target.join("unexpected-directory");
                fs::create_dir(&path).expect("extra final directory");
                json!({"path": path})
            }
            "target-root-symlink" => {
                json!({"path": verification_target, "kind": "directory-symlink"})
            }
            _ if mutation.starts_with("stage-receipt-") => {
                let variant = &mutation["stage-receipt-".len()..];
                let path = verification_target.join("stage_receipt.json");
                mutate_receipt(&path, variant)
            }
            _ if mutation.starts_with("managed-receipt-") => {
                let variant = &mutation["managed-receipt-".len()..];
                let path = verification_target.join("managed_prepare_receipt.json");
                mutate_receipt(&path, variant)
            }
            _ => unreachable!("unknown P11 mutation: {mutation}"),
        };
        let target_after_injection = disk_tree_summary(&verification_target);
        let grant = grant(&fixture);
        let error = verify_managed_destination_prepared(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &report.prepare_operation_id,
            &verification_target,
        )
        .expect_err("final disk tamper must reject");
        let target_after_verification = disk_tree_summary(&verification_target);
        assert!(!error.code().is_empty(), "{mutation}");
        assert_eq!(
            target_after_injection, target_after_verification,
            "{mutation} verifier must not repair final target"
        );
        write_machine_evidence(
            &format!("p11-{mutation}.json"),
            &json!({
                "oracle": "P11",
                "mutation": mutation,
                "mutation_detail": mutation_detail,
                "error_code": error.code(),
                "target_before_prepare": target_before_prepare,
                "target_before_mutation": target_before_mutation,
                "target_after_injection": target_after_injection,
                "target_after_verification": target_after_verification,
                "repair_observed": false,
            }),
        );
        if mutation == "target-root-symlink" {
            remove_dir_symlink(&verification_target).expect("remove target root symlink");
            if let Some(backing) = backing_target {
                assert!(
                    backing.is_dir(),
                    "backing target remains after symlink rejection"
                );
            }
        }
    }
}

fn mutate_receipt(path: &Path, variant: &str) -> Value {
    let original = fs::read(path).expect("receipt bytes");
    let replacement = match variant {
        "missing" => {
            fs::remove_file(path).expect("remove receipt");
            return json!({"path": path, "variant": variant});
        }
        "wrong" => {
            let mut value: Value = serde_json::from_slice(&original).expect("receipt JSON");
            value["run_state"] = json!(3);
            serde_json::to_vec(&value).expect("wrong receipt JSON")
        }
        "duplicate" => String::from_utf8(original.clone())
            .expect("canonical receipt UTF-8")
            .replacen(
                "\"run_state\":\"PAUSED\"",
                "\"run_state\":\"PAUSED\",\"run_state\":\"PAUSED\"",
                1,
            )
            .into_bytes(),
        "noncanonical" => {
            let mut bytes = original;
            bytes.push(b' ');
            bytes
        }
        _ => unreachable!("unknown receipt mutation: {variant}"),
    };
    fs::write(path, replacement).expect("write receipt mutation");
    json!({"path": path, "variant": variant})
}

#[test]
fn p14_external_registry_present_and_absent_are_explicit() {
    let present = fixture("p14-present");
    let present_target = target_dir(&present, "p14-present-final");
    let present_report = prepare(&present, "prepare-p14-present", &present_target);
    assert!(present_report.registry_db_file.is_some());
    let present_receipt: Value = serde_json::from_slice(
        &fs::read(present_target.join("managed_prepare_receipt.json")).expect("managed receipt"),
    )
    .expect("managed receipt JSON");
    assert!(present_receipt["wp3c_registry_db_file"].is_string());
    assert!(present_receipt["wp3c_registry_db_sha256"].is_string());

    let absent = fixture_without_external("p14-absent");
    let absent_target = target_dir(&absent, "p14-absent-final");
    let absent_report = prepare(&absent, "prepare-p14-absent", &absent_target);
    assert!(absent_report.registry_db_file.is_none());
    let absent_receipt: Value = serde_json::from_slice(
        &fs::read(absent_target.join("managed_prepare_receipt.json")).expect("managed receipt"),
    )
    .expect("managed receipt JSON");
    assert!(absent_receipt["wp3c_registry_db_file"].is_null());
    assert!(absent_receipt["wp3c_registry_db_sha256"].is_null());
}

#[test]
fn p19_legacy_import_keeps_original_layout_and_has_no_managed_receipt() {
    let fixture = fixture("p19");
    let legacy_target = fixture.root.join("legacy-target");
    let report = import(ImportOptions {
        bundle_dir: fixture.candidate.clone(),
        target_dir: legacy_target.clone(),
    })
    .expect("legacy import");
    assert!(legacy_target.join(&report.stage_db_file).is_file());
    assert!(legacy_target.join("stage_receipt.json").is_file());
    assert!(!legacy_target.join("managed_prepare_receipt.json").exists());
    assert_eq!(report.receipt_file, "stage_receipt.json");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChildContext {
    source_db: PathBuf,
    candidate_dir: PathBuf,
    authority_root: PathBuf,
    source_device_instance_id: String,
    destination_device_instance_id: String,
    world_id: String,
    branch_id: String,
    source_sealing_operation_id: String,
    source_sealed_operation_id: String,
    grant: realworld::TransferGrant,
    target_dir: PathBuf,
    prepare_operation_id: String,
    result_path: PathBuf,
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn write_child_context(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    target: &Path,
    prepare_operation_id: &str,
    label: &str,
) -> PathBuf {
    let context_path = fixture.root.join(format!("child-context-{label}.json"));
    let result_path = fixture.root.join(format!("child-result-{label}.json"));
    let context = ChildContext {
        source_db: fixture.world.clone(),
        candidate_dir: fixture.candidate.clone(),
        authority_root: fixture.source_registry.root().to_path_buf(),
        source_device_instance_id: fixture
            .source_registry
            .key()
            .device_instance_id()
            .to_owned(),
        destination_device_instance_id: fixture
            .destination_registry
            .key()
            .device_instance_id()
            .to_owned(),
        world_id: fixture.source_registry.key().world_id().to_owned(),
        branch_id: fixture.source_registry.key().branch_id().to_owned(),
        source_sealing_operation_id: fixture.source_sealing_operation_id.clone(),
        source_sealed_operation_id: fixture.source_sealed_operation_id.clone(),
        grant: grant.clone(),
        target_dir: target.to_path_buf(),
        prepare_operation_id: prepare_operation_id.to_owned(),
        result_path,
    };
    let bytes = serde_json::to_vec(&context).expect("child context JSON");
    fs::write(&context_path, bytes).expect("child context");
    context_path
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn spawn_child(
    context_path: &Path,
    mode: &str,
    gate: &str,
    ready: &Path,
    release: &Path,
) -> ManagedChild {
    Command::new(std::env::current_exe().expect("current test executable"))
        .args(["--exact", "child_prepare_entry", "--nocapture"])
        .env("WP5B4C2C2_CHILD_MODE", mode)
        .env("WP5B4C2C2_CHILD_CONTEXT", context_path)
        .env("WP5B4C2C2_PREPARE_FAULT_GATE", gate)
        .env("WP5B4C2C2_PREPARE_FAULT_READY", ready)
        .env("WP5B4C2C2_PREPARE_FAULT_RELEASE", release)
        .spawn_bounded()
        .expect("fault child process")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn wait_for_ready(path: &Path, child: &mut ManagedChild) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if path.is_file() {
            return;
        }
        if let Some(status) = child.try_wait().expect("child status") {
            panic!("fault child exited before READY: {status}");
        }
        assert!(Instant::now() < deadline, "fault child READY timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn child_result(path: &Path) -> Value {
    let bytes = fs::read(path).expect("child result");
    serde_json::from_slice(&bytes).expect("child result JSON")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn child_output_summary(output: &Output) -> String {
    format!(
        "status={:?}; stdout={}; stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn child_prepare_entry() {
    let Ok(mode) = std::env::var("WP5B4C2C2_CHILD_MODE") else {
        return;
    };
    let context_path = std::env::var("WP5B4C2C2_CHILD_CONTEXT").expect("child context path");
    let context: ChildContext =
        serde_json::from_slice(&fs::read(context_path).expect("child context bytes"))
            .expect("child context");
    let source_key = AuthorityKey::new(
        context.source_device_instance_id,
        context.world_id.clone(),
        context.branch_id.clone(),
    )
    .expect("source key");
    let destination_key = AuthorityKey::new(
        context.destination_device_instance_id,
        context.world_id,
        context.branch_id,
    )
    .expect("destination key");
    let source_registry = AuthorityRegistry::open_existing(&context.authority_root, source_key)
        .expect("child source registry");
    let destination_registry =
        AuthorityRegistry::open_existing(&context.authority_root, destination_key)
            .expect("child destination registry");
    let result = prepare_managed_destination_verified(
        &context.source_db,
        &context.candidate_dir,
        &source_registry,
        &destination_registry,
        &context.source_sealing_operation_id,
        &context.source_sealed_operation_id,
        &context.grant,
        &context.prepare_operation_id,
        &context.target_dir,
    );
    let value = match result {
        Ok(report) => json!({
            "mode": mode,
            "ok": true,
            "prepare_operation_id": report.prepare_operation_id,
            "transfer_id": report.transfer_id,
            "bundle_digest": report.bundle_digest,
        }),
        Err(error) => json!({
            "mode": mode,
            "ok": false,
            "code": error.code(),
        }),
    };
    fs::write(
        &context.result_path,
        serde_json::to_vec(&value).expect("child result encoding"),
    )
    .expect("child result write");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn p15_temp_sigkill_leaves_inert_orphan_and_retry_succeeds() {
    let fixture = fixture("p15");
    let grant = grant(&fixture);
    let target = target_dir(&fixture, "p15-final");
    let source_before = family_snapshot(&fixture.world);
    let external_before = family_snapshot(&external_registry_path(&fixture.world));
    let candidate_before = snapshot_files(&fixture.candidate);
    let authority_before = snapshot_files(
        fixture
            .source_registry
            .path()
            .parent()
            .expect("authority root"),
    );
    let context = write_child_context(&fixture, &grant, &target, "prepare-p15", "p15");
    let ready = fixture.root.join("p15-ready");
    let release = fixture.root.join("p15-release");
    let mut child = spawn_child(
        &context,
        "p15",
        "AFTER_MATERIALIZE_PRE_RECEIPT",
        &ready,
        &release,
    );
    wait_for_ready(&ready, &mut child);
    let _ = child.kill();
    let output = child.wait_with_output().expect("killed p15 child");
    assert!(
        !output.status.success(),
        "SIGKILL child unexpectedly succeeded: {}",
        child_output_summary(&output)
    );
    assert!(!target.exists());
    let orphans = fs::read_dir(&fixture.target_parent)
        .expect("target parent")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains(".p15-final.wp5b4c2c2-stage-")
        })
        .collect::<Vec<_>>();
    assert_eq!(orphans.len(), 1, "TEMP orphan count");

    let retry = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p15",
        &target,
    )
    .expect("same request retry");
    assert!(target.join(&retry.stage_db_file).is_file());
    assert_eq!(source_before, family_snapshot(&fixture.world));
    assert_eq!(
        external_before,
        family_snapshot(&external_registry_path(&fixture.world))
    );
    assert_eq!(candidate_before, snapshot_files(&fixture.candidate));
    assert_eq!(
        authority_before,
        snapshot_files(
            fixture
                .source_registry
                .path()
                .parent()
                .expect("authority root")
        )
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn p16_true_cross_process_race_has_one_winner_for_same_and_different_ids() {
    for different_ids in [false, true] {
        let label = if different_ids { "different" } else { "same" };
        let fixture = fixture(&format!("p16-{label}"));
        let grant = grant(&fixture);
        let target = target_dir(&fixture, &format!("p16-{label}-final"));
        let authority_before = snapshot_files(
            fixture
                .source_registry
                .path()
                .parent()
                .expect("authority root"),
        );
        let source_registry_family_before =
            snapshot_summary(&family_snapshot(fixture.source_registry.path()));
        let destination_registry_family_before =
            snapshot_summary(&family_snapshot(fixture.destination_registry.path()));
        let first_id = format!("prepare-p16-{label}-a");
        let second_id = if different_ids {
            format!("prepare-p16-{label}-b")
        } else {
            first_id.clone()
        };
        let first_context = write_child_context(
            &fixture,
            &grant,
            &target,
            &first_id,
            &format!("p16-{label}-a"),
        );
        let second_context = write_child_context(
            &fixture,
            &grant,
            &target,
            &second_id,
            &format!("p16-{label}-b"),
        );
        let first_ready = fixture.root.join(format!("p16-{label}-a-ready"));
        let second_ready = fixture.root.join(format!("p16-{label}-b-ready"));
        let first_release = fixture.root.join(format!("p16-{label}-a-release"));
        let second_release = fixture.root.join(format!("p16-{label}-b-release"));
        let mut first = spawn_child(
            &first_context,
            &format!("p16-{label}-a"),
            "AFTER_REVERIFY_PRE_PUBLISH",
            &first_ready,
            &first_release,
        );
        let mut second = spawn_child(
            &second_context,
            &format!("p16-{label}-b"),
            "AFTER_REVERIFY_PRE_PUBLISH",
            &second_ready,
            &second_release,
        );
        wait_for_ready(&first_ready, &mut first);
        wait_for_ready(&second_ready, &mut second);
        assert!(
            !target.exists(),
            "target must not exist before post-proof release"
        );
        fs::write(&first_release, b"release").expect("first release");
        fs::write(&second_release, b"release").expect("second release");
        let first_output = first.wait_with_output().expect("first race child");
        let second_output = second.wait_with_output().expect("second race child");
        assert!(
            first_output.status.success(),
            "first race child: {}",
            child_output_summary(&first_output)
        );
        assert!(
            second_output.status.success(),
            "second race child: {}",
            child_output_summary(&second_output)
        );
        let first_result = child_result(
            &fixture
                .root
                .join(format!("child-result-p16-{label}-a.json")),
        );
        let second_result = child_result(
            &fixture
                .root
                .join(format!("child-result-p16-{label}-b.json")),
        );
        let results = [first_result, second_result];
        assert_eq!(
            results.iter().filter(|result| result["ok"] == true).count(),
            1,
            "{label}"
        );
        assert_eq!(
            results
                .iter()
                .filter_map(|result| result["code"].as_str())
                .collect::<Vec<_>>(),
            vec!["PREPARE_CONFLICT"],
            "{label}"
        );
        assert!(target.is_dir(), "{label}");
        assert_eq!(
            authority_before,
            snapshot_files(
                fixture
                    .source_registry
                    .path()
                    .parent()
                    .expect("authority root")
            ),
            "{label}"
        );
        write_machine_evidence(
            &format!("p16-{label}-race.json"),
            &json!({
                "oracle": "P16",
                "case": format!("{label}-operation-id-race"),
                "gate_name": "AFTER_REVERIFY_PRE_PUBLISH",
                "ready_seen": {"first": true, "second": true},
                "publish_attempt_expected": true,
                "target_before_release": {"exists": false},
                "target_after": path_summary(&target),
                "child_ok": results.iter().filter(|result| result["ok"] == true).count(),
                "error_code": results
                    .iter()
                    .filter_map(|result| result["code"].as_str())
                    .collect::<Vec<_>>(),
                "sentinel_sha256_before": Value::Null,
                "sentinel_sha256_after": Value::Null,
                "source_registry_family_sha256_before": source_registry_family_before,
                "source_registry_family_sha256_after": snapshot_summary(&family_snapshot(
                    fixture.source_registry.path(),
                )),
                "destination_registry_family_sha256_before": destination_registry_family_before,
                "destination_registry_family_sha256_after": snapshot_summary(&family_snapshot(
                    fixture.destination_registry.path(),
                )),
                "new_operation_count": 0,
            }),
        );
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn p16_post_reverify_external_empty_and_nonempty_target_competitors_conflict() {
    for nonempty in [false, true] {
        let label = if nonempty { "nonempty" } else { "empty" };
        let fixture = fixture(&format!("p16-late-{label}"));
        let grant = grant(&fixture);
        let target = target_dir(&fixture, &format!("p16-late-{label}-final"));
        let world_before = family_snapshot(&fixture.world);
        let external_before = family_snapshot(&external_registry_path(&fixture.world));
        let source_authority_before = authority_summary(&fixture.source_registry);
        let destination_authority_before = authority_summary(&fixture.destination_registry);
        let candidate_before = snapshot_files(&fixture.candidate);
        let operation_count_before = operation_ids(&fixture.destination_registry).len();
        let context = write_child_context(
            &fixture,
            &grant,
            &target,
            &format!("prepare-p16-late-{label}"),
            &format!("p16-late-{label}"),
        );
        let ready = fixture.root.join(format!("p16-late-{label}-ready"));
        let release = fixture.root.join(format!("p16-late-{label}-release"));
        let mut child = spawn_child(
            &context,
            &format!("p16-late-{label}"),
            "AFTER_REVERIFY_PRE_PUBLISH",
            &ready,
            &release,
        );
        wait_for_ready(&ready, &mut child);
        assert!(!target.exists(), "competitor target starts absent");
        fs::create_dir(&target).expect("competitor target");
        let sentinel = target.join("competitor-sentinel.bin");
        if nonempty {
            fs::write(&sentinel, b"competitor sentinel").expect("competitor sentinel");
        }
        let target_before_release = path_summary(&target);
        let sentinel_before = if nonempty {
            Some(digest_bytes(&fs::read(&sentinel).expect("sentinel before")))
        } else {
            None
        };
        fs::write(&release, b"release").expect("late competitor release");
        let output = child.wait_with_output().expect("late competitor child");
        assert!(
            output.status.success(),
            "late competitor child: {}",
            child_output_summary(&output)
        );
        let result = child_result(
            &fixture
                .root
                .join(format!("child-result-p16-late-{label}.json")),
        );
        assert_eq!(result["ok"], false, "{label}");
        assert_eq!(result["code"], "PREPARE_CONFLICT", "{label}");
        assert_eq!(target_before_release, path_summary(&target), "{label}");
        if nonempty {
            assert_eq!(
                sentinel_before,
                Some(digest_bytes(&fs::read(&sentinel).expect("sentinel after"))),
                "{label} sentinel"
            );
        }
        let orphans = managed_staging_dirs(&fixture.target_parent, &target);
        assert_eq!(orphans.len(), 1, "{label} inert orphan count");
        assert_eq!(
            world_before,
            family_snapshot(&fixture.world),
            "{label} world"
        );
        assert_eq!(
            external_before,
            family_snapshot(&external_registry_path(&fixture.world)),
            "{label} external"
        );
        assert_eq!(
            candidate_before,
            snapshot_files(&fixture.candidate),
            "{label} candidate"
        );
        assert_eq!(
            source_authority_before,
            authority_summary(&fixture.source_registry),
            "{label} source authority"
        );
        assert_eq!(
            destination_authority_before,
            authority_summary(&fixture.destination_registry),
            "{label} destination authority"
        );
        assert_eq!(
            operation_count_before,
            operation_ids(&fixture.destination_registry).len(),
            "{label} operation count"
        );
        write_machine_evidence(
            &format!("p16-late-{label}-competitor.json"),
            &json!({
                "oracle": "P16",
                "case": format!("late-{label}-directory-competitor"),
                "gate_name": "AFTER_REVERIFY_PRE_PUBLISH",
                "ready_seen": true,
                "publish_attempt_expected": true,
                "target_before_release": target_before_release,
                "target_after": path_summary(&target),
                "child_ok": result["ok"],
                "error_code": result["code"],
                "sentinel_sha256_before": sentinel_before,
                "sentinel_sha256_after": if nonempty {
                    Some(digest_bytes(&fs::read(&sentinel).expect("sentinel evidence")))
                } else {
                    None
                },
                "source_registry_family_sha256_before": source_authority_before["file_family"],
                "source_registry_family_sha256_after": authority_summary(&fixture.source_registry)["file_family"],
                "destination_registry_family_sha256_before": destination_authority_before["file_family"],
                "destination_registry_family_sha256_after": authority_summary(&fixture.destination_registry)["file_family"],
                "new_operation_count": operation_ids(&fixture.destination_registry).len() as i64
                    - operation_count_before as i64,
                "inert_orphan_count": orphans.len(),
            }),
        );
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn p17_pre_publish_source_destination_and_candidate_drift_fail_closed() {
    for drift in ["source", "destination", "candidate"] {
        let fixture = fixture(&format!("p17-{drift}"));
        let grant = grant(&fixture);
        let target = target_dir(&fixture, &format!("p17-{drift}-final"));
        let context = write_child_context(
            &fixture,
            &grant,
            &target,
            &format!("prepare-p17-{drift}"),
            &format!("p17-{drift}"),
        );
        let ready = fixture.root.join(format!("p17-{drift}-ready"));
        let release = fixture.root.join(format!("p17-{drift}-release"));
        let mut child = spawn_child(
            &context,
            &format!("p17-{drift}"),
            "PRE_PUBLISH_REVERIFY",
            &ready,
            &release,
        );
        wait_for_ready(&ready, &mut child);
        let world_before = family_snapshot(&fixture.world);
        let external_before = family_snapshot(&external_registry_path(&fixture.world));
        let source_authority_before = authority_summary(&fixture.source_registry);
        let destination_authority_before = authority_summary(&fixture.destination_registry);
        let candidate_before = snapshot_files(&fixture.candidate);
        let target_parent_before = snapshot_files(&fixture.target_parent);
        let target_before = path_summary(&target);
        let operation_count_before = operation_ids(&fixture.destination_registry).len();
        match drift {
            "source" => {
                let control = fixture
                    .source_registry
                    .read_control()
                    .expect("source control");
                let request = TransitionRequest::new_with_binding(
                    "uncertain-p17",
                    control.writer_generation,
                    control.revision,
                    grant.binding.clone(),
                    json!({}),
                )
                .expect("uncertain request");
                fixture
                    .source_registry
                    .mark_transfer_uncertain(&request)
                    .expect("source uncertain");
            }
            "destination" => force_destination_staged(&fixture, &grant),
            "candidate" => {
                let section = fixture.candidate.join("sections/01_identity.json");
                let mut file = fs::OpenOptions::new()
                    .append(true)
                    .open(section)
                    .expect("candidate section");
                file.write_all(b" ").expect("candidate drift");
            }
            _ => unreachable!(),
        }
        fs::write(&release, b"release").expect("p17 release");
        let output = child.wait_with_output().expect("p17 child");
        assert!(
            output.status.success(),
            "p17 child: {}",
            child_output_summary(&output)
        );
        let result = child_result(&fixture.root.join(format!("child-result-p17-{drift}.json")));
        assert_eq!(result["ok"], false, "{drift}");
        assert!(!target.exists(), "{drift}");
        let world_after = family_snapshot(&fixture.world);
        let external_after = family_snapshot(&external_registry_path(&fixture.world));
        let source_authority_after = authority_summary(&fixture.source_registry);
        let destination_authority_after = authority_summary(&fixture.destination_registry);
        let candidate_after = snapshot_files(&fixture.candidate);
        let target_parent_after = snapshot_files(&fixture.target_parent);
        let target_after = path_summary(&target);
        let operation_count_after = operation_ids(&fixture.destination_registry).len();
        write_machine_evidence(
            &format!("p17-pre-{drift}.json"),
            &json!({
                "oracle": "P17",
                "case": "pre-publish-drift",
                "intended_competitor_mutation": drift,
                "mutation_timing": "after-ready-before-release",
                "gate_name": "PRE_PUBLISH_REVERIFY",
                "child_exit_success": output.status.success(),
                "child_result": result,
                "source_world_before": snapshot_summary(&world_before),
                "source_world_after": snapshot_summary(&world_after),
                "source_external_before": snapshot_summary(&external_before),
                "source_external_after": snapshot_summary(&external_after),
                "source_authority_before": source_authority_before,
                "source_authority_after": source_authority_after,
                "destination_authority_before": destination_authority_before,
                "destination_authority_after": destination_authority_after,
                "candidate_before": snapshot_summary(&candidate_before),
                "candidate_after": snapshot_summary(&candidate_after),
                "target_parent_before": snapshot_summary(&target_parent_before),
                "target_parent_after": snapshot_summary(&target_parent_after),
                "target_before": target_before,
                "target_after": target_after,
                "new_operation_count": operation_count_after as i64 - operation_count_before as i64,
            }),
        );
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn p17_post_publish_destination_drift_fails_closed_without_repairing_final() {
    let fixture = fixture("p17-post-publish");
    let grant = grant(&fixture);
    let target = target_dir(&fixture, "p17-post-publish-final");
    let context = write_child_context(
        &fixture,
        &grant,
        &target,
        "prepare-p17-post-publish",
        "p17-post-publish",
    );
    let ready = fixture.root.join("p17-post-publish-ready");
    let release = fixture.root.join("p17-post-publish-release");
    let mut child = spawn_child(
        &context,
        "p17-post-publish",
        "POST_PUBLISH_PRE_REPLY",
        &ready,
        &release,
    );
    wait_for_ready(&ready, &mut child);
    assert!(target.is_dir(), "post-publish target");
    let world_before = family_snapshot(&fixture.world);
    let external_before = family_snapshot(&external_registry_path(&fixture.world));
    let source_authority_before = authority_summary(&fixture.source_registry);
    let destination_authority_before = authority_summary(&fixture.destination_registry);
    let candidate_before = snapshot_files(&fixture.candidate);
    let target_parent_before = snapshot_files(&fixture.target_parent);
    let target_before = disk_tree_summary(&target);
    let operation_count_before = operation_ids(&fixture.destination_registry).len();
    force_destination_staged(&fixture, &grant);
    fs::write(&release, b"release").expect("post-publish release");
    let output = child.wait_with_output().expect("post-publish child");
    assert!(
        output.status.success(),
        "post-publish child: {}",
        child_output_summary(&output)
    );
    let result = child_result(&fixture.root.join("child-result-p17-post-publish.json"));
    assert_eq!(result["ok"], false);
    assert!(!result["code"].as_str().unwrap_or_default().is_empty());
    let world_after = family_snapshot(&fixture.world);
    let external_after = family_snapshot(&external_registry_path(&fixture.world));
    let source_authority_after = authority_summary(&fixture.source_registry);
    let destination_authority_after = authority_summary(&fixture.destination_registry);
    let candidate_after = snapshot_files(&fixture.candidate);
    let target_parent_after = snapshot_files(&fixture.target_parent);
    let target_after = disk_tree_summary(&target);
    let operation_count_after = operation_ids(&fixture.destination_registry).len();
    assert_eq!(target_before, target_after);
    write_machine_evidence(
        "p17-post-publish.json",
        &json!({
            "oracle": "P17",
            "case": "post-publish-drift",
            "intended_competitor_mutation": "destination-staged",
            "mutation_timing": "after-publish-before-reply",
            "gate_name": "POST_PUBLISH_PRE_REPLY",
            "child_exit_success": output.status.success(),
            "child_result": result,
            "source_world_before": snapshot_summary(&world_before),
            "source_world_after": snapshot_summary(&world_after),
            "source_external_before": snapshot_summary(&external_before),
            "source_external_after": snapshot_summary(&external_after),
            "source_authority_before": source_authority_before,
            "source_authority_after": source_authority_after,
            "destination_authority_before": destination_authority_before,
            "destination_authority_after": destination_authority_after,
            "candidate_before": snapshot_summary(&candidate_before),
            "candidate_after": snapshot_summary(&candidate_after),
            "target_parent_before": snapshot_summary(&target_parent_before),
            "target_parent_after": snapshot_summary(&target_parent_after),
            "target_before": target_before,
            "target_after": target_after,
            "new_operation_count": operation_count_after as i64 - operation_count_before as i64,
            "final_target_repaired": false,
        }),
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn p18_post_publish_sigkill_exact_retry_is_read_only() {
    let fixture = fixture("p18");
    let grant = grant(&fixture);
    let target = target_dir(&fixture, "p18-final");
    let authority_before = snapshot_files(
        fixture
            .source_registry
            .path()
            .parent()
            .expect("authority root"),
    );
    let operations_before = operation_ids(&fixture.destination_registry);
    let context = write_child_context(&fixture, &grant, &target, "prepare-p18", "p18");
    let ready = fixture.root.join("p18-ready");
    let release = fixture.root.join("p18-release");
    let mut child = spawn_child(&context, "p18", "POST_PUBLISH_PRE_REPLY", &ready, &release);
    wait_for_ready(&ready, &mut child);
    assert!(target.is_dir(), "published target must exist before kill");
    let before = snapshot_files(&target);
    let _ = child.kill();
    let output = child.wait_with_output().expect("killed p18 child");
    assert!(
        !output.status.success(),
        "SIGKILL child unexpectedly succeeded: {}",
        child_output_summary(&output)
    );
    let retry = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p18",
        &target,
    )
    .expect("exact final retry");
    assert_eq!(before, snapshot_files(&target));
    assert_eq!(retry.prepare_operation_id, "prepare-p18");
    assert_eq!(
        authority_before,
        snapshot_files(
            fixture
                .source_registry
                .path()
                .parent()
                .expect("authority root")
        )
    );
    assert_eq!(
        operations_before,
        operation_ids(&fixture.destination_registry)
    );
    let other = prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-p18-other",
        &target,
    )
    .expect_err("different operation must not replay final");
    assert_eq!(other.code(), "PREPARE_CONFLICT");
    assert_eq!(before, snapshot_files(&target));
}
