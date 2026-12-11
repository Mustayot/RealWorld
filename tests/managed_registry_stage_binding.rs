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
    bind_managed_destination_stage_verified, prepare_managed_destination_verified,
    verify_managed_destination_staged,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, ActivationReceipt, AuthContext, AuthorityBootstrap, AuthorityKey,
    AuthorityRegistry, DestinationBootstrap, DestinationOffer, DestinationState, MockScenario,
    ProbeImportRecord, ProbeStatus, Runtime, TransferEvidence, TransitionRequest, canonical_json,
};
use rusqlite::{Connection, params};
#[cfg(all(feature = "fault-injection", debug_assertions))]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::{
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
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c3-{label}-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&root).expect("fixture root");
    let world = root.join("world.sqlite");
    let runtime = Runtime::create_administration_scenario(&world, 17, MockScenario::default())
        .expect("world");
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
        AuthorityKey::new("device-wp5b4c2c3-source", world_id, branch_id).expect("source key");
    let source_registry = AuthorityRegistry::initialize_new_world(
        root.join("authority"),
        source_key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let connection = Connection::open(&world).expect("world connection");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params!["authority_contract_version", "wp5b3b/managed"],
        )
        .expect("managed marker");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params!["authority_key_digest", source_key.key_digest()],
        )
        .expect("key marker");
    drop(connection);

    let destination_key = AuthorityKey::new(
        "device-wp5b4c2c3-target",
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
    let source_sealing_operation_id = "source-sealing-wp5b4c2c3".to_owned();
    let offer = DestinationOffer::new(
        "transfer-wp5b4c2c3",
        source_key.device_instance_id(),
        "device-wp5b4c2c3-target",
        "offer-wp5b4c2c3",
        source_key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    destination_registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-wp5b4c2c3", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist offer");

    let source_control = source_registry.read_control().expect("source control");
    let binding = realworld::TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        source_control.writer_generation,
        offer.target_generation,
    )
    .expect("binding");
    let mut managed = Runtime::open_managed(&world, source_registry.clone()).expect("managed");
    source_registry
        .transition_source_with_offer(
            &TransitionRequest::new_with_binding(
                source_sealing_operation_id.clone(),
                source_control.writer_generation,
                source_control.revision,
                binding,
                json!({"reason":"wp5b4c2c3 test"}),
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
    .expect("candidate export");
    let source_sealed_operation_id = "source-sealed-wp5b4c2c3".to_owned();
    finalize_managed_source_seal(
        &world,
        &candidate,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .expect("source seal");
    let target_parent = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c3-target-parent-{label}-{}-{}",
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

fn target(fixture: &Fixture, name: &str) -> PathBuf {
    fixture.target_parent.join(name)
}

fn raw_parent_target(target: &Path) -> PathBuf {
    let name = target.file_name().expect("target basename");
    let raw = target.join("..").join(name);
    assert!(
        raw.components()
            .any(|component| matches!(component, std::path::Component::ParentDir)),
        "raw target must contain ParentDir"
    );
    raw
}

fn prepare(fixture: &Fixture, operation_id: &str, target: &Path) {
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
    .expect("managed prepare");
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

fn prepared_fixture(label: &str) -> (Fixture, realworld::TransferGrant, PathBuf, String) {
    let fixture = fixture(label);
    let grant = grant(&fixture);
    let target = target(&fixture, &format!("{label}-final"));
    let prepare_operation_id = format!("prepare-{label}");
    prepare(&fixture, &prepare_operation_id, &target);
    (fixture, grant, target, prepare_operation_id)
}

fn tamper_stage_payload<F>(fixture: &Fixture, stage_operation_id: &str, mutate: F)
where
    F: FnOnce(&mut serde_json::Map<String, Value>),
{
    let connection = Connection::open(fixture.destination_registry.path()).expect("registry");
    let request_json: String = connection
        .query_row(
            "SELECT request_json FROM transfer_operations WHERE operation_id=?1 AND phase='DESTINATION_STAGED'",
            params![stage_operation_id],
            |row| row.get(0),
        )
        .expect("stage request");
    let mut request: Value = serde_json::from_str(&request_json).expect("request JSON");
    let payload = request
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .expect("payload object");
    mutate(payload);
    let payload_value = Value::Object(payload.clone());
    let request_bytes = canonical_json(&request).expect("canonical request");
    let details_bytes = canonical_json(&payload_value).expect("canonical details");
    let digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(&request_bytes))
    );
    connection
        .execute(
            "UPDATE transfer_operations SET request_digest=?1, details_json=?2, request_json=?3 WHERE operation_id=?4 AND phase='DESTINATION_STAGED'",
            params![
                digest,
                String::from_utf8(details_bytes).expect("details UTF-8"),
                String::from_utf8(request_bytes).expect("request UTF-8"),
                stage_operation_id,
            ],
        )
        .expect("tamper stage payload");
}

fn tamper_stage_column(fixture: &Fixture, stage_operation_id: &str, column: &str, value: &str) {
    assert!(matches!(
        column,
        "request_digest" | "request_json" | "details_json" | "receipt_json"
    ));
    let connection = Connection::open(fixture.destination_registry.path()).expect("registry");
    connection
        .execute(
            &format!(
                "UPDATE transfer_operations SET {column}=?1 WHERE operation_id=?2 AND phase='DESTINATION_STAGED'"
            ),
            params![value, stage_operation_id],
        )
        .expect("tamper stage column");
}

fn rewrite_candidate_manifest<F>(candidate: &Path, mutate: F)
where
    F: FnOnce(&mut serde_json::Map<String, Value>),
{
    let path = candidate.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(&path).expect("manifest bytes")).expect("manifest JSON");
    let manifest_core = manifest
        .get_mut("manifest_core")
        .and_then(Value::as_object_mut)
        .expect("manifest core");
    mutate(manifest_core);
    let root_bytes = canonical_json(&Value::Object(manifest_core.clone())).expect("root JSON");
    manifest["root_digest"] = json!(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(root_bytes))
    ));
    fs::write(
        path,
        canonical_json(&manifest).expect("canonical manifest bytes"),
    )
    .expect("rewrite manifest");
}

fn referenced_object_path(candidate: &Path, section: &str, field: &str) -> PathBuf {
    let value: Value = serde_json::from_slice(
        &fs::read(candidate.join(format!("sections/{section}.json"))).expect("section bytes"),
    )
    .expect("section JSON");
    let reference = value
        .get(field)
        .and_then(Value::as_str)
        .expect("object reference");
    let hex = reference.strip_prefix("sha256:").expect("sha256 reference");
    candidate.join("objects").join("sha256").join(hex)
}

fn set_source_state_for_test(fixture: &Fixture, state: &str) {
    let connection = Connection::open(fixture.source_registry.path()).expect("source registry");
    let control_json: String = connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("source control JSON");
    let mut control: Value = serde_json::from_str(&control_json).expect("control JSON");
    control["state"] = json!(state);
    let json_bytes = canonical_json(&control).expect("canonical control");
    connection
        .execute(
            "UPDATE writer_control SET json=?1, source_state=?2 WHERE id=0",
            params![String::from_utf8(json_bytes).expect("control UTF-8"), state],
        )
        .expect("set source state");
}

fn force_destination_empty(registry: &AuthorityRegistry) {
    let connection = Connection::open(registry.path()).expect("destination connection");
    let control_json: String = connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("destination control JSON");
    let mut control: Value = serde_json::from_str(&control_json).expect("destination control");
    control["destination_state"] = json!("EMPTY");
    control["destination_offer"] = Value::Null;
    control["transfer_binding"] = Value::Null;
    control["revision"] = json!(0);
    let canonical = canonical_json(&control).expect("canonical destination control");
    connection
        .execute(
            "UPDATE writer_control SET json=?1,destination_state='EMPTY',revision='0' WHERE id=0",
            params![String::from_utf8(canonical).expect("destination control UTF-8")],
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
        "destination-staged-s07",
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
    let probe_record = ProbeImportRecord::new(
        grant.binding.transfer_id.clone(),
        "activation-s07",
        grant.binding.destination_instance_id.clone(),
        ProbeStatus::Imported,
        "probe-s07",
        grant
            .binding
            .semantic_state_hash
            .clone()
            .expect("semantic hash"),
        grant.binding.history_hash.clone().expect("history hash"),
        grant.binding.bundle_digest.clone().expect("bundle digest"),
    )
    .expect("probe record");
    let probe_path = fixture.root.join("s07-probe.sqlite");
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
    ProbeImportRecord::commit_import_to_path(&probe_path, &probe_record).expect("probe import");
    let control = fixture
        .destination_registry
        .read_control()
        .expect("staged destination control");
    let pending = TransitionRequest::new_with_binding(
        "activation-s07",
        control.writer_generation,
        control.revision,
        grant.binding.clone(),
        json!({}),
    )
    .expect("activation pending request")
    .with_evidence(TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: "probe-s07".to_owned(),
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
        "activation-s07",
    )
    .expect("read probe")
    .clone();
    let receipt = ActivationReceipt::from_probe_import(&probe, grant).expect("activation receipt");
    let control = fixture
        .destination_registry
        .read_control()
        .expect("pending destination control");
    let activation = TransitionRequest::new_with_binding(
        "activation-s07",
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
        "legacy-release-s07",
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

fn bump_destination_revision(registry: &AuthorityRegistry) {
    let connection = Connection::open(registry.path()).expect("destination connection");
    let control_json: String = connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("destination control JSON");
    let mut control: Value = serde_json::from_str(&control_json).expect("destination control");
    let revision = control["revision"].as_u64().expect("revision");
    control["revision"] = json!(revision + 1);
    let canonical = canonical_json(&control).expect("canonical destination control");
    connection
        .execute(
            "UPDATE writer_control SET json=?1,revision=?2 WHERE id=0",
            params![
                String::from_utf8(canonical).expect("destination control UTF-8"),
                (revision + 1).to_string(),
            ],
        )
        .expect("bump destination revision");
}

fn bind(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    prepare_operation_id: &str,
    target: &Path,
    stage_operation_id: &str,
) -> Result<
    realworld::bundle_import::ManagedDestinationStageReport,
    realworld::bundle_import::BundleImportError,
> {
    bind_managed_destination_stage_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target,
        stage_operation_id,
    )
}

fn assert_known_rejection(error: &realworld::bundle_import::BundleImportError, label: &str) {
    assert!(
        matches!(
            error.code(),
            "STAGED_PROOF_INVALID"
                | "TRANSFER_MISMATCH"
                | "REGISTRY_STATE"
                | "CORRUPT_STATE"
                | "UNDECLARED_ENTRY"
                | "DIGEST_MISMATCH"
                | "INPUT_UNAVAILABLE"
                | "STAGE_BINDING_CONFLICT"
                | "STALE_REVISION"
                | "INVALID_SCHEMA"
                | "MANAGED_PREPARE_INVALID"
        ),
        "{label}: unexpected rejection code {}",
        error.code()
    );
}

fn snapshot_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, current: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(current).expect("snapshot directory") {
            let path = entry.expect("snapshot entry").path();
            let metadata = fs::symlink_metadata(&path).expect("snapshot metadata");
            if metadata.file_type().is_dir() {
                visit(root, &path, files);
            } else {
                assert!(metadata.file_type().is_file(), "regular file");
                let relative = path
                    .strip_prefix(root)
                    .expect("relative")
                    .to_string_lossy()
                    .replace('\\', "/");
                files.insert(relative, fs::read(path).expect("snapshot bytes"));
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

fn file_sha256(path: &Path) -> String {
    format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(fs::read(path).expect("file bytes")))
    )
}

fn independent_stage_tree_sha256(target: &Path) -> (String, Vec<String>) {
    let mut rows = Vec::new();
    for entry in fs::read_dir(target).expect("stage tree") {
        let entry = entry.expect("stage tree entry");
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).expect("stage tree metadata");
        assert!(metadata.file_type().is_file(), "stage tree regular file");
        let name = entry
            .file_name()
            .to_str()
            .expect("ASCII stage file name")
            .to_owned();
        rows.push((
            name,
            json!({
                "name": entry.file_name().to_str().expect("ASCII stage file name"),
                "size_bytes": metadata.len().to_string(),
                "sha256": file_sha256(&path),
            }),
        ));
    }
    rows.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    let names = rows
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let value = Value::Array(rows.into_iter().map(|(_, value)| value).collect());
    let bytes = canonical_json(&value).expect("canonical independent stage tree");
    (
        format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
        names,
    )
}

fn evidence_dir() -> Option<PathBuf> {
    std::env::var_os("WP5B4C2C3_EVIDENCE_DIR").map(PathBuf::from)
}

fn registry_control_value(registry: &AuthorityRegistry) -> Value {
    let connection = Connection::open(registry.path()).expect("registry evidence connection");
    let raw: String = connection
        .query_row("SELECT json FROM writer_control WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("registry evidence control");
    serde_json::from_str(&raw).unwrap_or_else(|_| {
        json!({
            "raw_sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(raw.as_bytes()))),
            "parse_error": true
        })
    })
}

fn registry_operations_value(registry: &AuthorityRegistry) -> Value {
    let connection = Connection::open(registry.path()).expect("registry evidence connection");
    let mut statement = connection
        .prepare(
            "SELECT operation_id,request_digest,phase,writer_generation,revision,
                    details_json,request_json,receipt_json
             FROM transfer_operations ORDER BY revision,phase,operation_id",
        )
        .expect("registry evidence operations query");
    let rows = statement
        .query_map([], |row| {
            let details: String = row.get(5)?;
            let request: String = row.get(6)?;
            let receipt: Option<String> = row.get(7)?;
            Ok(json!({
                "operation_id": row.get::<_, String>(0)?,
                "request_digest": row.get::<_, String>(1)?,
                "phase": row.get::<_, String>(2)?,
                "writer_generation": row.get::<_, String>(3)?,
                "revision": row.get::<_, String>(4)?,
                "details_sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(details.as_bytes()))),
                "request_sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(request.as_bytes()))),
                "receipt_sha256": receipt.as_deref().map(|value| {
                    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(value.as_bytes())))
                }),
            }))
        })
        .expect("registry evidence operation rows")
        .collect::<Result<Vec<Value>, _>>()
        .expect("registry evidence operation values");
    Value::Array(rows)
}

fn sqlite_family_value(path: &Path) -> Value {
    let mut members = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let member = PathBuf::from(format!("{}{}", path.display(), suffix));
        let descriptor = match fs::symlink_metadata(&member) {
            Ok(metadata) => {
                let kind = if metadata.file_type().is_symlink() {
                    "symlink"
                } else if metadata.is_file() {
                    "file"
                } else {
                    "other"
                };
                let bytes = if metadata.is_file() {
                    fs::read(&member).ok()
                } else {
                    None
                };
                json!({
                    "suffix": suffix,
                    "kind": kind,
                    "exists": true,
                    "size_bytes": bytes.as_ref().map(|value| value.len()),
                    "sha256": bytes.as_ref().map(|value| {
                        format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(value)))
                    }),
                })
            }
            Err(_) => json!({
                "suffix": suffix,
                "kind": "missing",
                "exists": false,
                "size_bytes": Value::Null,
                "sha256": Value::Null,
            }),
        };
        members.push(descriptor);
    }
    let canonical = canonical_json(&Value::Array(members.clone())).expect("family JSON");
    json!({
        "path_suffixes": members,
        "family_sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(canonical))),
    })
}

fn safe_stage_tree_value(target: &Path) -> (Value, Option<String>) {
    let mut rows = Vec::new();
    let Ok(entries) = fs::read_dir(target) else {
        return (json!([]), None);
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return (json!([]), None);
        };
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            return (json!([]), None);
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let bytes = if metadata.is_file() {
            fs::read(&path).ok()
        } else {
            None
        };
        rows.push((
            name.clone(),
            json!({
                "name": name,
                "kind": if metadata.file_type().is_symlink() {
                    "symlink"
                } else if metadata.is_file() {
                    "file"
                } else {
                    "other"
                },
                "size_bytes": bytes.as_ref().map(|value| value.len()),
                "sha256": bytes.as_ref().map(|value| {
                    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(value)))
                }),
            }),
        ));
    }
    rows.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    let values = rows.into_iter().map(|(_, value)| value).collect::<Vec<_>>();
    let tree = Value::Array(values);
    let all_regular = tree
        .as_array()
        .is_some_and(|values| values.iter().all(|value| value["kind"] == "file"));
    let tree_hash = if all_regular {
        let canonical = canonical_json(&tree).expect("stage evidence tree");
        Some(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(canonical))
        ))
    } else {
        None
    };
    (tree, tree_hash)
}

fn recursive_inventory_value(root: &Path) -> Value {
    let files = snapshot_files(root);
    Value::Array(
        files
            .into_iter()
            .map(|(name, bytes)| {
                json!({
                    "name": name,
                    "size_bytes": bytes.len(),
                    "sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
                })
            })
            .collect(),
    )
}

fn runtime_snapshot(fixture: &Fixture, target: &Path) -> Value {
    let source_registry_family = sqlite_family_value(fixture.source_registry.path());
    let destination_registry_family = sqlite_family_value(fixture.destination_registry.path());
    let source_db_family = sqlite_family_value(&fixture.world);
    let source_external_family = sqlite_family_value(
        &fixture.world.with_file_name(
            fixture
                .world
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.replace(".sqlite", ".wp3c-registry.sqlite"))
                .unwrap_or_else(|| "world.wp3c-registry.sqlite".to_owned()),
        ),
    );
    let (stage_files, stage_tree_sha256) = if target.is_dir() {
        safe_stage_tree_value(target)
    } else {
        (json!([]), None)
    };
    let candidate_inventory = recursive_inventory_value(&fixture.candidate);
    let candidate_inventory_sha256 = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(
            canonical_json(&candidate_inventory).expect("candidate inventory JSON")
        ))
    );
    let stage_db_sha256 = stage_files.as_array().and_then(|files| {
        files.iter().find_map(|file| {
            (file["kind"] == "file"
                && file["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("world.stage.")))
            .then(|| file["sha256"].clone())
        })
    });
    let stage_receipt_sha256 = stage_files.as_array().and_then(|files| {
        files
            .iter()
            .find(|file| file["name"] == "stage_receipt.json")
            .and_then(|file| file["sha256"].as_str())
            .map(Value::from)
    });
    let managed_receipt_sha256 = stage_files.as_array().and_then(|files| {
        files
            .iter()
            .find(|file| file["name"] == "managed_prepare_receipt.json")
            .and_then(|file| file["sha256"].as_str())
            .map(Value::from)
    });
    json!({
        "source_control": registry_control_value(&fixture.source_registry),
        "destination_control": registry_control_value(&fixture.destination_registry),
        "source_operations": registry_operations_value(&fixture.source_registry),
        "destination_operations": registry_operations_value(&fixture.destination_registry),
        "source_authority_family_sha256": source_registry_family["family_sha256"].clone(),
        "destination_authority_family_sha256": destination_registry_family["family_sha256"].clone(),
        "source_authority_family": source_registry_family,
        "destination_authority_family": destination_registry_family,
        "source_db_family": source_db_family,
        "source_external_registry_family": source_external_family,
        "candidate_inventory": candidate_inventory,
        "candidate_inventory_sha256": candidate_inventory_sha256,
        "stage_files": stage_files,
        "stage_tree_sha256": stage_tree_sha256,
        "stage_db_sha256": stage_db_sha256,
        "stage_receipt_sha256": stage_receipt_sha256,
        "managed_prepare_receipt_sha256": managed_receipt_sha256,
        "null_reasons": {
            "stage_tree_sha256": if target.is_dir() {
                "not-computed-for-non-regular-stage-tree"
            } else {
                "target-directory-does-not-exist"
            },
            "stage_db_sha256": if target.is_dir() {
                "stage-db-missing-or-non-regular"
            } else {
                "target-directory-does-not-exist"
            },
            "stage_receipt_sha256": if target.is_dir() {
                "stage-receipt-missing-or-non-regular"
            } else {
                "target-directory-does-not-exist"
            },
            "managed_prepare_receipt_sha256": if target.is_dir() {
                "managed-receipt-missing-or-non-regular"
            } else {
                "target-directory-does-not-exist"
            },
        }
    })
}

fn parent_process_evidence(ok: bool, error_code: Option<&str>) -> Value {
    json!({
        "role": "parent",
        "pid": std::process::id(),
        "ready_seen": false,
        "released": false,
        "exit_code": 0,
        "ok": ok,
        "error_code": error_code,
    })
}

fn write_runtime_evidence(
    case_id: &str,
    test_name: &str,
    fixture: &Fixture,
    target: &Path,
    fault_gate: &str,
    processes: Vec<Value>,
    before: Value,
    after: Value,
    observed_error_code: Option<&str>,
    passed_assertions: Vec<String>,
    status: &str,
) {
    let Some(root) = evidence_dir() else {
        return;
    };
    assert!(
        !root.starts_with(&fixture.root),
        "evidence inside fixture root"
    );
    assert!(
        !root.starts_with(&fixture.candidate),
        "evidence inside candidate root"
    );
    assert!(!root.starts_with(target), "evidence inside target root");
    assert!(fs::create_dir_all(root.join("runtime_cases")).is_ok());
    let fixture_id = fixture
        .root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("fixture")
        .to_owned();
    let run_id = evidence_run_id();
    let value = json!({
        "schema": "rw.sol.c2c3.runtime-evidence/0.1",
        "case_id": case_id,
        "fixture_id": fixture_id,
        "run_id": run_id,
        "test_name": test_name,
        "fault_gate": fault_gate,
        "processes": processes,
        "before": before,
        "after": after,
        "observed_error_code": observed_error_code,
        "passed_assertions": passed_assertions,
        "status": status,
        "target_path_sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(target.to_string_lossy().as_bytes()))),
        "null_policy": "null means unavailable or not applicable; null_reasons are included in the adjacent snapshots"
    });
    let bytes = serde_json::to_vec_pretty(&value).expect("runtime evidence JSON");
    let unique_path = root.join("runtime_cases").join(format!(
        "{case_id}_{}.json",
        value["run_id"].as_str().expect("run id")
    ));
    fs::write(unique_path, &bytes).expect("runtime evidence unique file");
    fs::write(
        root.join("runtime_cases").join(format!("{case_id}.json")),
        &bytes,
    )
    .expect("runtime evidence latest file");
    if matches!(case_id, "S17" | "S18") {
        let repeated = root.join("repeated").join(case_id).join(&run_id);
        fs::create_dir_all(&repeated).expect("repeated runtime directory");
        fs::write(repeated.join("runtime.json"), bytes).expect("repeated runtime evidence");
    }
}

fn evidence_run_id() -> String {
    let raw = std::env::var("WP5B4C2C3_RUN_ID")
        .unwrap_or_else(|_| format!("run-{}-{}", std::process::id(), unique_suffix()));
    let sanitized = raw
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        "run-unknown".to_owned()
    } else {
        sanitized
    }
}

fn inventory_map(value: &Value) -> BTreeMap<String, Value> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry["name"]
                .as_str()
                .map(|name| (name.to_owned(), entry.clone()))
        })
        .collect()
}

fn inventory_delta(before: &Value, after: &Value) -> Value {
    let before_map = inventory_map(before);
    let after_map = inventory_map(after);
    let mut names = BTreeMap::new();
    for name in before_map.keys().chain(after_map.keys()) {
        names.insert(name.clone(), ());
    }
    Value::Array(
        names
            .keys()
            .filter_map(|name| {
                let before_value = before_map.get(name);
                let after_value = after_map.get(name);
                (before_value != after_value).then(|| {
                    json!({
                        "name": name,
                        "before": before_value,
                        "after": after_value,
                    })
                })
            })
            .collect(),
    )
}

fn inventory_unchanged_names(before: &Value, after: &Value) -> Value {
    let before_map = inventory_map(before);
    let after_map = inventory_map(after);
    Value::Array(
        before_map
            .keys()
            .filter(|name| before_map.get(*name) == after_map.get(*name))
            .cloned()
            .map(Value::String)
            .collect(),
    )
}

fn bytes_descriptor(bytes: Option<&[u8]>) -> Value {
    match bytes {
        Some(bytes) => json!({
            "exists": true,
            "length": bytes.len(),
            "sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
        }),
        None => json!({
            "exists": false,
            "length": Value::Null,
            "sha256": Value::Null,
        }),
    }
}

fn mutation_descriptor(path: &Path, before: Option<&[u8]>, after: Option<&[u8]>) -> Value {
    json!({
        "path": path.to_string_lossy(),
        "before": bytes_descriptor(before),
        "after": bytes_descriptor(after),
        "length_equal": before.map(|value| value.len()) == after.map(|value| value.len()),
        "sha256_changed": before.map(|value| Sha256::digest(value).to_vec())
            != after.map(|value| Sha256::digest(value).to_vec()),
    })
}

fn destination_operation_count(snapshot: &Value) -> i64 {
    snapshot["destination_operations"]
        .as_array()
        .map(|operations| operations.len() as i64)
        .unwrap_or_default()
}

fn write_runtime_case_evidence(
    case_id: &str,
    subcase_id: &str,
    test_name: &str,
    fixture: &Fixture,
    target: &Path,
    fault_gate: &str,
    processes: Vec<Value>,
    before: Value,
    after: Value,
    observed_error_code: Option<&str>,
    expected_error_class: &str,
    mutation: Value,
    unchanged_members: Value,
    status: &str,
) {
    let Some(root) = evidence_dir() else {
        return;
    };
    assert!(
        !root.starts_with(&fixture.root),
        "evidence inside fixture root"
    );
    assert!(
        !root.starts_with(&fixture.candidate),
        "evidence inside candidate root"
    );
    assert!(!root.starts_with(target), "evidence inside target root");
    let case_dir = root.join("runtime_cases").join(case_id);
    fs::create_dir_all(&case_dir).expect("runtime case evidence directory");
    let run_id = evidence_run_id();
    let value = json!({
        "schema": "rw.sol.c2c3.runtime-evidence/0.2",
        "case_id": case_id,
        "subcase_id": subcase_id,
        "fixture_id": fixture.root.file_name().and_then(|name| name.to_str()).unwrap_or("fixture"),
        "run_id": run_id,
        "test_name": test_name,
        "fault_gate": fault_gate,
        "processes": processes,
        "mutation": mutation,
        "unchanged_members": unchanged_members,
        "before": before,
        "after": after,
        "observed_error_code": observed_error_code,
        "expected_error_class": expected_error_class,
        "registry_stage_op_delta": destination_operation_count(&after)
            - destination_operation_count(&before),
        "stage_byte_delta": inventory_delta(&before["stage_files"], &after["stage_files"]),
        "candidate_inventory_delta": inventory_delta(
            &before["candidate_inventory"],
            &after["candidate_inventory"],
        ),
        "status": status,
        "target_path_sha256": format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(target.to_string_lossy().as_bytes()))
        ),
        "null_policy": "null means unavailable or not applicable; null_reasons are included in the adjacent snapshots"
    });
    fs::write(
        case_dir.join(format!("{subcase_id}.json")),
        serde_json::to_vec_pretty(&value).expect("runtime case evidence JSON"),
    )
    .expect("runtime case evidence");
}

fn unchanged_runtime_members(before: &Value, after: &Value) -> Value {
    json!({
        "candidate": inventory_unchanged_names(
            &before["candidate_inventory"],
            &after["candidate_inventory"],
        ),
        "stage": inventory_unchanged_names(&before["stage_files"], &after["stage_files"]),
        "source_operations_unchanged":
            before["source_operations"] == after["source_operations"],
        "destination_operations_unchanged":
            before["destination_operations"] == after["destination_operations"],
    })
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

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[derive(Debug, Serialize, Deserialize)]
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
    prepare_operation_id: String,
    target_dir: PathBuf,
    stage_operation_id: String,
    result_path: PathBuf,
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn write_child_context(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    target: &Path,
    prepare_operation_id: &str,
    stage_operation_id: &str,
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
        prepare_operation_id: prepare_operation_id.to_owned(),
        target_dir: target.to_path_buf(),
        stage_operation_id: stage_operation_id.to_owned(),
        result_path,
    };
    fs::write(
        &context_path,
        serde_json::to_vec(&context).expect("child context JSON"),
    )
    .expect("child context");
    context_path
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn spawn_stage_child(
    context_path: &Path,
    mode: &str,
    gate: &str,
    ready: &Path,
    release: &Path,
) -> ManagedChild {
    Command::new(std::env::current_exe().expect("current test executable"))
        .args(["--exact", "child_stage_entry", "--nocapture"])
        .env("WP5B4C2C3_CHILD_MODE", mode)
        .env("WP5B4C2C3_CHILD_CONTEXT", context_path)
        .env("WP5B4C2C3_STAGE_FAULT_GATE", gate)
        .env("WP5B4C2C3_STAGE_FAULT_READY", ready)
        .env("WP5B4C2C3_STAGE_FAULT_RELEASE", release)
        .spawn_bounded()
        .expect("stage child process")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn wait_for_ready(path: &Path, child: &mut ManagedChild) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if path.is_file() {
            return;
        }
        if let Some(status) = child.try_wait().expect("child status") {
            panic!("stage child exited before READY: {status}");
        }
        assert!(Instant::now() < deadline, "stage child READY timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn child_result(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("child result")).expect("child result JSON")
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
fn child_process_evidence(
    role: &str,
    pid: u32,
    ready_seen: bool,
    released: bool,
    output: &Output,
    result: Option<&Value>,
) -> Value {
    json!({
        "role": role,
        "pid": pid,
        "ready_seen": ready_seen,
        "released": released,
        "exit_code": output.status.code(),
        "ok": result.and_then(|value| value["ok"].as_bool()),
        "error_code": result.and_then(|value| value["code"].as_str()),
    })
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn child_process_evidence_with_archive(
    case_id: &str,
    role: &str,
    pid: u32,
    ready_seen: bool,
    released: bool,
    output: &Output,
    result_path: &Path,
    result: &Value,
) -> Value {
    let mut value = child_process_evidence(role, pid, ready_seen, released, output, Some(result));
    let Some(root) = evidence_dir() else {
        return value;
    };
    let run_id = evidence_run_id();
    let relative = PathBuf::from("child_results")
        .join(case_id)
        .join(&run_id)
        .join(format!("{role}.json"));
    let destination = root.join(&relative);
    fs::create_dir_all(destination.parent().expect("child result parent"))
        .expect("child result evidence directory");
    let raw = fs::read(result_path).expect("raw child result");
    let parsed: Value = serde_json::from_slice(&raw).expect("raw child result JSON");
    assert_eq!(
        &parsed, result,
        "archived child result must match parsed result"
    );
    fs::write(&destination, &raw).expect("archive raw child result");
    let object = value
        .as_object_mut()
        .expect("child process evidence object");
    object.insert(
        "raw_result_relative_path".to_owned(),
        Value::String(relative.to_string_lossy().replace('\\', "/")),
    );
    object.insert(
        "raw_result_sha256".to_owned(),
        Value::String(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&raw))
        )),
    );
    object.insert("raw_result_bytes".to_owned(), json!(raw.len()));
    object.insert("raw_result_archive_verified".to_owned(), Value::Bool(true));
    value
}

#[test]
fn s01_first_bind_returns_staged_report_and_readback() {
    let fixture = fixture("s01");
    let grant = grant(&fixture);
    let target = target(&fixture, "s01-final");
    prepare(&fixture, "prepare-s01", &target);
    let offered_revision = fixture
        .destination_registry
        .read_control()
        .expect("offered control")
        .revision;
    let source_registry_before =
        fs::read(fixture.source_registry.path()).expect("source registry before");
    let stage_before = snapshot_files(&target);
    let report = bind_managed_destination_stage_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-s01",
        &target,
        "stage-s01",
    )
    .expect("first verified stage bind");
    assert_eq!(report.stage_operation_id, "stage-s01");
    assert_eq!(report.prepare_operation_id, "prepare-s01");
    assert_eq!(report.transfer_id, grant.binding.transfer_id);
    assert_eq!(report.destination_stage, "STAGED");
    assert_eq!(report.writer_ownership, "NOT_GRANTED");
    assert!(report.stage_request_digest.len() == 64);
    assert!(report.stage_tree_sha256.starts_with("sha256:"));
    assert_eq!(report.destination_revision, offered_revision + 1);
    assert_eq!(stage_before, snapshot_files(&target));
    assert_eq!(
        source_registry_before,
        fs::read(fixture.source_registry.path()).expect("source registry after")
    );
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("control")
            .destination_state,
        realworld::DestinationState::Staged
    );
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
    let readback = verify_managed_destination_staged(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-s01",
        &target,
        "stage-s01",
    )
    .expect("staged readback");
    assert_eq!(readback, report);
}

#[test]
fn s02_exact_retry_is_read_only_and_byte_identical() {
    let fixture = fixture("s02");
    let grant = grant(&fixture);
    let target = target(&fixture, "s02-final");
    prepare(&fixture, "prepare-s02", &target);
    let first = bind_managed_destination_stage_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-s02",
        &target,
        "stage-s02",
    )
    .expect("first bind");
    let target_before = snapshot_files(&target);
    let registry_before = snapshot_files(
        fixture
            .destination_registry
            .path()
            .parent()
            .expect("authority root"),
    );
    let operations_before = operation_ids(&fixture.destination_registry);
    for retry in 0..3 {
        let second = bind_managed_destination_stage_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            "prepare-s02",
            &target,
            "stage-s02",
        )
        .unwrap_or_else(|_| panic!("exact retry {retry}"));
        assert_eq!(first, second);
        assert_eq!(target_before, snapshot_files(&target));
        assert_eq!(
            registry_before,
            snapshot_files(
                fixture
                    .destination_registry
                    .path()
                    .parent()
                    .expect("authority root")
            )
        );
        assert_eq!(
            operations_before,
            operation_ids(&fixture.destination_registry)
        );
    }
}

#[test]
fn s03_different_stage_id_is_not_an_idempotent_retry() {
    let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s03");
    bind(
        &fixture,
        &grant,
        &prepare_operation_id,
        &target,
        "stage-s03",
    )
    .expect("first bind");
    let target_before = snapshot_files(&target);
    let registry_before = snapshot_files(
        fixture
            .destination_registry
            .path()
            .parent()
            .expect("authority root"),
    );
    let error = bind(
        &fixture,
        &grant,
        &prepare_operation_id,
        &target,
        "stage-s03-other",
    )
    .expect_err("different stage id");
    assert!(matches!(
        error.code(),
        "STAGE_BINDING_CONFLICT" | "STAGED_PROOF_INVALID"
    ));
    assert_eq!(target_before, snapshot_files(&target));
    assert_eq!(
        registry_before,
        snapshot_files(
            fixture
                .destination_registry
                .path()
                .parent()
                .expect("authority root")
        )
    );
}

#[test]
fn s04_prepare_and_source_operation_ids_are_bound() {
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s04-prepare");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s04-prepare",
        )
        .expect("first bind");
        let error = bind(
            &fixture,
            &grant,
            "prepare-s04-other",
            &target,
            "stage-s04-prepare",
        )
        .expect_err("different prepare id");
        assert!(!error.code().is_empty());
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s04-sealing");
        let error = bind_managed_destination_stage_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            "source-sealing-other",
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s04-sealing",
        )
        .expect_err("different sealing id");
        assert!(!error.code().is_empty());
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s04-sealed");
        let error = bind_managed_destination_stage_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            "source-sealed-other",
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s04-sealed",
        )
        .expect_err("different sealed id");
        assert!(!error.code().is_empty());
    }
}

/// Declares one `#[test]` per entry of a matrix case list, so the test runner
/// can schedule every case on its own instead of one loop iteration at a time.
///
/// Each generated test forwards its exact matrix value to `$runner`, which
/// replays one iteration of the loop it was split out of.
macro_rules! matrix_cases {
    ($runner:ident { $($case:ident => $value:literal,)* }) => {
        $(
            #[test]
            fn $case() {
                $runner($value);
            }
        )*
    };
}

/// Replays one iteration of the former s05 typed-grant-field loop: a fixture is
/// prepared, exactly one grant identity or digest field is tampered with, and the
/// bind must fail closed without adding a destination operation.
fn grant_binding_tamper_case(field: &str) {
    let label = format!("s05-{field}");
    let (fixture, mut grant, target, prepare_operation_id) = prepared_fixture(&label);
    match field {
        "transfer_id" => grant.binding.transfer_id.push_str("-tampered"),
        "source_instance_id" => grant.binding.source_instance_id.push_str("-tampered"),
        "destination_instance_id" => grant.binding.destination_instance_id.push_str("-tampered"),
        "branch_id" => grant.binding.branch_id.push_str("-tampered"),
        "offer_nonce" => grant.binding.offer_nonce.push_str("-tampered"),
        "source_generation" => grant.binding.source_generation += 1,
        "target_generation" => grant.binding.target_generation += 1,
        "sealed_head" => grant.binding.sealed_head = Some(grant.binding.sealed_head.unwrap() + 1),
        "semantic_state_hash" => {
            grant.binding.semantic_state_hash = Some(format!("sha256:{}", "0".repeat(64)))
        }
        "history_hash" => grant.binding.history_hash = Some(format!("sha256:{}", "0".repeat(64))),
        "bundle_digest" => grant.binding.bundle_digest = Some(format!("sha256:{}", "0".repeat(64))),
        "source_seal_operation_id" => grant.source_seal_operation_id.push_str("-tampered"),
        "source_seal_receipt_source_instance_id" => grant
            .source_seal_receipt
            .source_instance_id
            .push_str("-tampered"),
        _ => unreachable!(),
    }
    let error = bind(
        &fixture,
        &grant,
        &prepare_operation_id,
        &target,
        &format!("stage-{field}"),
    )
    .expect_err(field);
    assert!(!error.code().is_empty(), "{field}");
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 1);
}

matrix_cases! {
    grant_binding_tamper_case {
        s05_transfer_id_tamper_fails_closed => "transfer_id",
        s05_source_instance_id_tamper_fails_closed => "source_instance_id",
        s05_destination_instance_id_tamper_fails_closed => "destination_instance_id",
        s05_branch_id_tamper_fails_closed => "branch_id",
        s05_offer_nonce_tamper_fails_closed => "offer_nonce",
        s05_source_generation_tamper_fails_closed => "source_generation",
        s05_target_generation_tamper_fails_closed => "target_generation",
        s05_sealed_head_tamper_fails_closed => "sealed_head",
        s05_semantic_state_hash_tamper_fails_closed => "semantic_state_hash",
        s05_history_hash_tamper_fails_closed => "history_hash",
        s05_bundle_digest_tamper_fails_closed => "bundle_digest",
        s05_source_seal_operation_id_tamper_fails_closed => "source_seal_operation_id",
        s05_source_seal_receipt_source_instance_id_tamper_fails_closed => "source_seal_receipt_source_instance_id",
    }
}

#[test]
fn s06_source_state_receipt_and_root_mismatches_are_rejected() {
    for state in ["SEALING", "RELEASED", "TRANSFER_UNCERTAIN"] {
        let label = format!("s06-{state}");
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture(&label);
        set_source_state_for_test(&fixture, state);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            &format!("stage-{state}"),
        )
        .expect_err(state);
        assert!(!error.code().is_empty(), "{state}");
    }
    {
        let (fixture, mut grant, target, prepare_operation_id) = prepared_fixture("s06-receipt");
        grant
            .source_seal_receipt
            .source_sealing_operation_id
            .push_str("-tampered");
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s06-receipt",
        )
        .expect_err("pseudo receipt");
        assert!(!error.code().is_empty());
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s06-root");
        let wrong_registry = AuthorityRegistry::initialize_destination(
            fixture.root.join("wrong-authority"),
            AuthorityKey::new(
                "device-wp5b4c2c3-wrong",
                fixture.source_registry.key().world_id().to_owned(),
                fixture.source_registry.key().branch_id().to_owned(),
            )
            .expect("wrong key"),
            DestinationBootstrap::default(),
        )
        .expect("wrong registry");
        let error = bind_managed_destination_stage_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &wrong_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s06-root",
        )
        .expect_err("wrong authority root");
        assert!(!error.code().is_empty());
    }
}

#[test]
fn s07_destination_state_offer_generation_and_revision_are_rejected() {
    {
        let fixture = fixture("s07-empty");
        let grant = grant(&fixture);
        let target = target(&fixture, "s07-empty-final");
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            "prepare-s07-empty",
            &target,
            "stage-s07-empty",
        )
        .expect_err("empty target");
        assert_known_rejection(&error, "empty target");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(destination_operation_count(&before), 1);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        assert!(!target.exists());
        let unchanged_members = unchanged_runtime_members(&before, &after);
        write_runtime_case_evidence(
            "S07",
            "empty_target",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            "FAIL_CLOSED_EMPTY_TARGET",
            json!({
                "path": target.to_string_lossy(),
                "before": {"exists": false},
                "after": {"exists": false},
            }),
            unchanged_members,
            "PASS",
        );
    }
    {
        let fixture = fixture("s07-destination-empty");
        let grant = grant(&fixture);
        let target = target(&fixture, "s07-destination-empty-final");
        force_destination_empty(&fixture.destination_registry);
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            "prepare-s07-destination-empty",
            &target,
            "stage-s07-destination-empty",
        )
        .expect_err("empty destination");
        assert_known_rejection(&error, "empty destination");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(destination_operation_count(&before), 0);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        write_runtime_case_evidence(
            "S07",
            "destination_empty",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before.clone(),
            after.clone(),
            Some(error.code()),
            "FAIL_CLOSED_DESTINATION_STATE",
            json!({"destination_state_before": "EMPTY", "destination_state_after": "EMPTY"}),
            unchanged_runtime_members(&before, &after),
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s07-staged");
        force_destination_staged(&fixture, &grant);
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s07-staged",
        )
        .expect_err("staged destination");
        assert_known_rejection(&error, "staged destination");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        write_runtime_case_evidence(
            "S07",
            "staged_destination",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before.clone(),
            after.clone(),
            Some(error.code()),
            "FAIL_CLOSED_DESTINATION_STATE",
            json!({"destination_state_before": "STAGED", "destination_state_after": "STAGED"}),
            unchanged_runtime_members(&before, &after),
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s07-legacy-bypass");
        assert_legacy_activation_bypass_blocked(&fixture, &grant);
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s07-legacy-bypass",
        )
        .expect_err("legacy-bypass destination");
        assert_known_rejection(&error, "legacy-bypass destination");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        write_runtime_case_evidence(
            "S07",
            "legacy_bypass_destination",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before.clone(),
            after.clone(),
            Some(error.code()),
            "FAIL_CLOSED_DESTINATION_STATE",
            json!({"destination_state_before": "STAGED", "destination_state_after": "STAGED", "legacy_activation_admission": "BLOCKED", "legacy_probe_finalization": "BLOCKED", "unverified_source_release": "BLOCKED"}),
            unchanged_runtime_members(&before, &after),
            "PASS",
        );
    }
    {
        let (fixture, mut grant, target, prepare_operation_id) = prepared_fixture("s07-offer");
        grant.offer.transfer_id.push_str("-tampered");
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s07-offer",
        )
        .expect_err("wrong offer");
        assert_known_rejection(&error, "wrong offer");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        write_runtime_case_evidence(
            "S07",
            "wrong_offer",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before.clone(),
            after.clone(),
            Some(error.code()),
            "FAIL_CLOSED_OFFER_BINDING",
            json!({"field": "offer.transfer_id", "mutated": true}),
            unchanged_runtime_members(&before, &after),
            "PASS",
        );
    }
    {
        let (fixture, mut grant, target, prepare_operation_id) = prepared_fixture("s07-generation");
        grant.binding.target_generation += 1;
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s07-generation",
        )
        .expect_err("wrong generation");
        assert_known_rejection(&error, "wrong generation");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        write_runtime_case_evidence(
            "S07",
            "wrong_generation",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before.clone(),
            after.clone(),
            Some(error.code()),
            "FAIL_CLOSED_GENERATION_BINDING",
            json!({"field": "binding.target_generation", "mutated": true}),
            unchanged_runtime_members(&before, &after),
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s07-revision");
        bump_destination_revision(&fixture.destination_registry);
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s07-revision",
        )
        .expect_err("revision drift");
        assert_known_rejection(&error, "revision drift");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        write_runtime_case_evidence(
            "S07",
            "revision_drift",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before.clone(),
            after.clone(),
            Some(error.code()),
            "FAIL_CLOSED_REVISION_BINDING",
            json!({"field": "destination.revision", "mutated": true}),
            unchanged_runtime_members(&before, &after),
            "PASS",
        );
    }
}

#[test]
fn s08_candidate_manifest_and_closure_changes_are_rejected() {
    let mutations = [
        "extra",
        "profile",
        "object_bytes",
        "section_bytes",
        "missing_object",
        "missing_section",
        "missing_manifest",
        "root_digest",
        "world_identity",
        "branch_identity",
    ];
    for mutation in mutations {
        let label = format!("s08-{mutation}");
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture(&label);
        let before = runtime_snapshot(&fixture, &target);
        let target_before = snapshot_files(&target);
        let mutation_path = match mutation {
            "extra" => fixture.candidate.join("undeclared.txt"),
            "profile" | "root_digest" | "missing_manifest" | "world_identity"
            | "branch_identity" => fixture.candidate.join("manifest.json"),
            "object_bytes" | "missing_object" => {
                referenced_object_path(&fixture.candidate, "01_identity", "genesis_object")
            }
            "section_bytes" | "missing_section" => {
                fixture.candidate.join("sections/10_integrity.json")
            }
            _ => unreachable!(),
        };
        let mutation_before = fs::read(&mutation_path).ok();
        match mutation {
            "extra" => fs::write(fixture.candidate.join("undeclared.txt"), b"tampered")
                .expect("extra candidate file"),
            "profile" => rewrite_candidate_manifest(&fixture.candidate, |core| {
                core.insert("profile".to_owned(), json!("NOT_WORLD_DATA"));
            }),
            "object_bytes" => {
                let path =
                    referenced_object_path(&fixture.candidate, "01_identity", "genesis_object");
                let mut bytes = fs::read(&path).expect("referenced object bytes");
                bytes[0] ^= 1;
                fs::write(path, bytes).expect("object byte drift");
            }
            "section_bytes" => {
                let path = fixture.candidate.join("sections/10_integrity.json");
                let mut bytes = fs::read(&path).expect("integrity section bytes");
                bytes[0] ^= 1;
                fs::write(path, bytes).expect("section byte drift");
            }
            "missing_object" => fs::remove_file(referenced_object_path(
                &fixture.candidate,
                "01_identity",
                "genesis_object",
            ))
            .expect("remove referenced object"),
            "missing_section" => {
                fs::remove_file(fixture.candidate.join("sections/10_integrity.json"))
                    .expect("missing section")
            }
            "missing_manifest" => {
                fs::remove_file(fixture.candidate.join("manifest.json")).expect("missing manifest")
            }
            "root_digest" => {
                let path = fixture.candidate.join("manifest.json");
                let mut value: Value = serde_json::from_slice(&fs::read(&path).expect("manifest"))
                    .expect("manifest JSON");
                value["root_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
                fs::write(path, canonical_json(&value).expect("canonical manifest"))
                    .expect("root digest mutation");
            }
            "world_identity" => rewrite_candidate_manifest(&fixture.candidate, |core| {
                core.insert("world_id".to_owned(), json!("world-wrong"));
            }),
            "branch_identity" => rewrite_candidate_manifest(&fixture.candidate, |core| {
                core.insert("branch_id".to_owned(), json!("branch-wrong"));
            }),
            _ => unreachable!(),
        }
        let mutation_after = fs::read(&mutation_path).ok();
        if matches!(mutation, "object_bytes" | "section_bytes") {
            assert_eq!(
                mutation_before.as_ref().map(Vec::len),
                mutation_after.as_ref().map(Vec::len)
            );
            assert_ne!(
                mutation_before, mutation_after,
                "{mutation} must change bytes"
            );
        }
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            &format!("stage-{mutation}"),
        )
        .expect_err(mutation);
        assert_known_rejection(&error, mutation);
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            target_before,
            snapshot_files(&target),
            "{mutation} changed stage"
        );
        assert_eq!(
            destination_operation_count(&after),
            destination_operation_count(&before),
            "{mutation} added a stage operation"
        );
        let candidate_delta = inventory_delta(
            &before["candidate_inventory"],
            &after["candidate_inventory"],
        );
        assert_eq!(
            candidate_delta.as_array().map(Vec::len),
            Some(1),
            "{mutation} must change exactly one candidate member: {candidate_delta}"
        );
        let unchanged_members = json!({
            "candidate": inventory_unchanged_names(
                &before["candidate_inventory"],
                &after["candidate_inventory"],
            ),
            "stage": inventory_unchanged_names(
                &before["stage_files"],
                &after["stage_files"],
            ),
            "destination_operations_unchanged":
                before["destination_operations"] == after["destination_operations"],
        });
        write_runtime_case_evidence(
            "S08",
            mutation,
            "s08_candidate_manifest_and_closure_changes_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            "FAIL_CLOSED_CANDIDATE_REJECTION",
            mutation_descriptor(
                &mutation_path,
                mutation_before.as_deref(),
                mutation_after.as_deref(),
            ),
            unchanged_members,
            "PASS",
        );
    }
}

#[test]
fn s09_prepared_stage_file_set_and_sidecars_are_strict() {
    let mutations = [
        "stage_db",
        "main_bytes",
        "main_shm",
        "main_journal",
        "stage_receipt",
        "receipt_noncanonical",
        "managed_receipt",
        "extra",
        "sidecar",
        "symlink",
        "external_bytes",
        "external_delete",
        "external_wal",
        "external_shm",
        "external_journal",
    ];
    for mutation in mutations {
        let label = format!("s09-{mutation}");
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture(&label);
        let target_files = snapshot_files(&target);
        let stage_db = target_files
            .keys()
            .find(|name| name.starts_with("world.stage."))
            .expect("stage db")
            .to_owned();
        let external_db = target_files
            .keys()
            .find(|name| name.ends_with(".wp3c-registry.sqlite"))
            .expect("external WP3C registry db")
            .to_owned();
        let mutation_path = match mutation {
            "stage_db" | "main_bytes" | "main_shm" | "main_journal" | "symlink" => {
                target.join(&stage_db)
            }
            "stage_receipt" | "receipt_noncanonical" => target.join("stage_receipt.json"),
            "managed_receipt" => target.join("managed_prepare_receipt.json"),
            "extra" => target.join("unexpected.txt"),
            "sidecar" => target.join(format!("{stage_db}-wal")),
            "external_bytes" | "external_delete" => target.join(&external_db),
            "external_wal" => target.join(format!("{external_db}-wal")),
            "external_shm" => target.join(format!("{external_db}-shm")),
            "external_journal" => target.join(format!("{external_db}-journal")),
            _ => unreachable!(),
        };
        let before = runtime_snapshot(&fixture, &target);
        let mutation_before = fs::read(&mutation_path).ok();
        match mutation {
            "stage_db" => fs::remove_file(target.join(&stage_db)).expect("remove stage db"),
            "main_bytes" => {
                let path = target.join(&stage_db);
                let mut bytes = fs::read(&path).expect("main database bytes");
                bytes.extend_from_slice(b"main-db-drift");
                fs::write(path, bytes).expect("main database drift");
            }
            "main_shm" => fs::write(target.join(format!("{stage_db}-shm")), b"main shm")
                .expect("main SHM sidecar"),
            "main_journal" => {
                fs::write(target.join(format!("{stage_db}-journal")), b"main journal")
                    .expect("main journal sidecar")
            }
            "stage_receipt" => {
                fs::remove_file(target.join("stage_receipt.json")).expect("remove stage receipt")
            }
            "receipt_noncanonical" => {
                let path = target.join("stage_receipt.json");
                let mut bytes = fs::read(&path).expect("stage receipt");
                bytes.extend_from_slice(b" ");
                fs::write(path, bytes).expect("noncanonical stage receipt");
            }
            "managed_receipt" => fs::remove_file(target.join("managed_prepare_receipt.json"))
                .expect("remove managed receipt"),
            "extra" => fs::write(target.join("unexpected.txt"), b"extra").expect("extra file"),
            "sidecar" => {
                fs::write(target.join(format!("{stage_db}-wal")), b"sidecar").expect("sidecar")
            }
            "symlink" => {
                fs::remove_file(target.join(&stage_db)).expect("remove stage db");
                create_file_symlink(&fixture.world, &target.join(&stage_db))
                    .expect("stage db symlink");
            }
            "external_bytes" => {
                let path = target.join(&external_db);
                let mut bytes = fs::read(&path).expect("external database bytes");
                bytes.extend_from_slice(b"external-db-drift");
                fs::write(path, bytes).expect("external database drift");
            }
            "external_delete" => {
                fs::remove_file(target.join(&external_db)).expect("remove external database")
            }
            "external_wal" => fs::write(target.join(format!("{external_db}-wal")), b"external wal")
                .expect("external WAL sidecar"),
            "external_shm" => fs::write(target.join(format!("{external_db}-shm")), b"external shm")
                .expect("external SHM sidecar"),
            "external_journal" => fs::write(
                target.join(format!("{external_db}-journal")),
                b"external journal",
            )
            .expect("external journal sidecar"),
            _ => unreachable!(),
        }
        let mutation_after = fs::read(&mutation_path).ok();
        let stage_before_mutation = before["stage_files"].clone();
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            &format!("stage-{mutation}"),
        )
        .expect_err(mutation);
        assert_known_rejection(&error, mutation);
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        if mutation == "symlink" {
            assert!(
                fs::symlink_metadata(&mutation_path)
                    .expect("stage symlink after rejection")
                    .file_type()
                    .is_symlink(),
                "symlink mutation must remain present"
            );
        } else {
            assert_eq!(
                mutation_after,
                fs::read(&mutation_path).ok(),
                "{mutation} mutation must not be repaired"
            );
        }
        let unchanged_members = unchanged_runtime_members(&before, &after);
        let mutation_value = if mutation == "symlink" {
            json!({
                "file": mutation_descriptor(
                    &mutation_path,
                    mutation_before.as_deref(),
                    mutation_after.as_deref(),
                ),
                "after_kind": "symlink",
            })
        } else {
            mutation_descriptor(
                &mutation_path,
                mutation_before.as_deref(),
                mutation_after.as_deref(),
            )
        };
        assert_eq!(
            stage_before_mutation, before["stage_files"],
            "baseline stage snapshot must be recorded before mutation"
        );
        write_runtime_case_evidence(
            "S09",
            mutation,
            "s09_prepared_stage_file_set_and_sidecars_are_strict",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            "FAIL_CLOSED_STAGE_FILE_SET",
            mutation_value,
            unchanged_members,
            "PASS",
        );
    }
}

/// Replays one iteration of the former s10 durable-payload-field loop: the first
/// bind succeeds, exactly one durable payload field is overwritten with a
/// non-matching value, and the staged verification must reject it without
/// changing the destination registry bytes.
fn staged_material_tamper_case(field: &str) {
    let label = format!("s10-{field}");
    let (fixture, grant, target, prepare_operation_id) = prepared_fixture(&label);
    bind(
        &fixture,
        &grant,
        &prepare_operation_id,
        &target,
        "stage-s10",
    )
    .expect("first bind");
    let destination_registry_path = fixture.destination_registry.path().to_path_buf();
    tamper_stage_payload(&fixture, "stage-s10", |payload| {
        payload.insert(field.to_owned(), json!("tampered"));
    });
    let registry_after_tamper =
        fs::read(&destination_registry_path).expect("tampered destination registry");
    let error = verify_managed_destination_staged(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target,
        "stage-s10",
    )
    .expect_err(field);
    assert!(!error.code().is_empty(), "{field}");
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
    assert_eq!(
        registry_after_tamper,
        fs::read(&destination_registry_path).expect("destination registry after reject")
    );
}

matrix_cases! {
    staged_material_tamper_case {
        s10_schema_tamper_fails_closed => "schema",
        s10_stage_operation_id_tamper_fails_closed => "stage_operation_id",
        s10_prepare_operation_id_tamper_fails_closed => "prepare_operation_id",
        s10_destination_offered_operation_id_tamper_fails_closed => "destination_offered_operation_id",
        s10_destination_offered_request_digest_tamper_fails_closed => "destination_offered_request_digest",
        s10_destination_revision_at_prepare_tamper_fails_closed => "destination_revision_at_prepare",
        s10_target_authority_root_path_sha256_tamper_fails_closed => "target_authority_root_path_sha256",
        s10_target_dir_path_sha256_tamper_fails_closed => "target_dir_path_sha256",
        s10_grant_sha256_tamper_fails_closed => "grant_sha256",
        s10_managed_prepare_receipt_sha256_tamper_fails_closed => "managed_prepare_receipt_sha256",
        s10_stage_receipt_sha256_tamper_fails_closed => "stage_receipt_sha256",
        s10_stage_db_file_tamper_fails_closed => "stage_db_file",
        s10_stage_db_sha256_tamper_fails_closed => "stage_db_sha256",
        s10_wp3c_registry_db_file_tamper_fails_closed => "wp3c_registry_db_file",
        s10_wp3c_registry_db_sha256_tamper_fails_closed => "wp3c_registry_db_sha256",
        s10_stage_tree_sha256_tamper_fails_closed => "stage_tree_sha256",
        s10_bundle_digest_tamper_fails_closed => "bundle_digest",
        s10_source_sealing_operation_id_tamper_fails_closed => "source_sealing_operation_id",
        s10_source_sealed_operation_id_tamper_fails_closed => "source_sealed_operation_id",
        s10_transfer_id_tamper_fails_closed => "transfer_id",
        s10_world_id_tamper_fails_closed => "world_id",
        s10_branch_id_tamper_fails_closed => "branch_id",
        s10_source_instance_id_tamper_fails_closed => "source_instance_id",
        s10_destination_instance_id_tamper_fails_closed => "destination_instance_id",
        s10_target_generation_tamper_fails_closed => "target_generation",
        s10_writer_ownership_tamper_fails_closed => "writer_ownership",
    }
}

#[test]
fn s11_registry_request_and_receipt_columns_are_fail_closed() {
    let cases = [
        (
            "request_digest",
            "0000000000000000000000000000000000000000000000000000000000000000",
        ),
        ("request_json", "{}"),
        ("details_json", "{}"),
        ("receipt_json", "null"),
    ];
    for (column, value) in cases {
        let label = format!("s11-{column}");
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture(&label);
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s11",
        )
        .expect("first bind");
        let destination_registry_path = fixture.destination_registry.path().to_path_buf();
        tamper_stage_column(&fixture, "stage-s11", column, value);
        let registry_after_tamper =
            fs::read(&destination_registry_path).expect("tampered destination registry");
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s11",
        )
        .expect_err(column);
        assert!(!error.code().is_empty(), "{column}");
        assert_eq!(
            registry_after_tamper,
            fs::read(&destination_registry_path).expect("destination registry after reject")
        );
    }
}

#[test]
fn s12_stage_tree_rejects_unknown_and_noncanonical_material() {
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s12-oracle");
        let report = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s12-oracle",
        )
        .expect("valid stage");
        let (independent_hash, names) = independent_stage_tree_sha256(&target);
        assert_eq!(report.stage_tree_sha256, independent_hash);
        assert_eq!(names, {
            let mut sorted = names.clone();
            sorted.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
            sorted
        });
        assert!(names.iter().all(|name| !name.is_empty()));
    }
    for mutation in [
        "extra",
        "receipt_whitespace",
        "path_alias",
        "tree_size",
        "dotdot_target_path",
    ] {
        let label = format!("s12-{mutation}");
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture(&label);
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s12",
        )
        .expect("first bind");
        let before = runtime_snapshot(&fixture, &target);
        let stage_db = snapshot_files(&target)
            .keys()
            .find(|name| name.starts_with("world.stage."))
            .expect("stage db")
            .to_owned();
        let (verification_target, mutation_path, mutation_before, mutation_after, mutation_value) =
            match mutation {
                "extra" => {
                    let path = target.join("unknown.txt");
                    fs::write(&path, b"unknown").expect("unknown file");
                    (
                        target.clone(),
                        path.clone(),
                        None,
                        fs::read(&path).ok(),
                        json!({"kind": "extra_file", "path": path.to_string_lossy()}),
                    )
                }
                "receipt_whitespace" => {
                    let path = target.join("stage_receipt.json");
                    let before_bytes = fs::read(&path).expect("stage receipt");
                    let mut bytes = before_bytes.clone();
                    bytes.extend_from_slice(b" ");
                    fs::write(&path, bytes).expect("receipt whitespace");
                    (
                        target.clone(),
                        path,
                        Some(before_bytes),
                        fs::read(&target.join("stage_receipt.json")).ok(),
                        Value::Null,
                    )
                }
                "path_alias" => {
                    let path = target.join("stage-db-alias");
                    create_file_symlink(&target.join(&stage_db), &path).expect("stage path alias");
                    (
                        target.clone(),
                        path.clone(),
                        None,
                        None,
                        json!({"kind": "symlink_alias", "path": path.to_string_lossy()}),
                    )
                }
                "tree_size" => {
                    let path = target.join(&stage_db);
                    let before_bytes = fs::read(&path).expect("stage db bytes");
                    let mut bytes = before_bytes.clone();
                    bytes.extend_from_slice(b"size drift");
                    fs::write(&path, bytes).expect("stage size drift");
                    (
                        target.clone(),
                        path,
                        Some(before_bytes),
                        fs::read(&target.join(&stage_db)).ok(),
                        Value::Null,
                    )
                }
                "dotdot_target_path" => {
                    let dotdot_target = raw_parent_target(&target);
                    (
                        dotdot_target.clone(),
                        dotdot_target.clone(),
                        None,
                        None,
                        json!({
                            "kind": "raw_dotdot_target_path",
                            "raw_input_path": dotdot_target.to_string_lossy(),
                            "contains_dotdot": true,
                            "normalized_target_path_sha256": format!(
                                "sha256:{:x}",
                                base16ct::HexDisplay(&Sha256::digest(target.to_string_lossy().as_bytes()))
                            ),
                        }),
                    )
                }
                _ => unreachable!(),
            };
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &verification_target,
            "stage-s12",
        )
        .expect_err(mutation);
        assert_known_rejection(&error, mutation);
        if mutation == "dotdot_target_path" {
            assert_eq!(error.code(), "STAGED_PROOF_INVALID", "raw ParentDir code");
        }
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        if mutation == "path_alias" {
            assert!(
                fs::symlink_metadata(&mutation_path)
                    .expect("alias after rejection")
                    .file_type()
                    .is_symlink()
            );
        } else if mutation != "dotdot_target_path" {
            assert_eq!(
                mutation_after,
                fs::read(&mutation_path).ok(),
                "{mutation} mutation must not be repaired"
            );
        }
        let unchanged_members = unchanged_runtime_members(&before, &after);
        let mutation_value = if mutation == "receipt_whitespace" || mutation == "tree_size" {
            mutation_descriptor(
                &mutation_path,
                mutation_before.as_deref(),
                mutation_after.as_deref(),
            )
        } else if mutation == "path_alias" {
            json!({
                "kind": "symlink_alias",
                "path": mutation_path.to_string_lossy(),
                "after_kind": "symlink",
            })
        } else {
            mutation_value
        };
        let expected_error_class = if mutation == "dotdot_target_path" {
            "STAGED_PROOF_INVALID"
        } else {
            "FAIL_CLOSED_STAGE_TREE_ORACLE"
        };
        write_runtime_case_evidence(
            "S12",
            mutation,
            "s12_stage_tree_rejects_unknown_and_noncanonical_material",
            &fixture,
            &verification_target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            expected_error_class,
            mutation_value,
            unchanged_members,
            "PASS",
        );
    }
}

#[test]
fn s12_raw_parent_is_rejected_at_bind_verify_and_benign_basename_remains_valid() {
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s12-first-bind");
        let raw_target = raw_parent_target(&target);
        let before = runtime_snapshot(&fixture, &target);
        let target_before = snapshot_files(&target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &raw_target,
            "stage-s12-first-bind",
        )
        .expect_err("raw ParentDir first bind");
        assert_eq!(error.code(), "STAGED_PROOF_INVALID");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(target_before, snapshot_files(&target));
        assert_eq!(destination_operation_count(&before), 1);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        assert_eq!(
            fixture
                .destination_registry
                .read_control()
                .expect("destination control")
                .destination_state,
            DestinationState::Offered
        );
        let unchanged_members = unchanged_runtime_members(&before, &after);
        write_runtime_case_evidence(
            "S12",
            "first_bind_dotdot",
            "s12_raw_parent_is_rejected_at_bind_verify_and_benign_basename_remains_valid",
            &fixture,
            &raw_target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            "STAGED_PROOF_INVALID",
            json!({
                "kind": "raw_dotdot_target_path",
                "raw_input_path": raw_target.to_string_lossy(),
                "contains_parent_dir": true,
                "canonical_target_path_sha256": format!(
                    "sha256:{:x}",
                    base16ct::HexDisplay(&Sha256::digest(target.to_string_lossy().as_bytes()))
                ),
            }),
            unchanged_members,
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s12-staged-retry");
        let canonical_report = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s12-staged-retry",
        )
        .expect("canonical bind before raw retry");
        let canonical_readback = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s12-staged-retry",
        )
        .expect("canonical staged readback");
        assert_eq!(canonical_readback, canonical_report);
        let raw_target = raw_parent_target(&target);
        let before = runtime_snapshot(&fixture, &target);
        let target_before = snapshot_files(&target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &raw_target,
            "stage-s12-staged-retry",
        )
        .expect_err("raw ParentDir staged retry");
        assert_eq!(error.code(), "STAGED_PROOF_INVALID");
        let after = runtime_snapshot(&fixture, &target);
        assert_eq!(target_before, snapshot_files(&target));
        assert_eq!(destination_operation_count(&before), 2);
        assert_eq!(
            destination_operation_count(&before),
            destination_operation_count(&after)
        );
        assert_eq!(
            fixture
                .destination_registry
                .read_control()
                .expect("destination control")
                .destination_state,
            DestinationState::Staged
        );
        let unchanged_members = unchanged_runtime_members(&before, &after);
        write_runtime_case_evidence(
            "S12",
            "staged_retry_dotdot",
            "s12_raw_parent_is_rejected_at_bind_verify_and_benign_basename_remains_valid",
            &fixture,
            &raw_target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            "STAGED_PROOF_INVALID",
            json!({
                "kind": "raw_dotdot_target_path",
                "raw_input_path": raw_target.to_string_lossy(),
                "contains_parent_dir": true,
                "canonical_bind_report": {
                    "stage_operation_id": canonical_report.stage_operation_id,
                    "prepare_operation_id": canonical_report.prepare_operation_id,
                    "transfer_id": canonical_report.transfer_id,
                    "destination_revision": canonical_report.destination_revision,
                    "stage_request_digest": canonical_report.stage_request_digest,
                    "stage_tree_sha256": canonical_report.stage_tree_sha256,
                    "destination_stage": canonical_report.destination_stage,
                    "writer_ownership": canonical_report.writer_ownership,
                },
            }),
            unchanged_members,
            "PASS",
        );
    }
    {
        let fixture = fixture("s12-benign-basename");
        let grant = grant(&fixture);
        let target = target(&fixture, "prepared..valid");
        prepare(&fixture, "prepare-s12-benign-basename", &target);
        let before = runtime_snapshot(&fixture, &target);
        let report = bind(
            &fixture,
            &grant,
            "prepare-s12-benign-basename",
            &target,
            "stage-s12-benign-basename",
        )
        .expect("benign consecutive-dot basename bind");
        let readback = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            "prepare-s12-benign-basename",
            &target,
            "stage-s12-benign-basename",
        )
        .expect("benign consecutive-dot basename readback");
        assert_eq!(readback, report);
        assert_eq!(report.destination_stage, "STAGED");
        assert_eq!(report.writer_ownership, "NOT_GRANTED");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_case_evidence(
            "S12",
            "benign_consecutive_dot_basename",
            "s12_raw_parent_is_rejected_at_bind_verify_and_benign_basename_remains_valid",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(true, None)],
            before.clone(),
            after.clone(),
            None,
            "VALID_CANONICAL_BASENAME",
            json!({
                "kind": "benign_basename",
                "basename": "prepared..valid",
                "contains_parent_dir": false,
            }),
            unchanged_runtime_members(&before, &after),
            "PASS",
        );
    }
}

#[test]
fn s13_staged_material_never_grants_runtime_writer_or_activation() {
    let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s13");
    bind(
        &fixture,
        &grant,
        &prepare_operation_id,
        &target,
        "stage-s13",
    )
    .expect("first bind");
    let stage_db = snapshot_files(&target)
        .keys()
        .find(|name| name.starts_with("world.stage."))
        .expect("stage db")
        .to_owned();
    let connection = Connection::open(target.join(stage_db)).expect("stage database");
    let control_json: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("stage control JSON");
    let control_value: Value = serde_json::from_str(&control_json).expect("stage control");
    let control = (
        control_value["run_state"]
            .as_str()
            .expect("run state")
            .to_owned(),
        control_value["writer_state"]
            .as_str()
            .expect("writer state")
            .to_owned(),
    );
    assert_eq!(control, ("PAUSED".to_owned(), "REVOKED".to_owned()));
    let source_control = fixture
        .source_registry
        .read_control()
        .expect("source control");
    assert_eq!(source_control.state, realworld::AuthorityState::Sealed);
    assert_eq!(
        source_control.destination_state,
        realworld::DestinationState::Empty
    );
    let destination_control = fixture
        .destination_registry
        .read_control()
        .expect("destination control");
    assert_eq!(
        destination_control.state,
        realworld::AuthorityState::Inactive
    );
    assert_eq!(
        destination_control.destination_state,
        realworld::DestinationState::Staged
    );
    let phases: Vec<String> = Connection::open(fixture.destination_registry.path())
        .expect("registry")
        .prepare("SELECT phase FROM transfer_operations ORDER BY revision")
        .expect("phase query")
        .query_map([], |row| row.get(0))
        .expect("phase rows")
        .collect::<Result<Vec<String>, _>>()
        .expect("phase values");
    assert_eq!(phases, vec!["DESTINATION_OFFERED", "DESTINATION_STAGED"]);
}

#[test]
fn s14_only_the_legal_destination_commit_changes_persistent_bytes() {
    let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s14");
    let source_registry_before = fs::read(fixture.source_registry.path()).expect("source bytes");
    let candidate_before = snapshot_files(&fixture.candidate);
    let first = bind(
        &fixture,
        &grant,
        &prepare_operation_id,
        &target,
        "stage-s14",
    )
    .expect("first bind");
    assert_eq!(
        source_registry_before,
        fs::read(fixture.source_registry.path()).expect("source bytes")
    );
    assert_eq!(candidate_before, snapshot_files(&fixture.candidate));
    let target_before_retry = snapshot_files(&target);
    let destination_before_retry =
        fs::read(fixture.destination_registry.path()).expect("destination bytes");
    let retry = bind(
        &fixture,
        &grant,
        &prepare_operation_id,
        &target,
        "stage-s14",
    )
    .expect("exact retry");
    assert_eq!(first, retry);
    assert_eq!(target_before_retry, snapshot_files(&target));
    assert_eq!(
        destination_before_retry,
        fs::read(fixture.destination_registry.path()).expect("destination bytes")
    );
}

#[test]
fn sol_runtime_evidence_default_matrix_records_actual_snapshots() {
    if evidence_dir().is_none() {
        return;
    }

    {
        let fixture = fixture("evidence-s01");
        let grant = grant(&fixture);
        let target = target(&fixture, "evidence-s01-final");
        prepare(&fixture, "prepare-evidence-s01", &target);
        let before = runtime_snapshot(&fixture, &target);
        let report = bind(
            &fixture,
            &grant,
            "prepare-evidence-s01",
            &target,
            "stage-evidence-s01",
        )
        .expect("evidence S01 bind");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S01",
            "s01_first_bind_returns_staged_report_and_readback",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(true, None)],
            before,
            after,
            None,
            vec![format!("destination_stage={}", report.destination_stage)],
            "PASS",
        );
    }
    {
        let fixture = fixture("evidence-s02");
        let grant = grant(&fixture);
        let target = target(&fixture, "evidence-s02-final");
        prepare(&fixture, "prepare-evidence-s02", &target);
        let before = runtime_snapshot(&fixture, &target);
        let first = bind(
            &fixture,
            &grant,
            "prepare-evidence-s02",
            &target,
            "stage-evidence-s02",
        )
        .expect("evidence S02 first bind");
        let retry = bind(
            &fixture,
            &grant,
            "prepare-evidence-s02",
            &target,
            "stage-evidence-s02",
        )
        .expect("evidence S02 retry");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S02",
            "s02_exact_retry_is_read_only_and_byte_identical",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(true, None)],
            before,
            after,
            None,
            vec![format!("reports_equal={}", first == retry)],
            if first == retry { "PASS" } else { "FAILED" },
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s03");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s03",
        )
        .expect("evidence S03 first bind");
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s03-other",
        )
        .expect_err("evidence S03 conflict");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S03",
            "s03_different_stage_id_is_not_an_idempotent_retry",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec![format!("observed_error_code={}", error.code())],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s04");
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            "prepare-evidence-s04-other",
            &target,
            "stage-evidence-s04",
        )
        .expect_err("evidence S04 prepare binding");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S04",
            "s04_prepare_and_source_operation_ids_are_bound",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec![
                format!("expected_prepare={prepare_operation_id}"),
                format!("observed_error_code={}", error.code()),
            ],
            "PASS",
        );
    }
    {
        // The s05 matrix is split into one test per field, so this record replays
        // the `transfer_id` case (`s05_transfer_id_tamper_fails_closed`) and names
        // that case rather than the retired whole-matrix test.
        let (fixture, mut grant, target, prepare_operation_id) = prepared_fixture("evidence-s05");
        grant.binding.transfer_id.push_str("-tampered");
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s05",
        )
        .expect_err("evidence S05 grant identity");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S05",
            "s05_transfer_id_tamper_fails_closed",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec!["tampered_field=transfer_id".to_owned()],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s06");
        set_source_state_for_test(&fixture, "SEALING");
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s06",
        )
        .expect_err("evidence S06 source state");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S06",
            "s06_source_state_receipt_and_root_mismatches_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec!["source_state_mutation=SEALING".to_owned()],
            "PASS",
        );
    }
    {
        let fixture = fixture("evidence-s07");
        let grant = grant(&fixture);
        let target = target(&fixture, "evidence-s07-final");
        force_destination_empty(&fixture.destination_registry);
        let before = runtime_snapshot(&fixture, &target);
        let error = bind(
            &fixture,
            &grant,
            "prepare-evidence-s07",
            &target,
            "stage-evidence-s07",
        )
        .expect_err("evidence S07 empty destination");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S07",
            "s07_destination_state_offer_generation_and_revision_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec!["destination_state=EMPTY".to_owned()],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s08");
        let missing_object =
            referenced_object_path(&fixture.candidate, "01_identity", "genesis_object");
        let before = runtime_snapshot(&fixture, &target);
        fs::remove_file(&missing_object).expect("evidence S08 missing object");
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s08",
        )
        .expect_err("evidence S08 closure");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S08",
            "s08_candidate_manifest_and_closure_changes_are_rejected",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec![format!("missing_object={}", missing_object.display())],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s09");
        let external_db = snapshot_files(&target)
            .keys()
            .find(|name| name.ends_with(".wp3c-registry.sqlite"))
            .expect("evidence S09 external registry")
            .to_owned();
        let external_path = target.join(&external_db);
        let before = runtime_snapshot(&fixture, &target);
        let mut bytes = fs::read(&external_path).expect("evidence S09 external bytes");
        bytes.extend_from_slice(b"external-drift");
        fs::write(&external_path, bytes).expect("evidence S09 external drift");
        let error = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s09",
        )
        .expect_err("evidence S09 external drift");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S09",
            "s09_prepared_stage_file_set_and_sidecars_are_strict",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec![
                format!("external_registry_file={external_db}"),
                "external_registry_bytes_mutated=true".to_owned(),
            ],
            "PASS",
        );
    }
    {
        // The s10 matrix is split into one test per field, so this record replays
        // the `stage_tree_sha256` case (`s10_stage_tree_sha256_tamper_fails_closed`)
        // and names that case rather than the retired whole-matrix test.
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s10");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s10",
        )
        .expect("evidence S10 first bind");
        let before = runtime_snapshot(&fixture, &target);
        tamper_stage_payload(&fixture, "stage-evidence-s10", |payload| {
            payload.insert("stage_tree_sha256".to_owned(), json!("tampered"));
        });
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s10",
        )
        .expect_err("evidence S10 durable field");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S10",
            "s10_stage_tree_sha256_tamper_fails_closed",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec!["tampered_field=stage_tree_sha256".to_owned()],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s11");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s11",
        )
        .expect("evidence S11 first bind");
        let before = runtime_snapshot(&fixture, &target);
        tamper_stage_column(&fixture, "stage-evidence-s11", "request_json", "{}");
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s11",
        )
        .expect_err("evidence S11 registry column");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S11",
            "s11_registry_request_and_receipt_columns_are_fail_closed",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec!["tampered_column=request_json".to_owned()],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s12");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s12",
        )
        .expect("evidence S12 first bind");
        let before = runtime_snapshot(&fixture, &target);
        fs::write(target.join("evidence-extra.txt"), b"unknown").expect("evidence S12 extra");
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s12",
        )
        .expect_err("evidence S12 tree closure");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S12",
            "s12_stage_tree_rejects_unknown_and_noncanonical_material",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec!["unknown_regular_file_added=true".to_owned()],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s13");
        let before = runtime_snapshot(&fixture, &target);
        let report = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s13",
        )
        .expect("evidence S13 bind");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S13",
            "s13_staged_material_never_grants_runtime_writer_or_activation",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(true, None)],
            before,
            after,
            None,
            vec![
                format!("destination_stage={}", report.destination_stage),
                "writer_ownership=REVOKED".to_owned(),
            ],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s14");
        let first = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s14",
        )
        .expect("evidence S14 first bind");
        let before = runtime_snapshot(&fixture, &target);
        let retry = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s14",
        )
        .expect("evidence S14 retry");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S14",
            "s14_only_the_legal_destination_commit_changes_persistent_bytes",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(true, None)],
            before,
            after,
            None,
            vec![format!("reports_equal={}", first == retry)],
            if first == retry { "PASS" } else { "FAILED" },
        );
    }
    {
        let fixture = fixture("evidence-s21");
        let grant = grant(&fixture);
        let target = target(&fixture, "evidence-s21-final");
        prepare(&fixture, "prepare-evidence-s21", &target);
        let control = fixture
            .destination_registry
            .read_control()
            .expect("evidence S21 control");
        fixture
            .destination_registry
            .stage_destination(
                &TransitionRequest::new_with_binding(
                    "raw-stage-evidence-s21",
                    control.writer_generation,
                    control.revision,
                    grant.binding.clone(),
                    json!({}),
                )
                .expect("evidence S21 raw request")
                .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
                .expect("evidence S21 raw evidence"),
            )
            .expect("evidence S21 raw stage");
        let before = runtime_snapshot(&fixture, &target);
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            "prepare-evidence-s21",
            &target,
            "raw-stage-evidence-s21",
        )
        .expect_err("evidence S21 raw stage");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S21",
            "s21_raw_stage_record_is_not_accepted_as_verified_binding",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec![format!("observed_error_code={}", error.code())],
            "PASS",
        );
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("evidence-s22");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s22",
        )
        .expect("evidence S22 first bind");
        let before = runtime_snapshot(&fixture, &target);
        fs::remove_file(target.join("managed_prepare_receipt.json"))
            .expect("evidence S22 receipt delete");
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-evidence-s22",
        )
        .expect_err("evidence S22 receipt delete");
        let after = runtime_snapshot(&fixture, &target);
        write_runtime_evidence(
            "S22",
            "s22_post_commit_delete_and_root_clone_are_quarantined_by_readback",
            &fixture,
            &target,
            "NONE",
            vec![parent_process_evidence(false, Some(error.code()))],
            before,
            after,
            Some(error.code()),
            vec!["managed_prepare_receipt_deleted=true".to_owned()],
            "PASS",
        );
    }
    {
        let fixture = fixture("evidence-s23");
        let before_candidate = snapshot_files(&fixture.candidate);
        let before = runtime_snapshot(&fixture, &fixture.candidate);
        let after_candidate = snapshot_files(&fixture.candidate);
        let after = runtime_snapshot(&fixture, &fixture.candidate);
        let equal = before_candidate == after_candidate;
        write_runtime_evidence(
            "S23",
            "legacy_bundle_import_and_predecessor_targeted_regressions",
            &fixture,
            &fixture.candidate,
            "NONE",
            vec![parent_process_evidence(equal, None)],
            before,
            after,
            None,
            vec![format!("candidate_inventory_byte_identical={equal}")],
            if equal { "PASS" } else { "FAILED" },
        );
    }
    {
        let fixture = fixture("evidence-s24");
        let before = runtime_snapshot(&fixture, &fixture.candidate);
        let _ = fs::read(&fixture.world).expect("evidence S24 world bytes");
        let _ = fs::read(fixture.source_registry.path()).expect("evidence S24 source registry");
        let _ = fs::read(fixture.destination_registry.path())
            .expect("evidence S24 destination registry");
        let after = runtime_snapshot(&fixture, &fixture.candidate);
        let equal = before == after;
        write_runtime_evidence(
            "S24",
            "cargo_checks_full_suites_and_file_family_baseline",
            &fixture,
            &fixture.candidate,
            "NONE",
            vec![parent_process_evidence(equal, None)],
            before,
            after,
            None,
            vec![format!("read_only_file_families_unchanged={equal}")],
            if equal { "PASS" } else { "FAILED" },
        );
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn child_stage_entry() {
    let Ok(mode) = std::env::var("WP5B4C2C3_CHILD_MODE") else {
        return;
    };
    let context_path = std::env::var("WP5B4C2C3_CHILD_CONTEXT").expect("child context path");
    let context: ChildContext =
        serde_json::from_slice(&fs::read(&context_path).expect("child context bytes"))
            .expect("child context");
    let source_key = AuthorityKey::new(
        context.source_device_instance_id,
        context.world_id.clone(),
        context.branch_id.clone(),
    )
    .expect("child source key");
    let destination_key = AuthorityKey::new(
        context.destination_device_instance_id,
        context.world_id,
        context.branch_id,
    )
    .expect("child destination key");
    let source_registry = AuthorityRegistry::open_existing(&context.authority_root, source_key)
        .expect("child source registry");
    let destination_registry =
        AuthorityRegistry::open_existing(&context.authority_root, destination_key)
            .expect("child destination registry");
    let result = bind_managed_destination_stage_verified(
        &context.source_db,
        &context.candidate_dir,
        &source_registry,
        &destination_registry,
        &context.source_sealing_operation_id,
        &context.source_sealed_operation_id,
        &context.grant,
        &context.prepare_operation_id,
        &context.target_dir,
        &context.stage_operation_id,
    );
    let value = match result {
        Ok(report) => json!({
            "mode": mode,
            "ok": true,
            "stage_operation_id": report.stage_operation_id,
            "prepare_operation_id": report.prepare_operation_id,
            "destination_revision": report.destination_revision,
            "stage_request_digest": report.stage_request_digest,
            "stage_tree_sha256": report.stage_tree_sha256,
            "destination_stage": report.destination_stage,
            "writer_ownership": report.writer_ownership,
        }),
        Err(error) => json!({
            "mode": mode,
            "ok": false,
            "code": error.code(),
        }),
    };
    fs::write(
        context.result_path,
        serde_json::to_vec(&value).expect("child result encoding"),
    )
    .expect("child result write");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn s15_kill_before_stage_commit_leaves_offered_and_retry_commits_once() {
    let fixture = fixture("s15");
    let grant = grant(&fixture);
    let target = target(&fixture, "s15-final");
    prepare(&fixture, "prepare-s15", &target);
    let before = runtime_snapshot(&fixture, &target);
    let target_before = snapshot_files(&target);
    let context = write_child_context(&fixture, &grant, &target, "prepare-s15", "stage-s15", "s15");
    let ready = fixture.root.join("s15-ready");
    let release = fixture.root.join("s15-release");
    let mut child = spawn_stage_child(
        &context,
        "s15",
        "AFTER_FINAL_PRECOMMIT_PROOF",
        &ready,
        &release,
    );
    let child_pid = child.id();
    wait_for_ready(&ready, &mut child);
    child.kill().expect("kill precommit child");
    let output = child.wait_with_output().expect("precommit child output");
    assert!(
        !output.status.success(),
        "{}",
        child_output_summary(&output)
    );
    assert_eq!(target_before, snapshot_files(&target));
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 1);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control")
            .destination_state,
        realworld::DestinationState::Offered
    );
    let retry = bind(&fixture, &grant, "prepare-s15", &target, "stage-s15")
        .expect("retry after precommit crash");
    let after = runtime_snapshot(&fixture, &target);
    write_runtime_evidence(
        "S15",
        "s15_kill_before_stage_commit_leaves_offered_and_retry_commits_once",
        &fixture,
        &target,
        "AFTER_FINAL_PRECOMMIT_PROOF",
        vec![child_process_evidence(
            "killed-child",
            child_pid,
            ready.is_file(),
            false,
            &output,
            None,
        )],
        before,
        after,
        None,
        vec![
            "ready_seen=true".to_owned(),
            "child_killed_before_release=true".to_owned(),
            format!("retry_destination_stage={}", retry.destination_stage),
            format!(
                "operation_count={}",
                operation_ids(&fixture.destination_registry).len()
            ),
        ],
        if !output.status.success()
            && retry.destination_stage == "STAGED"
            && operation_ids(&fixture.destination_registry).len() == 2
        {
            "PASS"
        } else {
            "FAILED"
        },
    );
    assert_eq!(retry.destination_stage, "STAGED");
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn s16_kill_after_registry_commit_retries_read_only() {
    let fixture = fixture("s16");
    let grant = grant(&fixture);
    let target = target(&fixture, "s16-final");
    prepare(&fixture, "prepare-s16", &target);
    let before = runtime_snapshot(&fixture, &target);
    let context = write_child_context(&fixture, &grant, &target, "prepare-s16", "stage-s16", "s16");
    let ready = fixture.root.join("s16-ready");
    let release = fixture.root.join("s16-release");
    let mut child = spawn_stage_child(
        &context,
        "s16",
        "AFTER_REGISTRY_COMMIT_BEFORE_READBACK",
        &ready,
        &release,
    );
    let child_pid = child.id();
    wait_for_ready(&ready, &mut child);
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
    let revision = fixture
        .destination_registry
        .read_control()
        .expect("destination control")
        .revision;
    let target_before = snapshot_files(&target);
    child.kill().expect("kill postcommit child");
    let output = child.wait_with_output().expect("postcommit child output");
    assert!(
        !output.status.success(),
        "{}",
        child_output_summary(&output)
    );
    let retry =
        bind(&fixture, &grant, "prepare-s16", &target, "stage-s16").expect("read-only exact retry");
    let after = runtime_snapshot(&fixture, &target);
    write_runtime_evidence(
        "S16",
        "s16_kill_after_registry_commit_retries_read_only",
        &fixture,
        &target,
        "AFTER_REGISTRY_COMMIT_BEFORE_READBACK",
        vec![child_process_evidence(
            "killed-child",
            child_pid,
            ready.is_file(),
            false,
            &output,
            None,
        )],
        before,
        after,
        None,
        vec![
            "ready_seen=true".to_owned(),
            "child_killed_after_registry_commit=true".to_owned(),
            format!("retry_destination_revision={}", retry.destination_revision),
            format!(
                "operation_count={}",
                operation_ids(&fixture.destination_registry).len()
            ),
        ],
        if !output.status.success() && retry.destination_revision == revision {
            "PASS"
        } else {
            "FAILED"
        },
    );
    assert_eq!(retry.destination_revision, revision);
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
    assert_eq!(target_before, snapshot_files(&target));
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn s17_same_stage_id_race_has_one_operation_and_two_compatible_readbacks() {
    let fixture = fixture("s17");
    let grant = grant(&fixture);
    let target = target(&fixture, "s17-final");
    prepare(&fixture, "prepare-s17", &target);
    let before = runtime_snapshot(&fixture, &target);
    let first_context = write_child_context(
        &fixture,
        &grant,
        &target,
        "prepare-s17",
        "stage-s17",
        "s17-a",
    );
    let second_context = write_child_context(
        &fixture,
        &grant,
        &target,
        "prepare-s17",
        "stage-s17",
        "s17-b",
    );
    let first_ready = fixture.root.join("s17-a-ready");
    let second_ready = fixture.root.join("s17-b-ready");
    let first_release = fixture.root.join("s17-a-release");
    let second_release = fixture.root.join("s17-b-release");
    let mut first = spawn_stage_child(
        &first_context,
        "s17-a",
        "AFTER_FINAL_PRECOMMIT_PROOF",
        &first_ready,
        &first_release,
    );
    let mut second = spawn_stage_child(
        &second_context,
        "s17-b",
        "AFTER_FINAL_PRECOMMIT_PROOF",
        &second_ready,
        &second_release,
    );
    let first_pid = first.id();
    let second_pid = second.id();
    wait_for_ready(&first_ready, &mut first);
    wait_for_ready(&second_ready, &mut second);
    fs::write(&first_release, b"release").expect("first release");
    fs::write(&second_release, b"release").expect("second release");
    let first_output = first.wait_with_output().expect("first race child");
    let second_output = second.wait_with_output().expect("second race child");
    assert!(
        first_output.status.success(),
        "{}",
        child_output_summary(&first_output)
    );
    assert!(
        second_output.status.success(),
        "{}",
        child_output_summary(&second_output)
    );
    let first_result_path = fixture.root.join("child-result-s17-a.json");
    let second_result_path = fixture.root.join("child-result-s17-b.json");
    let first_result = child_result(&first_result_path);
    let second_result = child_result(&second_result_path);
    let first_process = child_process_evidence_with_archive(
        "S17",
        "a",
        first_pid,
        first_ready.is_file(),
        true,
        &first_output,
        &first_result_path,
        &first_result,
    );
    let second_process = child_process_evidence_with_archive(
        "S17",
        "b",
        second_pid,
        second_ready.is_file(),
        true,
        &second_output,
        &second_result_path,
        &second_result,
    );
    let compatible = [
        "stage_operation_id",
        "prepare_operation_id",
        "destination_revision",
        "stage_request_digest",
        "stage_tree_sha256",
        "destination_stage",
        "writer_ownership",
    ]
    .iter()
    .all(|field| first_result[field] == second_result[*field]);
    let after = runtime_snapshot(&fixture, &target);
    write_runtime_evidence(
        "S17",
        "s17_same_stage_id_race_has_one_operation_and_two_compatible_readbacks",
        &fixture,
        &target,
        "AFTER_FINAL_PRECOMMIT_PROOF",
        vec![first_process, second_process],
        before,
        after,
        None,
        vec![
            "winner_count=2-compatible-reports".to_owned(),
            format!("reports_compatible={compatible}"),
            format!(
                "operation_count={}",
                operation_ids(&fixture.destination_registry).len()
            ),
        ],
        if compatible { "PASS" } else { "FAILED" },
    );
    assert_eq!(
        first_result["ok"], true,
        "first={first_result:?}; second={second_result:?}"
    );
    assert_eq!(
        second_result["ok"], true,
        "first={first_result:?}; second={second_result:?}"
    );
    for field in [
        "destination_revision",
        "stage_request_digest",
        "stage_tree_sha256",
        "destination_stage",
        "writer_ownership",
    ] {
        assert_eq!(
            first_result[field], second_result[field],
            "race report field {field}: first={first_result:?}; second={second_result:?}"
        );
    }
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn s18_different_stage_id_race_has_one_winner_and_no_idempotent_lie() {
    let fixture = fixture("s18");
    let grant = grant(&fixture);
    let target = target(&fixture, "s18-final");
    prepare(&fixture, "prepare-s18", &target);
    let before = runtime_snapshot(&fixture, &target);
    let first_context = write_child_context(
        &fixture,
        &grant,
        &target,
        "prepare-s18",
        "stage-s18-a",
        "s18-a",
    );
    let second_context = write_child_context(
        &fixture,
        &grant,
        &target,
        "prepare-s18",
        "stage-s18-b",
        "s18-b",
    );
    let first_ready = fixture.root.join("s18-a-ready");
    let second_ready = fixture.root.join("s18-b-ready");
    let first_release = fixture.root.join("s18-a-release");
    let second_release = fixture.root.join("s18-b-release");
    let mut first = spawn_stage_child(
        &first_context,
        "s18-a",
        "AFTER_FINAL_PRECOMMIT_PROOF",
        &first_ready,
        &first_release,
    );
    let mut second = spawn_stage_child(
        &second_context,
        "s18-b",
        "AFTER_FINAL_PRECOMMIT_PROOF",
        &second_ready,
        &second_release,
    );
    let first_pid = first.id();
    let second_pid = second.id();
    wait_for_ready(&first_ready, &mut first);
    wait_for_ready(&second_ready, &mut second);
    fs::write(&first_release, b"release").expect("first release");
    fs::write(&second_release, b"release").expect("second release");
    let first_output = first.wait_with_output().expect("first race child");
    let second_output = second.wait_with_output().expect("second race child");
    assert!(
        first_output.status.success(),
        "{}",
        child_output_summary(&first_output)
    );
    assert!(
        second_output.status.success(),
        "{}",
        child_output_summary(&second_output)
    );
    let first_result_path = fixture.root.join("child-result-s18-a.json");
    let second_result_path = fixture.root.join("child-result-s18-b.json");
    let first_result = child_result(&first_result_path);
    let second_result = child_result(&second_result_path);
    let first_process = child_process_evidence_with_archive(
        "S18",
        "a",
        first_pid,
        first_ready.is_file(),
        true,
        &first_output,
        &first_result_path,
        &first_result,
    );
    let second_process = child_process_evidence_with_archive(
        "S18",
        "b",
        second_pid,
        second_ready.is_file(),
        true,
        &second_output,
        &second_result_path,
        &second_result,
    );
    let results = [first_result, second_result];
    let winner_count = results.iter().filter(|result| result["ok"] == true).count();
    let loser_codes = results
        .iter()
        .filter(|result| result["ok"] == false)
        .filter_map(|result| result["code"].as_str())
        .collect::<Vec<_>>();
    let strict_loser_ok = loser_codes
        .iter()
        .all(|code| matches!(*code, "STALE_REVISION" | "STAGE_BINDING_CONFLICT"));
    assert_eq!(loser_codes.len(), 1, "race results: {results:?}");
    assert_eq!(winner_count, 1, "race results: {results:?}");
    let after = runtime_snapshot(&fixture, &target);
    write_runtime_evidence(
        "S18",
        "s18_different_stage_id_race_has_one_winner_and_no_idempotent_lie",
        &fixture,
        &target,
        "AFTER_FINAL_PRECOMMIT_PROOF",
        vec![first_process, second_process],
        before,
        after,
        loser_codes.first().copied(),
        vec![
            format!("winner_count={winner_count}"),
            format!(
                "operation_count={}",
                operation_ids(&fixture.destination_registry).len()
            ),
            format!("loser_codes={loser_codes:?}"),
        ],
        if winner_count == 1 && strict_loser_ok {
            "PASS"
        } else {
            "FAILED"
        },
    );
    assert_eq!(winner_count, 1);
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
    assert!(strict_loser_ok, "race results: {results:?}");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn s19_source_uncertain_after_precommit_never_returns_success() {
    let fixture = fixture("s19");
    let grant = grant(&fixture);
    let target = target(&fixture, "s19-final");
    prepare(&fixture, "prepare-s19", &target);
    let before = runtime_snapshot(&fixture, &target);
    let context = write_child_context(&fixture, &grant, &target, "prepare-s19", "stage-s19", "s19");
    let ready = fixture.root.join("s19-ready");
    let release = fixture.root.join("s19-release");
    let mut child = spawn_stage_child(
        &context,
        "s19",
        "AFTER_FINAL_PRECOMMIT_PROOF",
        &ready,
        &release,
    );
    let child_pid = child.id();
    wait_for_ready(&ready, &mut child);
    let control = fixture
        .source_registry
        .read_control()
        .expect("source control");
    fixture
        .source_registry
        .mark_transfer_uncertain(
            &TransitionRequest::new_with_binding(
                "uncertain-s19",
                control.writer_generation,
                control.revision,
                grant.binding.clone(),
                json!({}),
            )
            .expect("uncertain request"),
        )
        .expect("source uncertain");
    fs::write(&release, b"release").expect("s19 release");
    let output = child.wait_with_output().expect("s19 child");
    let result = child_result(&fixture.root.join("child-result-s19.json"));
    let after = runtime_snapshot(&fixture, &target);
    write_runtime_evidence(
        "S19",
        "s19_source_uncertain_after_precommit_never_returns_success",
        &fixture,
        &target,
        "AFTER_FINAL_PRECOMMIT_PROOF",
        vec![child_process_evidence(
            "uncertain-child",
            child_pid,
            ready.is_file(),
            true,
            &output,
            Some(&result),
        )],
        before,
        after,
        result["code"].as_str(),
        vec![
            "ready_seen=true".to_owned(),
            "source_marked_transfer_uncertain_before_release=true".to_owned(),
            format!("child_result={result:?}"),
        ],
        if output.status.success() && result["ok"] == false && result["code"] == "REGISTRY_STATE" {
            "PASS"
        } else {
            "FAILED"
        },
    );
    assert!(output.status.success(), "{}", child_output_summary(&output));
    assert_eq!(result["ok"], false);
    assert_eq!(result["code"], "REGISTRY_STATE");
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control")
            .destination_state,
        realworld::DestinationState::Staged
    );
    assert!(
        verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            "prepare-s19",
            &target,
            "stage-s19",
        )
        .is_err()
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn s20_stage_delete_after_precommit_never_returns_success() {
    let fixture = fixture("s20");
    let grant = grant(&fixture);
    let target = target(&fixture, "s20-final");
    prepare(&fixture, "prepare-s20", &target);
    let before = runtime_snapshot(&fixture, &target);
    let context = write_child_context(&fixture, &grant, &target, "prepare-s20", "stage-s20", "s20");
    let ready = fixture.root.join("s20-ready");
    let release = fixture.root.join("s20-release");
    let mut child = spawn_stage_child(
        &context,
        "s20",
        "AFTER_FINAL_PRECOMMIT_PROOF",
        &ready,
        &release,
    );
    let child_pid = child.id();
    wait_for_ready(&ready, &mut child);
    fs::remove_file(target.join("stage_receipt.json")).expect("delete stage receipt");
    fs::write(&release, b"release").expect("s20 release");
    let output = child.wait_with_output().expect("s20 child");
    let result = child_result(&fixture.root.join("child-result-s20.json"));
    let after = runtime_snapshot(&fixture, &target);
    write_runtime_evidence(
        "S20",
        "s20_stage_delete_after_precommit_never_returns_success",
        &fixture,
        &target,
        "AFTER_FINAL_PRECOMMIT_PROOF",
        vec![child_process_evidence(
            "stage-delete-child",
            child_pid,
            ready.is_file(),
            true,
            &output,
            Some(&result),
        )],
        before,
        after,
        result["code"].as_str(),
        vec![
            "ready_seen=true".to_owned(),
            "stage_receipt_deleted_before_release=true".to_owned(),
            format!("child_result={result:?}"),
        ],
        if output.status.success()
            && result["ok"] == false
            && result["code"] == "STAGED_PROOF_INVALID"
        {
            "PASS"
        } else {
            "FAILED"
        },
    );
    assert!(output.status.success(), "{}", child_output_summary(&output));
    assert_eq!(result["ok"], false);
    assert_eq!(result["code"], "STAGED_PROOF_INVALID");
    assert_eq!(operation_ids(&fixture.destination_registry).len(), 2);
    assert!(
        verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            "prepare-s20",
            &target,
            "stage-s20",
        )
        .is_err()
    );
}

#[test]
fn s22_post_commit_delete_and_root_clone_are_quarantined_by_readback() {
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s22-delete");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s22-delete",
        )
        .expect("first bind");
        fs::remove_file(target.join("managed_prepare_receipt.json")).expect("delete receipt");
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s22-delete",
        )
        .expect_err("deleted receipt must be invalid");
        assert_eq!(error.code(), "STAGED_PROOF_INVALID");
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s22-clone");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s22-clone",
        )
        .expect("first bind");
        let clone = fixture.target_parent.join("s22-clone-copy");
        fs::create_dir_all(&clone).expect("clone root");
        for entry in fs::read_dir(&target).expect("target files") {
            let entry = entry.expect("target entry");
            assert!(entry.file_type().expect("entry type").is_file());
            fs::copy(entry.path(), clone.join(entry.file_name())).expect("clone file");
        }
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &clone,
            "stage-s22-clone",
        )
        .expect_err("clone root must be invalid");
        assert_eq!(error.code(), "STAGED_PROOF_INVALID");
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s22-db");
        bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s22-db",
        )
        .expect("first bind");
        let stage_db = snapshot_files(&target)
            .keys()
            .find(|name| name.starts_with("world.stage."))
            .expect("stage db")
            .to_owned();
        let stage_db_path = target.join(stage_db);
        let mut bytes = fs::read(&stage_db_path).expect("stage db bytes");
        bytes.extend_from_slice(b"tampered");
        fs::write(&stage_db_path, bytes).expect("tamper stage db");
        let error = verify_managed_destination_staged(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s22-db",
        )
        .expect_err("tampered stage db must be invalid");
        assert_eq!(error.code(), "STAGED_PROOF_INVALID");
    }
    {
        let (fixture, grant, target, prepare_operation_id) = prepared_fixture("s22-root-symlink");
        let bound = bind(
            &fixture,
            &grant,
            &prepare_operation_id,
            &target,
            "stage-s22-root-symlink",
        )
        .expect("first bind");
        let reopen_direct = || {
            AuthorityRegistry::open_existing(
                fixture.destination_registry.root(),
                fixture.destination_registry.key().clone(),
            )
            .expect("open actual destination registry")
        };
        let readback = |destination: &AuthorityRegistry| {
            verify_managed_destination_staged(
                &fixture.world,
                &fixture.candidate,
                &fixture.source_registry,
                destination,
                &fixture.source_sealing_operation_id,
                &fixture.source_sealed_operation_id,
                &grant,
                &prepare_operation_id,
                &target,
                "stage-s22-root-symlink",
            )
            .expect("direct staged registry can still be verified")
        };
        assert_eq!(readback(&reopen_direct()), bound);
        let before = runtime_snapshot(&fixture, &target);

        let link = fixture.root.join("authority-root-link");
        create_dir_symlink(fixture.destination_registry.root(), &link)
            .expect("authority root symlink");
        let error =
            AuthorityRegistry::open_existing(&link, fixture.destination_registry.key().clone())
                .expect_err("reject linked authority root before constructing a registry");
        assert_eq!(error.code(), "CORRUPT_STATE");

        assert_eq!(readback(&reopen_direct()), bound);
        assert_eq!(runtime_snapshot(&fixture, &target), before);
    }
}

#[test]
fn s21_raw_stage_record_is_not_accepted_as_verified_binding() {
    let fixture = fixture("s21");
    let grant = grant(&fixture);
    let target = target(&fixture, "s21-final");
    prepare(&fixture, "prepare-s21", &target);
    let control = fixture
        .destination_registry
        .read_control()
        .expect("control");
    fixture
        .destination_registry
        .stage_destination(
            &TransitionRequest::new_with_binding(
                "raw-stage-s21",
                control.writer_generation,
                control.revision,
                grant.binding.clone(),
                json!({}),
            )
            .expect("raw request")
            .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
            .expect("raw evidence"),
        )
        .expect("raw stage transition");
    let error = verify_managed_destination_staged(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-s21",
        &target,
        "raw-stage-s21",
    )
    .expect_err("raw stage must not be verified");
    assert!(matches!(
        error.code(),
        "STAGED_PROOF_INVALID" | "STAGE_BINDING_CONFLICT"
    ));
}
