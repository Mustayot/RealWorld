#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::{BoundedCommand, ManagedChild};

use realworld::bundle::{
    ExportOptions, export_managed_source, finalize_managed_source_seal,
    issue_managed_transfer_grant_verified,
};
use realworld::bundle_import::{
    BundleImportError, ManagedActivationAdmissionReport,
    admit_managed_destination_activation_verified, bind_managed_destination_stage_verified,
    prepare_managed_destination_verified, verify_managed_destination_staged,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, ActivationReceipt, AuthContext, AuthorityBootstrap, AuthorityKey,
    AuthorityRegistry, DestinationBootstrap, DestinationOffer, DestinationState, MockScenario,
    Runtime, TransferEvidence, TransitionRequest, canonical_json,
};
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::{
    sync::mpsc,
    thread,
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

fn unique_suffix() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos()
}

fn fixture(label: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c4-{label}-{}-{}",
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
        AuthorityKey::new("device-wp5b4c2c4-source", world_id, branch_id).expect("source key");
    let authority_root = root.join("authority");
    let source_registry = AuthorityRegistry::initialize_new_world(
        &authority_root,
        source_key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let connection = Connection::open(&world).expect("world connection");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('authority_contract_version', 'wp5b3b/managed')",
            [],
        )
        .expect("managed marker");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('authority_key_digest', ?1)",
            [source_key.key_digest()],
        )
        .expect("key marker");
    drop(connection);

    let destination_key = AuthorityKey::new(
        "device-wp5b4c2c4-target",
        source_key.world_id().to_owned(),
        source_key.branch_id().to_owned(),
    )
    .expect("destination key");
    let destination_registry = AuthorityRegistry::initialize_destination(
        &authority_root,
        destination_key,
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let source_sealing_operation_id = "source-sealing-wp5b4c2c4".to_owned();
    let offer = DestinationOffer::new(
        "transfer-wp5b4c2c4",
        source_key.device_instance_id(),
        "device-wp5b4c2c4-target",
        "offer-wp5b4c2c4",
        source_key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    destination_registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-wp5b4c2c4", 1, 0, json!({}))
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
                json!({"reason":"wp5b4c2c4 admission test"}),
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
            profile: "WORLD_DATA".to_owned(),
            producer_revision: "0123456789abcdef0123456789abcdef01234567".to_owned(),
        },
        &source_registry,
        &source_sealing_operation_id,
    )
    .expect("candidate export");
    let source_sealed_operation_id = "source-sealed-wp5b4c2c4".to_owned();
    finalize_managed_source_seal(
        &world,
        &candidate,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .expect("source seal");
    let target_parent = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c4-target-{label}-{}-{}",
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

fn admit_fixture(fixture: &Fixture, label: &str) -> ManagedActivationAdmissionReport {
    let (grant, target, prepare_operation_id, stage_operation_id) = staged_fixture(fixture, label);
    call_admit(
        fixture,
        &grant,
        &target,
        &prepare_operation_id,
        &stage_operation_id,
        &format!("activation-{label}"),
        &format!("probe-{label}"),
    )
    .expect("admission")
}

fn staged_fixture(
    fixture: &Fixture,
    label: &str,
) -> (realworld::TransferGrant, PathBuf, String, String) {
    let grant = grant(fixture);
    let target = fixture.target_parent.join(format!("{label}-target"));
    let prepare_operation_id = format!("prepare-{label}");
    let stage_operation_id = format!("stage-{label}");
    prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target,
    )
    .expect("prepare");
    bind_managed_destination_stage_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target,
        &stage_operation_id,
    )
    .expect("stage binding");
    (grant, target, prepare_operation_id, stage_operation_id)
}

fn call_admit(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    target: &std::path::Path,
    prepare_operation_id: &str,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
) -> Result<ManagedActivationAdmissionReport, BundleImportError> {
    admit_managed_destination_activation_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        grant,
        &prepare_operation_id,
        target,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
    )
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

fn stage_artifacts(target: &Path) -> (PathBuf, Option<PathBuf>) {
    let stage_db = stage_db_path(target).expect("stage database");
    let managed_receipt: Value = serde_json::from_slice(
        &fs::read(target.join("managed_prepare_receipt.json")).expect("managed receipt"),
    )
    .expect("managed receipt JSON");
    let external = managed_receipt
        .get("wp3c_registry_db_file")
        .and_then(Value::as_str)
        .map(|name| target.join(name));
    (stage_db, external)
}

fn mutate_candidate_producer_revision(candidate: &Path) {
    let path = candidate.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(&path).expect("manifest bytes")).expect("manifest JSON");
    manifest["manifest_core"]["source"]["producer_revision"] =
        json!("fedcba9876543210fedcba9876543210fedcba98");
    let root_bytes = canonical_json(&manifest["manifest_core"]).expect("manifest core JSON");
    manifest["root_digest"] = json!(sha256_text(&root_bytes));
    fs::write(path, canonical_json(&manifest).expect("canonical manifest"))
        .expect("manifest drift");
}

fn assert_negative_witness(
    case_id: &str,
    fixture: &Fixture,
    before: &IndependentAdmissionSnapshot,
    after: &IndependentAdmissionSnapshot,
    error_code: &str,
    allowed_codes: &[&str],
) {
    assert!(
        allowed_codes.contains(&error_code),
        "{case_id}: unexpected rejection code {error_code}"
    );
    assert_eq!(
        registry_witness_value(&after.source_registry),
        registry_witness_value(&before.source_registry),
        "{case_id}: source registry mutated"
    );
    assert_eq!(
        registry_witness_value(&after.destination_registry),
        registry_witness_value(&before.destination_registry),
        "{case_id}: destination registry mutated"
    );
    assert_eq!(
        after.source_world, before.source_world,
        "{case_id}: source world mutated"
    );
    assert_eq!(
        file_witness_value(&after.source_world_files),
        file_witness_value(&before.source_world_files),
        "{case_id}: source world files mutated"
    );
    assert_eq!(
        file_witness_value(&after.target_files),
        file_witness_value(&before.target_files),
        "{case_id}: target material mutated after rejection code {error_code}"
    );
    assert_eq!(
        operation_rows(&after.destination_registry)
            .iter()
            .filter(|row| row["phase"] == "ACTIVATION_PENDING")
            .count(),
        0,
        "{case_id}: negative case created pending"
    );
    assert_eq!(
        after.destination_registry.logical["control"]["revision"],
        before.destination_registry.logical["control"]["revision"],
        "{case_id}: destination revision advanced"
    );
    write_oracle_evidence(
        case_id,
        json!({
            "oracle": case_id,
            "result": "REJECTED_WITHOUT_MUTATION",
            "error_code": error_code,
            "allowed_codes": allowed_codes,
            "before": snapshot_value(before),
            "after": snapshot_value(after),
        }),
    );
    let _ = fixture;
}

fn r03_public_and_admission_negative_case(case_id: &str, mutation: &str) {
    let public_fixture = fixture(&format!("{case_id}-public"));
    let (mut public_grant, public_target, public_prepare, public_stage) =
        staged_fixture(&public_fixture, &format!("{case_id}-public"));
    apply_r03_mutation(&public_fixture, &mut public_grant, mutation);
    let public_before = capture_independent_snapshot(&public_fixture, &public_target);
    let public_error = verify_managed_destination_staged(
        &public_fixture.world,
        &public_fixture.candidate,
        &public_fixture.source_registry,
        &public_fixture.destination_registry,
        &public_fixture.source_sealing_operation_id,
        &public_fixture.source_sealed_operation_id,
        &public_grant,
        &public_prepare,
        &public_target,
        &public_stage,
    )
    .expect_err("public C2C3 proof must reject R03 mutation");
    let public_after = capture_independent_snapshot(&public_fixture, &public_target);
    assert_eq!(
        public_after.destination_registry,
        public_before.destination_registry
    );
    assert_eq!(public_after.source_registry, public_before.source_registry);
    assert_eq!(public_after.target_files, public_before.target_files);

    let admission_fixture = fixture(&format!("{case_id}-admission"));
    let (mut admission_grant, admission_target, admission_prepare, admission_stage) =
        staged_fixture(&admission_fixture, &format!("{case_id}-admission"));
    apply_r03_mutation(&admission_fixture, &mut admission_grant, mutation);
    let admission_before = capture_independent_snapshot(&admission_fixture, &admission_target);
    let admission_error = call_admit(
        &admission_fixture,
        &admission_grant,
        &admission_target,
        &admission_prepare,
        &admission_stage,
        &format!("activation-{case_id}"),
        &format!("probe-{case_id}"),
    )
    .expect_err("admission proof must reject R03 mutation");
    let admission_after = capture_independent_snapshot(&admission_fixture, &admission_target);
    assert_eq!(
        admission_after.destination_registry,
        admission_before.destination_registry
    );
    assert_eq!(
        admission_after.source_registry,
        admission_before.source_registry
    );
    assert_eq!(admission_after.target_files, admission_before.target_files);
    assert_eq!(
        operation_rows(&admission_after.destination_registry)
            .iter()
            .filter(|row| row["phase"] == "ACTIVATION_PENDING")
            .count(),
        0
    );
    write_oracle_evidence(
        case_id,
        json!({
            "oracle": case_id,
            "mutation": mutation,
            "public_result": {"ok": false, "code": public_error.code()},
            "admission_result": {"ok": false, "code": admission_error.code()},
            "public_before": snapshot_value(&public_before),
            "public_after": snapshot_value(&public_after),
            "admission_before": snapshot_value(&admission_before),
            "admission_after": snapshot_value(&admission_after),
        }),
    );
}

fn apply_r03_mutation(fixture: &Fixture, grant: &mut realworld::TransferGrant, mutation: &str) {
    match mutation {
        "candidate_file_family" => {
            let path = fixture.candidate.join("sections/10_integrity.json");
            let mut bytes = fs::read(path).expect("integrity section");
            bytes.push(b'!');
            fs::write(fixture.candidate.join("sections/10_integrity.json"), bytes)
                .expect("candidate tamper");
        }
        "producer_revision_drift" => mutate_candidate_producer_revision(&fixture.candidate),
        "source_seal_receipt" => {
            grant.source_seal_receipt.bundle_digest = sha256_text(b"wrong-source-seal");
        }
        "grant_offer_nonce" => {
            grant.offer.offer_nonce = "wrong-r03-offer-nonce".to_owned();
        }
        "source_uncertain" => {
            let control = fixture
                .source_registry
                .read_control()
                .expect("source control");
            fixture
                .source_registry
                .mark_transfer_uncertain(
                    &TransitionRequest::new_with_binding(
                        format!("uncertain-{mutation}"),
                        control.writer_generation,
                        control.revision,
                        grant.binding.clone(),
                        json!({}),
                    )
                    .expect("uncertain request"),
                )
                .expect("source uncertain");
        }
        _ => panic!("unknown R03 mutation {mutation}"),
    }
}

fn operation_count(registry: &AuthorityRegistry) -> i64 {
    let connection = Connection::open(registry.path()).expect("registry");
    connection
        .query_row("SELECT COUNT(*) FROM transfer_operations", [], |row| {
            row.get(0)
        })
        .expect("operation count")
}

fn pending_count(registry: &AuthorityRegistry) -> i64 {
    let connection = Connection::open(registry.path()).expect("registry");
    connection
        .query_row(
            "SELECT COUNT(*) FROM transfer_operations WHERE phase='ACTIVATION_PENDING'",
            [],
            |row| row.get(0),
        )
        .expect("pending count")
}

fn raw_stage(fixture: &Fixture, grant: &realworld::TransferGrant, stage_id: &str) {
    let control = fixture
        .destination_registry
        .read_control()
        .expect("destination control");
    let request = TransitionRequest::new_with_binding(
        stage_id,
        control.writer_generation,
        control.revision,
        grant.binding.clone(),
        json!({}),
    )
    .expect("raw stage request")
    .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
    .expect("raw stage evidence");
    fixture
        .destination_registry
        .stage_destination(&request)
        .expect("raw stage");
}

#[derive(Debug, Clone, PartialEq)]
struct FileWitness {
    kind: String,
    bytes: Vec<u8>,
    link_target: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
struct RegistryWitness {
    logical: Value,
    files: BTreeMap<String, FileWitness>,
}

#[derive(Debug, Clone, PartialEq)]
struct IndependentAdmissionSnapshot {
    source_registry: RegistryWitness,
    destination_registry: RegistryWitness,
    source_world: Value,
    source_world_files: BTreeMap<String, FileWitness>,
    target_files: BTreeMap<String, FileWitness>,
    target_control: Value,
}

fn sha256_text(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn file_witness_value(files: &BTreeMap<String, FileWitness>) -> Value {
    Value::Array(
        files
            .iter()
            .map(|(name, file)| {
                json!({
                    "name": name,
                    "kind": file.kind,
                    "size_bytes": file.bytes.len(),
                    "sha256": sha256_text(&file.bytes),
                    "link_target": file.link_target.as_ref().map(|path| path.to_string_lossy().into_owned()),
                })
            })
            .collect(),
    )
}

fn registry_witness_value(registry: &RegistryWitness) -> Value {
    json!({
        "logical": registry.logical,
        "files": file_witness_value(&registry.files),
    })
}

fn snapshot_file_tree(root: &Path) -> BTreeMap<String, FileWitness> {
    fn visit(root: &Path, current: &Path, output: &mut BTreeMap<String, FileWitness>) {
        let entries = match fs::read_dir(current) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries {
            let path = entry.expect("snapshot entry").path();
            let metadata = fs::symlink_metadata(&path).expect("snapshot metadata");
            let relative = path
                .strip_prefix(root)
                .expect("snapshot relative")
                .to_string_lossy()
                .replace('\\', "/");
            if metadata.file_type().is_symlink() {
                output.insert(
                    relative,
                    FileWitness {
                        kind: "symlink".to_owned(),
                        bytes: Vec::new(),
                        link_target: fs::read_link(&path).ok(),
                    },
                );
            } else if metadata.is_dir() {
                visit(root, &path, output);
            } else if metadata.is_file() {
                output.insert(
                    relative,
                    FileWitness {
                        kind: "file".to_owned(),
                        bytes: fs::read(&path).expect("snapshot bytes"),
                        link_target: None,
                    },
                );
            }
        }
    }

    let mut output = BTreeMap::new();
    if root.is_dir() {
        visit(root, root, &mut output);
    }
    output
}

fn sqlite_family_witness(path: &Path) -> BTreeMap<String, FileWitness> {
    let mut output = BTreeMap::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let member = PathBuf::from(format!("{}{}", path.display(), suffix));
        let Ok(metadata) = fs::symlink_metadata(&member) else {
            continue;
        };
        let key = format!("{}{}", path.display(), suffix);
        if metadata.file_type().is_symlink() {
            output.insert(
                key,
                FileWitness {
                    kind: "symlink".to_owned(),
                    bytes: Vec::new(),
                    link_target: fs::read_link(&member).ok(),
                },
            );
        } else if metadata.is_file() {
            output.insert(
                key,
                FileWitness {
                    kind: "file".to_owned(),
                    bytes: fs::read(&member).expect("sqlite family bytes"),
                    link_target: None,
                },
            );
        }
    }
    output
}

fn sqlite_cell_value(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(value) => json!(value),
        ValueRef::Real(value) => json!(value),
        ValueRef::Text(value) => json!(String::from_utf8_lossy(value).into_owned()),
        ValueRef::Blob(value) => json!({
            "blob_len": value.len(),
            "sha256": sha256_text(value),
        }),
    }
}

fn read_only_sqlite_tables(path: &Path) -> Value {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("read-only sqlite connection");
    let table_names = connection
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .expect("table list")
        .query_map([], |row| row.get::<_, String>(0))
        .expect("table rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("table names");
    let mut tables = Vec::new();
    for table in table_names {
        let quoted = format!("\"{}\"", table.replace('"', "\"\""));
        let mut statement = connection
            .prepare(&format!("SELECT * FROM {quoted}"))
            .expect("table query");
        let columns = (0..statement.column_count())
            .map(|index| statement.column_name(index).unwrap_or("column").to_owned())
            .collect::<Vec<_>>();
        let mut rows = statement.query([]).expect("table row query");
        let mut values = Vec::new();
        while let Some(row) = rows.next().expect("table row") {
            let mut object = serde_json::Map::new();
            for (index, column) in columns.iter().enumerate() {
                object.insert(
                    column.clone(),
                    sqlite_cell_value(row.get_ref(index).expect("table cell")),
                );
            }
            values.push(Value::Object(object));
        }
        tables.push(json!({"name": table, "rows": values}));
    }
    Value::Array(tables)
}

fn parse_json_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!({"raw": raw}))
}

fn read_only_registry_witness(registry: &AuthorityRegistry) -> RegistryWitness {
    let logical = {
        let connection =
            Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("read-only registry connection");
        let control = connection
            .query_row(
                "SELECT json,source_state,destination_state,writer_generation,revision FROM writer_control WHERE id=0",
                [],
                |row| {
                    let raw: String = row.get(0)?;
                    Ok(json!({
                        "json_raw": raw,
                        "json": parse_json_value(&raw),
                        "source_state": row.get::<_, String>(1)?,
                        "destination_state": row.get::<_, String>(2)?,
                        "writer_generation": row.get::<_, String>(3)?,
                        "revision": row.get::<_, String>(4)?,
                    }))
                },
            )
            .expect("read-only registry control");
        let mut statement = connection
            .prepare(
                "SELECT operation_id,request_digest,phase,writer_generation,revision,details_json,request_json,receipt_json FROM transfer_operations ORDER BY revision,phase,operation_id",
            )
            .expect("read-only registry operations query");
        let operations = statement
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
                    "details_raw": details,
                    "details_json": parse_json_value(&details),
                    "request_raw": request,
                    "request_json": parse_json_value(&request),
                    "receipt_raw": receipt,
                    "receipt_json": receipt.as_deref().map(parse_json_value),
                }))
            })
            .expect("read-only registry operation rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("read-only registry operations");
        json!({
            "control": control,
            "operations": operations,
            "tables": read_only_sqlite_tables(registry.path()),
        })
    };
    RegistryWitness {
        logical,
        files: sqlite_family_witness(registry.path()),
    }
}

/// The staged world database is named `world.stage.<16 hex>.sqlite`
/// (`stage_db_filename` in `src/migration/import/mod.rs`). When the bundle carries an
/// external authority branch, its registry sits in the same directory as
/// `world.stage.<16 hex>.wp3c-registry.sqlite`
/// (`external_registry_path` in `src/legacy/storage.rs`).
///
/// A `starts_with("world.stage.") && ends_with(".sqlite")` filter matches both
/// files. On the Ubuntu runner the witness selected the registry, which has
/// `writer_control` in place of the world database's `control` table. Match
/// the exact stage-world shape so the choice cannot depend on directory order.
fn is_stage_world_db_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("world.stage.")
        .and_then(|rest| rest.strip_suffix(".sqlite"))
    else {
        return false;
    };
    stem.len() == 16
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn stage_db_path(target: &Path) -> Option<PathBuf> {
    let mut candidates = fs::read_dir(target)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_stage_world_db_name)
                && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
        })
        .collect::<Vec<_>>();
    match candidates.len() {
        0 => None,
        1 => candidates.pop(),
        _ => panic!(
            "stage material must hold exactly one world.stage.<hex>.sqlite, found {}",
            candidates.len()
        ),
    }
}

fn stage_sidecars(target: &Path) -> Vec<String> {
    snapshot_file_tree(target)
        .keys()
        .filter(|name| {
            ["-wal", "-shm", "-journal"]
                .iter()
                .any(|suffix| name.ends_with(suffix))
        })
        .cloned()
        .collect()
}

fn stage_control_witness(target: &Path) -> Value {
    let Some(stage_db) = stage_db_path(target) else {
        return json!({"status": "UNAVAILABLE", "reason": "stage-db-not-regular"});
    };
    let sidecars = stage_sidecars(target);
    if !sidecars.is_empty() {
        return json!({
            "status": "READ_ONLY_SELECT_SKIPPED",
            "reason": "stage material contains a SQLite sidecar; opening it would itself change the independent file witness",
            "sidecars": sidecars,
        });
    }
    let connection = Connection::open_with_flags(&stage_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("read-only stage connection");
    let raw: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("stage control JSON");
    json!({
        "status": "READ_ONLY_SELECT_OK",
        "stage_db": stage_db.file_name().and_then(|name| name.to_str()),
        "control_raw": raw,
        "control": parse_json_value(&raw),
        "tables": read_only_sqlite_tables(&stage_db),
    })
}

fn capture_independent_snapshot(fixture: &Fixture, target: &Path) -> IndependentAdmissionSnapshot {
    IndependentAdmissionSnapshot {
        source_registry: read_only_registry_witness(&fixture.source_registry),
        destination_registry: read_only_registry_witness(&fixture.destination_registry),
        source_world: read_only_sqlite_tables(&fixture.world),
        source_world_files: sqlite_family_witness(&fixture.world),
        target_files: snapshot_file_tree(target),
        target_control: stage_control_witness(target),
    }
}

fn snapshot_value(snapshot: &IndependentAdmissionSnapshot) -> Value {
    json!({
        "source_registry": {
            "logical": snapshot.source_registry.logical,
            "files": file_witness_value(&snapshot.source_registry.files),
        },
        "destination_registry": {
            "logical": snapshot.destination_registry.logical,
            "files": file_witness_value(&snapshot.destination_registry.files),
        },
        "source_world": snapshot.source_world,
        "source_world_files": file_witness_value(&snapshot.source_world_files),
        "target_files": file_witness_value(&snapshot.target_files),
        "target_control": snapshot.target_control,
    })
}

fn write_oracle_evidence(case_id: &str, value: Value) {
    let Some(root) = std::env::var_os("WP5B4C2C4_ORACLE_EVIDENCE_DIR") else {
        return;
    };
    let root = PathBuf::from(root);
    fs::create_dir_all(&root).expect("oracle evidence directory");
    fs::write(
        root.join(format!("{case_id}.json")),
        serde_json::to_vec_pretty(&value).expect("oracle evidence JSON"),
    )
    .expect("oracle evidence write");
}

fn operation_rows(witness: &RegistryWitness) -> &Vec<Value> {
    witness
        .logical
        .get("operations")
        .and_then(Value::as_array)
        .expect("registry operations array")
}

fn pending_row(witness: &RegistryWitness, operation_id: &str) -> Value {
    operation_rows(witness)
        .iter()
        .find(|row| row["operation_id"] == operation_id && row["phase"] == "ACTIVATION_PENDING")
        .cloned()
        .expect("pending operation row")
}

fn control_without_revision(witness: &RegistryWitness) -> Value {
    let mut control = witness.logical["control"]["json"].clone();
    if let Some(object) = control.as_object_mut() {
        object.remove("revision");
    }
    control
}

fn independent_path_digest(path: &Path) -> String {
    let text = path.to_str().expect("UTF-8 target path").replace('/', "\\");
    let text = if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    };
    sha256_text(text.as_bytes())
}

fn expected_pending_payload(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    target: &Path,
    prepare_id: &str,
    stage_id: &str,
    activation_id: &str,
    probe_id: &str,
    stage_request_digest: &str,
    stage_tree_sha256: &str,
) -> Value {
    let canonical_target = fs::canonicalize(target).expect("canonical target");
    json!({
        "schema": "rw.managed-activation-admission/0.1",
        "activation_operation_id": activation_id,
        "expected_probe_operation_id": probe_id,
        "source_sealing_operation_id": fixture.source_sealing_operation_id,
        "source_sealed_operation_id": fixture.source_sealed_operation_id,
        "prepare_operation_id": prepare_id,
        "stage_operation_id": stage_id,
        "stage_request_digest": stage_request_digest,
        "stage_tree_sha256": stage_tree_sha256,
        "target_dir_path_sha256": independent_path_digest(&canonical_target),
        "source_authority_key_digest": fixture.source_registry.key_digest(),
        "destination_authority_key_digest": fixture.destination_registry.key_digest(),
        "transfer_id": grant.binding.transfer_id,
    })
}

fn assert_pending_payload_witness(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    target: &Path,
    prepare_id: &str,
    stage_id: &str,
    activation_id: &str,
    probe_id: &str,
    report: &ManagedActivationAdmissionReport,
    before: &IndependentAdmissionSnapshot,
    after: &IndependentAdmissionSnapshot,
) -> Value {
    assert_eq!(after.source_registry, before.source_registry);
    assert_eq!(after.source_world, before.source_world);
    assert_eq!(after.source_world_files, before.source_world_files);
    assert_eq!(after.target_files, before.target_files);
    let before_ops = operation_rows(&before.destination_registry);
    let after_ops = operation_rows(&after.destination_registry);
    assert_eq!(after_ops.len(), before_ops.len() + 1);
    assert_eq!(
        after_ops
            .iter()
            .filter(|row| row["phase"] == "ACTIVATION_PENDING")
            .count(),
        1
    );
    let pending = pending_row(&after.destination_registry, activation_id);
    let request = pending["request_json"].clone();
    let details = pending["details_json"].clone();
    let expected_payload = expected_pending_payload(
        fixture,
        grant,
        target,
        prepare_id,
        stage_id,
        activation_id,
        probe_id,
        &report.stage_request_digest,
        &report.stage_tree_sha256,
    );
    assert_eq!(details, expected_payload);
    assert_eq!(request["payload"], expected_payload);
    assert_eq!(request["operation_id"], activation_id);
    assert_eq!(
        request["expected_generation"],
        after.destination_registry.logical["control"]["writer_generation"]
    );
    assert_eq!(
        request["expected_revision"],
        before.destination_registry.logical["control"]["revision"]
    );
    assert_eq!(
        request["binding"],
        serde_json::to_value(&grant.binding).expect("binding JSON")
    );
    assert_eq!(request["evidence"]["kind"], "ActivationPending");
    assert_eq!(
        request["evidence"]["value"]["expected_probe_operation_id"],
        probe_id
    );
    assert_eq!(
        request["evidence"]["value"]["grant"],
        serde_json::to_value(grant).expect("grant JSON")
    );
    assert_eq!(pending["receipt_json"], Value::Null);
    let canonical_request = canonical_json(&request).expect("canonical persisted request");
    let recomputed_digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(&canonical_request))
    );
    assert_eq!(pending["request_digest"], recomputed_digest);
    assert_eq!(pending["request_digest"], report.request_digest);
    assert_eq!(
        pending["revision"],
        json!(report.pending_revision.to_string())
    );
    assert_eq!(
        after.destination_registry.logical["control"]["revision"],
        pending["revision"]
    );
    assert_eq!(
        control_without_revision(&before.destination_registry),
        control_without_revision(&after.destination_registry)
    );
    assert_eq!(after.target_control["control"]["run_state"], "PAUSED");
    assert_eq!(after.target_control["control"]["writer_state"], "REVOKED");
    json!({
        "before": snapshot_value(before),
        "after": snapshot_value(after),
        "pending_row": pending,
        "expected_payload": expected_payload,
        "recomputed_request_digest": recomputed_digest,
        "report": {
            "activation_operation_id": report.activation_operation_id,
            "request_digest": report.request_digest,
            "pending_revision": report.pending_revision,
            "transfer_id": report.transfer_id,
            "stage_operation_id": report.stage_operation_id,
            "stage_request_digest": report.stage_request_digest,
            "stage_tree_sha256": report.stage_tree_sha256,
            "destination_state": report.destination_state,
            "writer_ownership": report.writer_ownership,
        },
    })
}

fn call_admit_with_registries(
    fixture: &Fixture,
    source_registry: &AuthorityRegistry,
    destination_registry: &AuthorityRegistry,
    grant: &realworld::TransferGrant,
    target: &Path,
    prepare_operation_id: &str,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
) -> Result<ManagedActivationAdmissionReport, BundleImportError> {
    admit_managed_destination_activation_verified(
        &fixture.world,
        &fixture.candidate,
        source_registry,
        destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
    )
}

fn spawn_admission_child(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    target: &Path,
    prepare_id: &str,
    stage_id: &str,
    activation_id: &str,
    probe_id: &str,
    result_path: &Path,
    gate: Option<(&str, &Path, &Path)>,
    reverse_key_construction: bool,
) -> ManagedChild {
    let source_key = fixture.source_registry.key();
    let destination_key = fixture.destination_registry.key();
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .args(["--exact", "admission_child_entry", "--nocapture"])
        .env("WP5B4C2C4_CHILD", "1")
        .env("WP5B4C2C4_ROOT", fixture.source_registry.root())
        .env("WP5B4C2C4_WORLD", &fixture.world)
        .env("WP5B4C2C4_CANDIDATE", &fixture.candidate)
        .env("WP5B4C2C4_TARGET", target)
        .env("WP5B4C2C4_SOURCE_INSTANCE", source_key.device_instance_id())
        .env(
            "WP5B4C2C4_DESTINATION_INSTANCE",
            destination_key.device_instance_id(),
        )
        .env("WP5B4C2C4_WORLD_ID", source_key.world_id())
        .env("WP5B4C2C4_BRANCH_ID", source_key.branch_id())
        .env(
            "WP5B4C2C4_SOURCE_SEALING",
            &fixture.source_sealing_operation_id,
        )
        .env(
            "WP5B4C2C4_SOURCE_SEALED",
            &fixture.source_sealed_operation_id,
        )
        .env("WP5B4C2C4_PREPARE", prepare_id)
        .env("WP5B4C2C4_STAGE", stage_id)
        .env("WP5B4C2C4_ACTIVATION", activation_id)
        .env("WP5B4C2C4_PROBE", probe_id)
        .env(
            "WP5B4C2C4_GRANT_JSON",
            serde_json::to_string(grant).expect("grant JSON"),
        )
        .env("WP5B4C2C4_RESULT", result_path)
        .env(
            "WP5B4C2C4_REVERSE_KEYS",
            if reverse_key_construction { "1" } else { "0" },
        );
    if let Some((selected, ready, release)) = gate {
        command
            .env("WP5B4C2C4_ADMISSION_FAULT_GATE", selected)
            .env("WP5B4C2C4_ADMISSION_FAULT_READY", ready)
            .env("WP5B4C2C4_ADMISSION_FAULT_RELEASE", release);
    }
    command.spawn_bounded().expect("admission child")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn wait_for_ready(path: &Path, child: &mut ManagedChild) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !path.is_file() {
        if let Some(status) = child.try_wait().expect("child status") {
            panic!("child exited before ready: {status}");
        }
        assert!(Instant::now() < deadline, "fault gate did not become ready");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn child_result(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("child result")).expect("child result JSON")
}

#[test]
fn admission_child_entry() {
    if std::env::var("WP5B4C2C4_CHILD").ok().as_deref() != Some("1") {
        return;
    }
    let root = PathBuf::from(std::env::var("WP5B4C2C4_ROOT").expect("root"));
    let source_instance = std::env::var("WP5B4C2C4_SOURCE_INSTANCE").expect("source instance");
    let destination_instance =
        std::env::var("WP5B4C2C4_DESTINATION_INSTANCE").expect("destination instance");
    let world_id = std::env::var("WP5B4C2C4_WORLD_ID").expect("world id");
    let branch_id = std::env::var("WP5B4C2C4_BRANCH_ID").expect("branch id");
    let source_key = AuthorityKey::new(source_instance, world_id.clone(), branch_id.clone())
        .expect("source key");
    let destination_key =
        AuthorityKey::new(destination_instance, world_id, branch_id).expect("destination key");
    let (source_registry, destination_registry) =
        if std::env::var("WP5B4C2C4_REVERSE_KEYS").ok().as_deref() == Some("1") {
            let destination =
                AuthorityRegistry::open_existing(&root, destination_key).expect("destination");
            let source = AuthorityRegistry::open_existing(&root, source_key).expect("source");
            (source, destination)
        } else {
            let source = AuthorityRegistry::open_existing(&root, source_key).expect("source");
            let destination =
                AuthorityRegistry::open_existing(&root, destination_key).expect("destination");
            (source, destination)
        };
    let grant: realworld::TransferGrant =
        serde_json::from_str(&std::env::var("WP5B4C2C4_GRANT_JSON").expect("grant"))
            .expect("grant");
    let result = match admit_managed_destination_activation_verified(
        PathBuf::from(std::env::var("WP5B4C2C4_WORLD").expect("world")),
        PathBuf::from(std::env::var("WP5B4C2C4_CANDIDATE").expect("candidate")),
        &source_registry,
        &destination_registry,
        &std::env::var("WP5B4C2C4_SOURCE_SEALING").expect("source sealing"),
        &std::env::var("WP5B4C2C4_SOURCE_SEALED").expect("source sealed"),
        &grant,
        &std::env::var("WP5B4C2C4_PREPARE").expect("prepare"),
        PathBuf::from(std::env::var("WP5B4C2C4_TARGET").expect("target")),
        &std::env::var("WP5B4C2C4_STAGE").expect("stage"),
        &std::env::var("WP5B4C2C4_ACTIVATION").expect("activation"),
        &std::env::var("WP5B4C2C4_PROBE").expect("probe"),
    ) {
        Ok(report) => json!({
            "ok": true,
            "activation_operation_id": report.activation_operation_id,
            "request_digest": report.request_digest,
            "pending_revision": report.pending_revision,
            "stage_request_digest": report.stage_request_digest,
            "stage_tree_sha256": report.stage_tree_sha256,
            "destination_state": report.destination_state,
            "writer_ownership": report.writer_ownership,
        }),
        Err(error) => json!({"ok": false, "code": error.code()}),
    };
    fs::write(
        std::env::var("WP5B4C2C4_RESULT").expect("result"),
        serde_json::to_vec(&result).expect("result bytes"),
    )
    .expect("write child result");
}

#[test]
fn uncertain_transition_child_entry() {
    if std::env::var("WP5B4C2C4_UNCERTAIN_CHILD").ok().as_deref() != Some("1") {
        return;
    }
    let root = PathBuf::from(std::env::var("WP5B4C2C4_ROOT").expect("root"));
    let source_key = AuthorityKey::new(
        std::env::var("WP5B4C2C4_SOURCE_INSTANCE").expect("source instance"),
        std::env::var("WP5B4C2C4_WORLD_ID").expect("world id"),
        std::env::var("WP5B4C2C4_BRANCH_ID").expect("branch id"),
    )
    .expect("source key");
    let source_registry = AuthorityRegistry::open_existing(&root, source_key).expect("source");
    let grant: realworld::TransferGrant =
        serde_json::from_str(&std::env::var("WP5B4C2C4_GRANT_JSON").expect("grant"))
            .expect("grant");
    fs::write(
        std::env::var("WP5B4C2C4_UNCERTAIN_READY").expect("ready"),
        b"ready",
    )
    .expect("write uncertain ready");
    let control = source_registry.read_control().expect("source control");
    let result = source_registry.mark_transfer_uncertain(
        &TransitionRequest::new_with_binding(
            std::env::var("WP5B4C2C4_UNCERTAIN_OPERATION").expect("uncertain operation"),
            control.writer_generation,
            control.revision,
            grant.binding,
            json!({"oracle": "pair-lock-witness"}),
        )
        .expect("uncertain request"),
    );
    let value = match result {
        Ok(receipt) => json!({
            "ok": true,
            "operation_id": receipt.operation_id,
            "phase": format!("{:?}", receipt.phase),
        }),
        Err(error) => json!({"ok": false, "code": error.code()}),
    };
    fs::write(
        std::env::var("WP5B4C2C4_UNCERTAIN_RESULT").expect("result"),
        serde_json::to_vec(&value).expect("result JSON"),
    )
    .expect("write uncertain result");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn spawn_uncertain_child(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    ready: &Path,
    result: &Path,
    operation_id: &str,
) -> ManagedChild {
    let source_key = fixture.source_registry.key();
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .args(["--exact", "uncertain_transition_child_entry", "--nocapture"])
        .env("WP5B4C2C4_UNCERTAIN_CHILD", "1")
        .env("WP5B4C2C4_ROOT", fixture.source_registry.root())
        .env("WP5B4C2C4_SOURCE_INSTANCE", source_key.device_instance_id())
        .env("WP5B4C2C4_WORLD_ID", source_key.world_id())
        .env("WP5B4C2C4_BRANCH_ID", source_key.branch_id())
        .env(
            "WP5B4C2C4_GRANT_JSON",
            serde_json::to_string(grant).expect("grant JSON"),
        )
        .env("WP5B4C2C4_UNCERTAIN_READY", ready)
        .env("WP5B4C2C4_UNCERTAIN_RESULT", result)
        .env("WP5B4C2C4_UNCERTAIN_OPERATION", operation_id);
    command.spawn_bounded().expect("uncertain child")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn run_pair_lock_uncertain_witness(case_id: &str, reverse_key_construction: bool) {
    let fixture = fixture(case_id);
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, case_id);
    let admission_ready = fixture.root.join(format!("{case_id}-admission-ready"));
    let admission_release = fixture.root.join(format!("{case_id}-admission-release"));
    let admission_result = fixture
        .root
        .join(format!("{case_id}-admission-result.json"));
    let mut admission_child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        &format!("activation-{case_id}"),
        &format!("probe-{case_id}"),
        &admission_result,
        Some((
            "AFTER_PAIR_LOCKS_BEFORE_VERIFY",
            &admission_ready,
            &admission_release,
        )),
        reverse_key_construction,
    );
    wait_for_ready(&admission_ready, &mut admission_child);
    let before = capture_independent_snapshot(&fixture, &target);
    let uncertain_ready = fixture.root.join(format!("{case_id}-uncertain-ready"));
    let uncertain_result = fixture
        .root
        .join(format!("{case_id}-uncertain-result.json"));
    let uncertain_operation = format!("uncertain-{case_id}");
    let mut uncertain_child = spawn_uncertain_child(
        &fixture,
        &grant,
        &uncertain_ready,
        &uncertain_result,
        &uncertain_operation,
    );
    wait_for_ready(&uncertain_ready, &mut uncertain_child);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        uncertain_child
            .try_wait()
            .expect("uncertain child status")
            .is_none(),
        "{case_id}: compliant source transition completed while pair lock was held"
    );
    assert!(
        !uncertain_result.exists(),
        "{case_id}: uncertain result appeared while locked"
    );
    let held = capture_independent_snapshot(&fixture, &target);
    assert_eq!(held.source_registry, before.source_registry);
    assert_eq!(held.destination_registry, before.destination_registry);
    fs::write(&admission_release, b"release").expect("release admission child");
    let admission_output = admission_child
        .wait_with_output()
        .expect("admission pair-lock child output");
    assert!(
        admission_output.status.success(),
        "{case_id}: admission child failed"
    );
    let admission_value = child_result(&admission_result);
    assert_eq!(
        admission_value["ok"], true,
        "{case_id}: admission did not win"
    );
    // Once the pair locks are released the source child may be committing.
    // Reap it normally before taking the read-only witness; a kill here can
    // leave a hot journal, turning a lock test into an unintended crash test.
    let uncertain_output = uncertain_child
        .wait_with_output()
        .expect("uncertain child output");
    assert!(
        uncertain_output.status.success(),
        "{case_id}: source child failed: {}",
        String::from_utf8_lossy(&uncertain_output.stderr)
    );
    let uncertain_value = child_result(&uncertain_result);
    assert_eq!(
        uncertain_value,
        json!({"ok": true, "operation_id": uncertain_operation, "phase": "TransferUncertain"}),
        "{case_id}: source transition did not commit after lock release"
    );
    let after = capture_independent_snapshot(&fixture, &target);
    assert!(
        operation_rows(&after.source_registry).iter().any(|row| {
            row["operation_id"] == uncertain_operation && row["phase"] == "TRANSFER_UNCERTAIN"
        }),
        "{case_id}: read-only witness has no committed source transition"
    );
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    let source_after = fixture
        .source_registry
        .read_control()
        .expect("source after");
    assert_eq!(
        source_after.state,
        realworld::AuthorityState::TransferUncertain
    );
    assert_eq!(source_after.destination_state, DestinationState::Empty);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination after")
            .destination_state,
        DestinationState::Staged
    );
    write_oracle_evidence(
        case_id,
        json!({
            "oracle": case_id,
            "reverse_key_construction": reverse_key_construction,
            "read_only_select_while_locked": snapshot_value(&held),
            "before": snapshot_value(&before),
            "after": snapshot_value(&after),
            "admission_child": admission_value,
            "uncertain_child_killed_while_blocked": false,
            "uncertain_child_exit_success": uncertain_output.status.success(),
            "postcommit_transition_behavior": "COMMITTED_AFTER_LOCK_RELEASE",
            "uncertain_child_result_after_release": uncertain_value,
        }),
    );
}

#[test]
fn admission_api_surface_is_defined_before_fixture_matrix() {
    let _report_type: Option<ManagedActivationAdmissionReport> = None;
}

#[test]
fn a01_valid_verified_stage_to_one_pending() {
    let fixture = fixture("a01");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a01");
    let before = capture_independent_snapshot(&fixture, &target);
    let report = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a01",
        "probe-a01",
    )
    .expect("admission");
    let after = capture_independent_snapshot(&fixture, &target);
    let evidence = assert_pending_payload_witness(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a01",
        "probe-a01",
        &report,
        &before,
        &after,
    );
    write_oracle_evidence("a01", evidence);
    assert_eq!(report.destination_state, "STAGED");
    assert_eq!(report.writer_ownership, "NOT_GRANTED");
    assert_eq!(report.activation_operation_id, "activation-a01");
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination after admission")
            .destination_state,
        DestinationState::Staged
    );
    assert_eq!(
        fixture
            .destination_registry
            .read_operation("activation-a01")
            .expect("pending readback")
            .expect("pending operation")
            .phase,
        realworld::TransferPhase::ActivationPending
    );
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source after admission")
            .state,
        realworld::AuthorityState::Sealed
    );
}

#[test]
fn a02_raw_staged_unverified_rejected() {
    let fixture = fixture("a02");
    let grant = grant(&fixture);
    let target = fixture.target_parent.join("a02-target");
    let prepare_id = "prepare-a02";
    let stage_id = "stage-a02-raw";
    prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        prepare_id,
        &target,
    )
    .expect("prepare");
    raw_stage(&fixture, &grant, stage_id);
    let revision = fixture
        .destination_registry
        .read_control()
        .expect("destination before rejection")
        .revision;
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        prepare_id,
        stage_id,
        "activation-a02",
        "probe-a02",
    )
    .expect_err("raw stage must not admit");
    assert!(matches!(
        error.code(),
        "STAGED_PROOF_INVALID" | "STAGE_BINDING_CONFLICT"
    ));
    assert_eq!(pending_count(&fixture.destination_registry), 0);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination after rejection")
            .revision,
        revision
    );
}

#[test]
fn a03_wrong_grant_offer_nonce_and_source_identity_fail_closed() {
    {
        let fixture = fixture("a03-offer");
        let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a03-offer");
        let mut wrong = grant.clone();
        wrong.offer.offer_nonce = "wrong-offer-nonce".to_owned();
        let error = call_admit(
            &fixture,
            &wrong,
            &target,
            &prepare_id,
            &stage_id,
            "activation-a03-offer",
            "probe-a03-offer",
        )
        .expect_err("wrong offer must fail");
        assert_eq!(error.code(), "REGISTRY_STATE");
        assert_eq!(pending_count(&fixture.destination_registry), 0);
    }
    {
        let fixture = fixture("a03-source");
        let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a03-source");
        let mut wrong = grant.clone();
        wrong.binding.source_instance_id = "wrong-source".to_owned();
        let error = call_admit(
            &fixture,
            &wrong,
            &target,
            &prepare_id,
            &stage_id,
            "activation-a03-source",
            "probe-a03-source",
        )
        .expect_err("wrong source identity must fail");
        assert_eq!(error.code(), "TRANSFER_MISMATCH");
        assert_eq!(pending_count(&fixture.destination_registry), 0);
    }
}

#[test]
fn a04_tampered_stage_tree_is_rejected_without_pending() {
    let fixture = fixture("a04");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a04");
    let stage_receipt = target.join("stage_receipt.json");
    let mut bytes = fs::read(&stage_receipt).expect("stage receipt");
    bytes.extend_from_slice(b"tampered");
    fs::write(stage_receipt, bytes).expect("tamper stage receipt");
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a04",
        "probe-a04",
    )
    .expect_err("tampered stage must fail");
    assert_eq!(error.code(), "STAGED_PROOF_INVALID");
    assert_eq!(pending_count(&fixture.destination_registry), 0);
}

#[test]
fn a03_independent_grant_generation_binding_seal_and_nonce_matrix() {
    for (case_id, mutation) in [
        ("a03-stale-generation", "stale_generation"),
        ("a03-wrong-binding", "wrong_binding"),
        ("a03-wrong-typed-seal", "wrong_typed_seal"),
        ("a03-wrong-nonce", "wrong_nonce"),
    ] {
        let fixture = fixture(case_id);
        let (mut grant, target, prepare_id, stage_id) = staged_fixture(&fixture, case_id);
        match mutation {
            "stale_generation" => grant.binding.source_generation += 1,
            "wrong_binding" => grant.binding.transfer_id = "wrong-a03-binding".to_owned(),
            "wrong_typed_seal" => {
                grant.source_seal_receipt.bundle_digest = sha256_text(b"wrong-typed-seal")
            }
            "wrong_nonce" => grant.offer.offer_nonce = "wrong-a03-nonce".to_owned(),
            _ => unreachable!(),
        }
        let before = capture_independent_snapshot(&fixture, &target);
        let error = call_admit(
            &fixture,
            &grant,
            &target,
            &prepare_id,
            &stage_id,
            &format!("activation-{case_id}"),
            &format!("probe-{case_id}"),
        )
        .expect_err("A03 mutation must fail closed");
        let after = capture_independent_snapshot(&fixture, &target);
        assert_negative_witness(
            case_id,
            &fixture,
            &before,
            &after,
            error.code(),
            &[
                "REGISTRY_STATE",
                "TRANSFER_MISMATCH",
                "STALE_EPOCH",
                "INVALID_SCHEMA",
            ],
        );
    }
}

#[test]
fn r03_public_and_admission_source_proof_matrix_is_independently_recreated() {
    for (case_id, mutation) in [
        ("r03-candidate-file-family", "candidate_file_family"),
        ("r03-producer-revision-drift", "producer_revision_drift"),
        ("r03-source-seal-receipt", "source_seal_receipt"),
        ("r03-grant-offer-nonce", "grant_offer_nonce"),
        ("r03-source-uncertain", "source_uncertain"),
    ] {
        r03_public_and_admission_negative_case(case_id, mutation);
    }
}

#[test]
fn a05_raw_parent_path_is_rejected_before_lock() {
    let fixture = fixture("a05");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a05");
    let alias = target
        .parent()
        .expect("target parent")
        .join("..")
        .join(target.file_name().expect("target name"));
    let error = call_admit(
        &fixture,
        &grant,
        &alias,
        &prepare_id,
        &stage_id,
        "activation-a05",
        "probe-a05",
    )
    .expect_err("raw parent path must fail");
    assert_eq!(error.code(), "STAGED_PROOF_INVALID");
    assert_eq!(pending_count(&fixture.destination_registry), 0);
}

#[test]
fn a05_scope_and_alias_matrix_rejects_without_registry_mutation() {
    let fixture = fixture("a05-scope-matrix");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a05-scope-matrix");

    let before_same = capture_independent_snapshot(&fixture, &target);
    let same_key_error = call_admit_with_registries(
        &fixture,
        &fixture.source_registry,
        &fixture.source_registry,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a05-same-key",
        "probe-a05-same-key",
    )
    .expect_err("same source and destination key must reject");
    let after_same = capture_independent_snapshot(&fixture, &target);
    assert_eq!(same_key_error.code(), "UNSUPPORTED_AUTHORITY_SCOPE");
    assert_eq!(after_same, before_same);
    write_oracle_evidence(
        "a05-same-key",
        json!({"result": "REJECTED_WITHOUT_MUTATION", "code": same_key_error.code(), "before": snapshot_value(&before_same), "after": snapshot_value(&after_same)}),
    );

    let distinct_root = fixture.root.join("a05-distinct-authority");
    let distinct_key = AuthorityKey::new(
        fixture.destination_registry.key().device_instance_id(),
        fixture.destination_registry.key().world_id(),
        fixture.destination_registry.key().branch_id(),
    )
    .expect("distinct-root destination key");
    let distinct_registry = AuthorityRegistry::initialize_destination(
        &distinct_root,
        distinct_key,
        DestinationBootstrap::default(),
    )
    .expect("distinct-root destination");
    let distinct_before = read_only_registry_witness(&distinct_registry);
    let distinct_error = call_admit_with_registries(
        &fixture,
        &fixture.source_registry,
        &distinct_registry,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a05-distinct-root",
        "probe-a05-distinct-root",
    )
    .expect_err("distinct canonical roots must reject");
    let distinct_after = read_only_registry_witness(&distinct_registry);
    assert_eq!(distinct_error.code(), "UNSUPPORTED_AUTHORITY_SCOPE");
    assert_eq!(distinct_after, distinct_before);
    write_oracle_evidence(
        "a05-distinct-root",
        json!({"result": "REJECTED_WITHOUT_MUTATION", "code": distinct_error.code(), "before": {"logical": distinct_before.logical, "files": file_witness_value(&distinct_before.files)}, "after": {"logical": distinct_after.logical, "files": file_witness_value(&distinct_after.files)}}),
    );

    let symlink_root = fixture.root.join("a05-authority-symlink");
    match create_dir_symlink(fixture.source_registry.root(), &symlink_root) {
        Ok(()) => {
            let symlink_key = AuthorityKey::new(
                fixture.destination_registry.key().device_instance_id(),
                fixture.destination_registry.key().world_id(),
                fixture.destination_registry.key().branch_id(),
            )
            .expect("symlink destination key");
            match AuthorityRegistry::open_existing(&symlink_root, symlink_key) {
                Ok(symlink_registry) => {
                    let before = capture_independent_snapshot(&fixture, &target);
                    let error = call_admit_with_registries(
                        &fixture,
                        &fixture.source_registry,
                        &symlink_registry,
                        &grant,
                        &target,
                        &prepare_id,
                        &stage_id,
                        "activation-a05-symlink-root",
                        "probe-a05-symlink-root",
                    )
                    .expect_err("symlink authority root must reject");
                    let after = capture_independent_snapshot(&fixture, &target);
                    assert_eq!(error.code(), "UNSUPPORTED_AUTHORITY_SCOPE");
                    assert_eq!(after, before);
                    write_oracle_evidence(
                        "a05-symlink-root",
                        json!({"result": "REJECTED_WITHOUT_MUTATION", "code": error.code(), "before": snapshot_value(&before), "after": snapshot_value(&after)}),
                    );
                }
                Err(error) => write_oracle_evidence(
                    "a05-symlink-root",
                    json!({"status": "NOT_RUN", "reason": format!("open_existing unsupported: {error:?}")}),
                ),
            }
        }
        Err(error) => write_oracle_evidence(
            "a05-symlink-root",
            json!({"status": "NOT_RUN", "reason": format!("symlink unsupported: {error}")}),
        ),
    }

    let target_alias = fixture.target_parent.join("a05-target-alias");
    match create_dir_symlink(&target, &target_alias) {
        Ok(()) => {
            let before = capture_independent_snapshot(&fixture, &target);
            let error = call_admit(
                &fixture,
                &grant,
                &target_alias,
                &prepare_id,
                &stage_id,
                "activation-a05-target-alias",
                "probe-a05-target-alias",
            )
            .expect_err("symlink target alias must reject");
            let after = capture_independent_snapshot(&fixture, &target);
            assert_eq!(error.code(), "STAGED_PROOF_INVALID");
            assert_eq!(after, before);
            write_oracle_evidence(
                "a05-target-alias",
                json!({"result": "REJECTED_WITHOUT_MUTATION", "code": error.code(), "before": snapshot_value(&before), "after": snapshot_value(&after)}),
            );
        }
        Err(error) => write_oracle_evidence(
            "a05-target-alias",
            json!({"status": "NOT_RUN", "reason": format!("symlink unsupported: {error}")}),
        ),
    }
}

fn run_a04_material_mutation_case(case_id: &str, mutation: &str) {
    let fixture = fixture(case_id);
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, case_id);
    let (stage_db, external_registry) = stage_artifacts(&target);
    let mutation_path = match mutation {
        "stage_db_bytes" => {
            let mut bytes = fs::read(&stage_db).expect("stage db bytes");
            bytes.extend_from_slice(b"a04-stage-db-tamper");
            fs::write(&stage_db, bytes).expect("stage db tamper");
            stage_db.clone()
        }
        "external_registry_bytes" => {
            let Some(external_registry) = external_registry else {
                write_oracle_evidence(
                    case_id,
                    json!({
                        "oracle": "A04",
                        "subcase": mutation,
                        "status": "NOT_RUN",
                        "reason": "fixture has no optional external registry SQLite",
                    }),
                );
                return;
            };
            let mut bytes = fs::read(&external_registry).expect("external registry bytes");
            bytes.extend_from_slice(b"a04-external-registry-tamper");
            fs::write(&external_registry, bytes).expect("external registry tamper");
            external_registry
        }
        "unrecognized_sibling" => {
            let path = target.join("a04-unrecognized-sibling");
            fs::write(&path, b"unrecognized").expect("unrecognized sibling");
            path
        }
        "stage_wal" => {
            let path = PathBuf::from(format!("{}-wal", stage_db.display()));
            fs::write(&path, b"a04-wal").expect("stage wal sidecar");
            path
        }
        "stage_shm" => {
            let path = PathBuf::from(format!("{}-shm", stage_db.display()));
            fs::write(&path, b"a04-shm").expect("stage shm sidecar");
            path
        }
        "symlinked_entry" => {
            let path = target.join("a04-stage-alias.sqlite");
            if let Err(error) = create_file_symlink(&stage_db, &path) {
                write_oracle_evidence(
                    case_id,
                    json!({
                        "oracle": "A04",
                        "subcase": mutation,
                        "status": "NOT_RUN",
                        "reason": format!("symlink unsupported: {error}"),
                    }),
                );
                return;
            }
            path
        }
        _ => panic!("unknown A04 mutation {mutation}"),
    };
    let before = capture_independent_snapshot(&fixture, &target);
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        &format!("activation-{case_id}"),
        &format!("probe-{case_id}"),
    )
    .expect_err("A04 material mutation must fail closed");
    let after = capture_independent_snapshot(&fixture, &target);
    assert_negative_witness(
        case_id,
        &fixture,
        &before,
        &after,
        error.code(),
        &[
            "STAGED_PROOF_INVALID",
            "TRANSFER_MISMATCH",
            "STALE_REVISION",
            "INPUT_UNAVAILABLE",
            "CORRUPT_STATE",
            "UNDECLARED_ENTRY",
            "DIGEST_MISMATCH",
        ],
    );
    write_oracle_evidence(
        &format!("{case_id}-mutation"),
        json!({
            "mutation_path": mutation_path.to_string_lossy(),
            "mutation": mutation,
        }),
    );
}

#[test]
fn a04_independent_stage_material_matrix_is_rejected_without_mutation() {
    for (case_id, mutation) in [
        ("a04-stage-db", "stage_db_bytes"),
        ("a04-external-registry", "external_registry_bytes"),
        ("a04-extra-sibling", "unrecognized_sibling"),
        ("a04-wal", "stage_wal"),
        ("a04-shm", "stage_shm"),
        ("a04-symlink-entry", "symlinked_entry"),
    ] {
        run_a04_material_mutation_case(case_id, mutation);
    }
}

#[test]
fn a04_public_c2c3_stage_wal_is_rejected_without_material_mutation() {
    let case_id = "a04-c2c3-wal-public";
    let fixture = fixture(case_id);
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, case_id);
    let (stage_db, _) = stage_artifacts(&target);
    fs::write(
        PathBuf::from(format!("{}-wal", stage_db.display())),
        b"a04-wal",
    )
    .expect("stage wal sidecar");
    let before = capture_independent_snapshot(&fixture, &target);
    let error = verify_managed_destination_staged(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_id,
        &target,
        &stage_id,
    )
    .expect_err("public C2C3 malformed WAL must fail closed");
    let after = capture_independent_snapshot(&fixture, &target);
    let error_code = error.code().to_owned();
    assert_eq!(error_code, "STAGED_PROOF_INVALID");
    assert_negative_witness(
        case_id,
        &fixture,
        &before,
        &after,
        &error_code,
        &["STAGED_PROOF_INVALID"],
    );
    assert_eq!(
        after.target_control, before.target_control,
        "{case_id}: target control changed"
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn a04_before_pair_lock_toctou_material_change_is_rejected() {
    let fixture = fixture("a04-before-lock-toctou");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a04-before-lock-toctou");
    let (stage_db, _) = stage_artifacts(&target);
    let ready = fixture.root.join("a04-before-lock-ready");
    let release = fixture.root.join("a04-before-lock-release");
    let result_path = fixture.root.join("a04-before-lock-result.json");
    let mut child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a04-before-lock-toctou",
        "probe-a04-before-lock-toctou",
        &result_path,
        Some(("BEFORE_PAIR_LOCKS", &ready, &release)),
        false,
    );
    wait_for_ready(&ready, &mut child);
    let mut bytes = fs::read(&stage_db).expect("stage db bytes");
    bytes.extend_from_slice(b"a04-before-lock-toc-tou");
    fs::write(&stage_db, bytes).expect("before-lock stage tamper");
    let before = capture_independent_snapshot(&fixture, &target);
    fs::write(&release, b"release").expect("release before-lock child");
    let output = child.wait_with_output().expect("before-lock child output");
    assert!(output.status.success(), "before-lock child failed");
    let result = child_result(&result_path);
    assert_eq!(result["ok"], false);
    let error_code = result["code"].as_str().expect("child error code");
    let after = capture_independent_snapshot(&fixture, &target);
    assert_negative_witness(
        "a04-before-lock-toctou",
        &fixture,
        &before,
        &after,
        error_code,
        &[
            "STAGED_PROOF_INVALID",
            "TRANSFER_MISMATCH",
            "STALE_REVISION",
            "INPUT_UNAVAILABLE",
            "CORRUPT_STATE",
            "UNDECLARED_ENTRY",
            "DIGEST_MISMATCH",
        ],
    );
    write_oracle_evidence(
        "a04-before-lock-toctou-child",
        json!({
            "child_result": result,
            "stdout_bytes": output.stdout.len(),
            "stderr_bytes": output.stderr.len(),
        }),
    );
}

#[test]
fn a06_same_id_retry_is_closed_without_second_pending() {
    let fixture = fixture("a06");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a06");
    let activation_id = "activation-a06";
    let probe_id = "probe-a06";
    call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        activation_id,
        probe_id,
    )
    .expect("first admission");
    let revision = fixture
        .destination_registry
        .read_control()
        .expect("destination after first admission")
        .revision;
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        activation_id,
        probe_id,
    )
    .expect_err("same pending operation must not be idempotent success");
    assert_eq!(error.code(), "REGISTRY_STATE");
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(operation_count(&fixture.destination_registry), 3);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination after retry")
            .revision,
        revision
    );
}

#[test]
fn a09_overlapping_operation_id_is_invalid_schema() {
    let fixture = fixture("a09");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a09");
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        &stage_id,
        "probe-a09",
    )
    .expect_err("stage operation reuse must be rejected");
    assert_eq!(error.code(), "INVALID_SCHEMA");
    assert_eq!(pending_count(&fixture.destination_registry), 0);
}

#[test]
fn a09_persisted_destination_offer_id_reuse_is_immutable_failure() {
    let fixture = fixture("a09-persisted-offer-id");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a09-persisted-offer-id");
    let before = capture_independent_snapshot(&fixture, &target);
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "destination-offer-wp5b4c2c4",
        "probe-a09-persisted-offer-id",
    )
    .expect_err("persisted destination offer id reuse must fail");
    let after = capture_independent_snapshot(&fixture, &target);
    assert_eq!(error.code(), "IDEMPOTENCY_MISMATCH");
    assert_negative_witness(
        "a09-persisted-offer-id",
        &fixture,
        &before,
        &after,
        error.code(),
        &["IDEMPOTENCY_MISMATCH", "INVALID_SCHEMA"],
    );
}

#[test]
fn a10_source_uncertain_is_rejected_before_pending() {
    let fixture = fixture("a10");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a10");
    let control = fixture
        .source_registry
        .read_control()
        .expect("source control");
    fixture
        .source_registry
        .mark_transfer_uncertain(
            &TransitionRequest::new_with_binding(
                "uncertain-a10",
                control.writer_generation,
                control.revision,
                grant.binding.clone(),
                json!({}),
            )
            .expect("uncertain request"),
        )
        .expect("mark source uncertain");
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a10",
        "probe-a10",
    )
    .expect_err("uncertain source must fail closed");
    assert_eq!(error.code(), "TRANSFER_UNCERTAIN");
    assert_eq!(pending_count(&fixture.destination_registry), 0);
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn a10_pair_lock_blocks_compliant_source_transition() {
    run_pair_lock_uncertain_witness("a10-pair-lock", false);
}

#[test]
fn a11_later_stage_replacement_does_not_grant_writer() {
    let fixture = fixture("a11");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a11");
    call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a11",
        "probe-a11",
    )
    .expect("admission");
    let stage_receipt = target.join("stage_receipt.json");
    let mut bytes = fs::read(&stage_receipt).expect("stage receipt");
    bytes.extend_from_slice(b"replacement");
    fs::write(stage_receipt, bytes).expect("replace stage material");
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control")
            .destination_state,
        DestinationState::Staged
    );
}

#[test]
fn a12_legacy_activation_methods_remain_hard_denials() {
    let fixture = fixture("a12");
    let request = TransitionRequest::new("legacy-a12", 1, 0, json!({})).expect("request");
    assert_eq!(
        fixture
            .destination_registry
            .record_activation_pending(&request)
            .expect_err("legacy pending")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        fixture
            .destination_registry
            .transition_destination_from_probe(&request, DestinationState::Staged, None, None)
            .expect_err("legacy probe transition")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    let receipt = ActivationReceipt::new(
        "transfer-a12",
        "activation-a12",
        "source-a12",
        "target-a12",
        "branch-a12",
        "nonce-a12",
        1,
        1,
        1,
        "probe-a12",
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    )
    .expect("receipt");
    assert_eq!(
        fixture
            .source_registry
            .release_source(&request, receipt)
            .expect_err("legacy release")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
}

#[test]
fn a13_real_pair_lock_reserved_verifier_is_used_by_admission() {
    let fixture = fixture("a13");
    let report = admit_fixture(&fixture, "a13");
    assert_eq!(report.destination_state, "STAGED");
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(operation_count(&fixture.destination_registry), 3);
}

#[test]
fn r01_public_and_reserved_stage_reports_have_equal_fields() {
    let fixture = fixture("r01");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "r01");
    let before = capture_independent_snapshot(&fixture, &target);
    let public_report = realworld::bundle_import::verify_managed_destination_staged(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_id,
        &target,
        &stage_id,
    )
    .expect("public C2C3 proof");
    let after_public = capture_independent_snapshot(&fixture, &target);
    assert_eq!(after_public, before, "public proof must be read-only");
    let admission = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-r01",
        "probe-r01",
    )
    .expect("reserved admission");
    let after_admission = capture_independent_snapshot(&fixture, &target);
    let admission_evidence = assert_pending_payload_witness(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-r01",
        "probe-r01",
        &admission,
        &before,
        &after_admission,
    );
    assert_eq!(
        admission.stage_operation_id,
        public_report.stage_operation_id
    );
    assert_eq!(admission.stage_operation_id, stage_id);
    assert_eq!(
        admission.stage_operation_id,
        public_report.stage_operation_id
    );
    assert_eq!(admission.transfer_id, public_report.transfer_id);
    assert_eq!(
        admission.stage_request_digest,
        public_report.stage_request_digest
    );
    assert_eq!(admission.stage_tree_sha256, public_report.stage_tree_sha256);
    assert_eq!(public_report.prepare_operation_id, prepare_id);
    assert_eq!(public_report.destination_stage, admission.destination_state);
    assert_eq!(public_report.writer_ownership, admission.writer_ownership);
    assert_eq!(
        admission.pending_revision,
        public_report.destination_revision + 1
    );
    assert_eq!(
        admission.stage_request_digest,
        public_report.stage_request_digest
    );
    assert_eq!(admission.stage_tree_sha256, public_report.stage_tree_sha256);
    assert_eq!(admission.writer_ownership, "NOT_GRANTED");
    write_oracle_evidence(
        "r01",
        json!({
            "oracle": "R01",
            "public_report": {
                "stage_operation_id": public_report.stage_operation_id,
                "prepare_operation_id": public_report.prepare_operation_id,
                "transfer_id": public_report.transfer_id,
                "destination_revision": public_report.destination_revision,
                "stage_request_digest": public_report.stage_request_digest,
                "stage_tree_sha256": public_report.stage_tree_sha256,
                "destination_stage": public_report.destination_stage,
                "writer_ownership": public_report.writer_ownership,
            },
            "admission_evidence": admission_evidence,
        }),
    );
}

#[test]
fn r02_public_grant_verifier_still_uses_legacy_recovery_path() {
    let fixture = fixture("r02");
    let grant = grant(&fixture);
    assert_eq!(grant.phase, realworld::TransferPhase::SourceSealed);
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("control")
            .state,
        realworld::AuthorityState::Sealed
    );
}

#[test]
fn r03_invalid_source_proof_is_rejected_without_pending() {
    let fixture = fixture("r03");
    let (mut grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "r03");
    grant.source_seal_receipt.bundle_digest =
        "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".to_owned();
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-r03",
        "probe-r03",
    )
    .expect_err("invalid source proof");
    assert!(matches!(
        error.code(),
        "TRANSFER_MISMATCH" | "REGISTRY_STATE"
    ));
    assert_eq!(pending_count(&fixture.destination_registry), 0);
}

#[test]
fn r04_reserved_path_completes_under_actual_pair_reservations() {
    let fixture = fixture("r04");
    let report = admit_fixture(&fixture, "r04");
    assert_eq!(report.writer_ownership, "NOT_GRANTED");
    assert_eq!(pending_count(&fixture.destination_registry), 1);
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn r04_read_only_select_and_static_reserved_call_path_witness() {
    let fixture = fixture("r04-read-only");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "r04-read-only");
    let ready = fixture.root.join("r04-read-only-ready");
    let release = fixture.root.join("r04-read-only-release");
    let result_path = fixture.root.join("r04-read-only-result.json");
    let mut child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-r04-read-only",
        "probe-r04-read-only",
        &result_path,
        Some(("AFTER_PAIR_LOCKS_BEFORE_VERIFY", &ready, &release)),
        false,
    );
    wait_for_ready(&ready, &mut child);
    let held_source = read_only_registry_witness(&fixture.source_registry);
    let held_destination = read_only_registry_witness(&fixture.destination_registry);
    assert_eq!(held_source.logical["control"]["source_state"], "SEALED");
    assert_eq!(held_source.logical["control"]["destination_state"], "EMPTY");
    assert_eq!(
        held_destination.logical["control"]["source_state"],
        "INACTIVE"
    );
    assert_eq!(
        held_destination.logical["control"]["destination_state"],
        "STAGED"
    );
    assert_eq!(operation_rows(&held_destination).len(), 2);
    let bundle_source = include_str!("../src/migration/export.rs");
    let reserved_start = bundle_source
        .find("pub(crate) fn issue_managed_transfer_grant_verified_reserved_source")
        .expect("reserved source function");
    let reserved_tail = &bundle_source[reserved_start..];
    let reserved_end = reserved_tail
        .find("fn issue_managed_transfer_grant_verified_core")
        .expect("reserved source function end");
    let reserved_body = &reserved_tail[..reserved_end];
    assert!(!reserved_body.contains("acquire_recovery_fence"));
    assert!(!reserved_body.contains("BEGIN IMMEDIATE"));
    assert!(!reserved_body.contains("Connection::open"));
    fs::write(&release, b"release").expect("release read-only child");
    let output = child.wait_with_output().expect("read-only child output");
    assert!(output.status.success());
    let result = child_result(&result_path);
    assert_eq!(result["ok"], true);
    let after = capture_independent_snapshot(&fixture, &target);
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    write_oracle_evidence(
        "r04-read-only",
        json!({
            "oracle": "R04",
            "held_read_only_source": {"logical": held_source.logical, "files": file_witness_value(&held_source.files)},
            "held_read_only_destination": {"logical": held_destination.logical, "files": file_witness_value(&held_destination.files)},
            "child_result": result,
            "after": snapshot_value(&after),
            "static_reserved_body_checks": {
                "no_recovery_fence": true,
                "no_second_begin_immediate": true,
                "no_connection_open": true,
            },
        }),
    );
}

#[test]
fn a07_different_id_race_has_one_pending_winner() {
    let fixture = fixture("a07");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a07");
    let first_result_path = fixture.root.join("a07-first.json");
    let second_result_path = fixture.root.join("a07-second.json");
    let first = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a07-first",
        "probe-a07-first",
        &first_result_path,
        None,
        false,
    );
    let second = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a07-second",
        "probe-a07-second",
        &second_result_path,
        None,
        false,
    );
    let first_output = first.wait_with_output().expect("first race child");
    let second_output = second.wait_with_output().expect("second race child");
    assert!(first_output.status.success(), "first child failed");
    assert!(second_output.status.success(), "second child failed");
    let first_result = child_result(&first_result_path);
    let second_result = child_result(&second_result_path);
    let results = [first_result, second_result];
    println!(
        "A07_RACE_RESULTS {}",
        serde_json::to_string(&results).expect("race results JSON")
    );
    assert_eq!(
        results.iter().filter(|result| result["ok"] == true).count(),
        1
    );
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(operation_count(&fixture.destination_registry), 3);
    assert!(results.iter().any(|result| {
        matches!(
            result["code"].as_str(),
            Some("REGISTRY_STATE") | Some("WRITER_CONFLICT") | Some("REGISTRY_BUSY")
        )
    }));
}

#[test]
fn a08_same_id_race_has_one_pending_and_no_fake_retry() {
    let fixture = fixture("a08");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a08");
    let first_result_path = fixture.root.join("a08-first.json");
    let second_result_path = fixture.root.join("a08-second.json");
    let first = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a08",
        "probe-a08",
        &first_result_path,
        None,
        false,
    );
    let second = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a08",
        "probe-a08",
        &second_result_path,
        None,
        false,
    );
    let first_output = first.wait_with_output().expect("first same-id child");
    let second_output = second.wait_with_output().expect("second same-id child");
    assert!(first_output.status.success());
    assert!(second_output.status.success());
    let first_result = child_result(&first_result_path);
    let second_result = child_result(&second_result_path);
    let results = [first_result, second_result];
    println!(
        "A08_RACE_RESULTS {}",
        serde_json::to_string(&results).expect("race results JSON")
    );
    assert_eq!(
        results.iter().filter(|result| result["ok"] == true).count(),
        1
    );
    assert!(
        results
            .iter()
            .any(|result| result["code"] == "REGISTRY_STATE")
    );
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(operation_count(&fixture.destination_registry), 3);
}

#[test]
fn a14_reversed_key_construction_keeps_one_ordered_winner() {
    let fixture = fixture("a14");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a14");
    let first_result_path = fixture.root.join("a14-first.json");
    let second_result_path = fixture.root.join("a14-second.json");
    let first = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a14-first",
        "probe-a14-first",
        &first_result_path,
        None,
        true,
    );
    let second = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a14-second",
        "probe-a14-second",
        &second_result_path,
        None,
        false,
    );
    let first_output = first.wait_with_output().expect("first reversed child");
    let second_output = second.wait_with_output().expect("second reversed child");
    assert!(first_output.status.success());
    assert!(second_output.status.success());
    let first_result = child_result(&first_result_path);
    let second_result = child_result(&second_result_path);
    let results = [first_result, second_result];
    assert_eq!(
        results.iter().filter(|result| result["ok"] == true).count(),
        1
    );
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(operation_count(&fixture.destination_registry), 3);
}

#[test]
fn r05_competing_admission_keeps_pending_only_and_never_writer() {
    let fixture = fixture("r05");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "r05");
    let before_source = fixture
        .source_registry
        .read_control()
        .expect("source before");
    let before_destination = fixture
        .destination_registry
        .read_control()
        .expect("destination before");
    let result_path = fixture.root.join("r05-child.json");
    let child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-r05",
        "probe-r05",
        &result_path,
        None,
        true,
    );
    let output = child.wait_with_output().expect("r05 child");
    assert!(output.status.success());
    let result = child_result(&result_path);
    assert_eq!(result["ok"], true);
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source after")
            .state,
        before_source.state
    );
    let destination_after = fixture
        .destination_registry
        .read_control()
        .expect("destination after");
    assert_eq!(destination_after.state, before_destination.state);
    assert_eq!(
        destination_after.destination_state,
        before_destination.destination_state
    );
    assert_eq!(
        destination_after.writer_generation,
        before_destination.writer_generation
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn r05_reversed_pair_lock_blocks_compliant_source_transition() {
    run_pair_lock_uncertain_witness("r05-reversed-pair-lock", true);
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn a15_after_insert_real_kill_rolls_back_pending() {
    let fixture = fixture("a15");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a15");
    let ready = fixture.root.join("a15-ready");
    let release = fixture.root.join("a15-release");
    let result_path = fixture.root.join("a15-result.json");
    let mut child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a15",
        "probe-a15",
        &result_path,
        Some(("AFTER_DESTINATION_INSERT_BEFORE_COMMIT", &ready, &release)),
        false,
    );
    wait_for_ready(&ready, &mut child);
    child.kill().expect("kill precommit child");
    let _output = child.wait_with_output().expect("precommit child output");
    assert_eq!(pending_count(&fixture.destination_registry), 0);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination after kill")
            .destination_state,
        DestinationState::Staged
    );
    call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a15",
        "probe-a15",
    )
    .expect("retry after precommit kill");
    assert_eq!(pending_count(&fixture.destination_registry), 1);
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn hot_registry_rollback_uses_the_actual_retry_without_a_preliminary_open() {
    let fixture = fixture("pager-spill");
    let (grant, target, prepare, stage) = staged_fixture(&fixture, "pager-spill");
    let ready = fixture.root.join("spill-ready");
    let release = fixture.root.join("spill-release");
    let result = fixture.root.join("spill-result");
    let before = fixture
        .destination_registry
        .read_control()
        .expect("staged destination");
    let mut child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare,
        &stage,
        "activation-spill",
        "probe-spill",
        &result,
        Some(("AFTER_PAGER_SPILL_BEFORE_COMMIT", &ready, &release)),
        false,
    );
    wait_for_ready(&ready, &mut child);
    child.kill().expect("interrupt uncommitted transaction");
    child.wait_with_output().expect("reap interrupted writer");
    let mut journal = fixture.destination_registry.path().as_os_str().to_owned();
    journal.push("-journal");
    let bytes = fs::read(&journal).expect("rollback journal retained");
    assert_eq!(
        &bytes[..8],
        &[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7],
        "pager must have synchronized the rollback header"
    );
    assert!(!result.exists());
    // No SQL read, pending_count or open_existing before the actual retry:
    // those would themselves let SQLite recover and hide an ingress defect.
    let report = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare,
        &stage,
        "activation-spill",
        "probe-spill",
    )
    .expect("recover and admit once");
    assert_eq!(report.pending_revision, before.revision + 1);
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination")
            .destination_state,
        DestinationState::Staged
    );
    assert!(
        fixture
            .source_registry
            .read_control()
            .expect("source")
            .state
            == realworld::AuthorityState::Sealed
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn a16_after_commit_real_kill_leaves_one_pending_and_retry_denies() {
    let fixture = fixture("a16");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a16");
    let ready = fixture.root.join("a16-ready");
    let release = fixture.root.join("a16-release");
    let result_path = fixture.root.join("a16-result.json");
    let mut child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a16",
        "probe-a16",
        &result_path,
        Some(("AFTER_DESTINATION_COMMIT_BEFORE_READBACK", &ready, &release)),
        false,
    );
    wait_for_ready(&ready, &mut child);
    child.kill().expect("kill postcommit child");
    let _output = child.wait_with_output().expect("postcommit child output");
    assert_eq!(pending_count(&fixture.destination_registry), 1);
    let error = call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a16",
        "probe-a16",
    )
    .expect_err("pending retry must fail closed");
    assert_eq!(error.code(), "REGISTRY_STATE");
    assert_eq!(pending_count(&fixture.destination_registry), 1);
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn a17_pre_lock_real_kill_leaves_no_pending_and_retry_allowed() {
    let fixture = fixture("a17");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a17");
    let ready = fixture.root.join("a17-ready");
    let release = fixture.root.join("a17-release");
    let result_path = fixture.root.join("a17-result.json");
    let mut child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a17",
        "probe-a17",
        &result_path,
        Some(("BEFORE_PAIR_LOCKS", &ready, &release)),
        false,
    );
    wait_for_ready(&ready, &mut child);
    child.kill().expect("kill prelock child");
    let _output = child.wait_with_output().expect("prelock child output");
    assert_eq!(pending_count(&fixture.destination_registry), 0);
    call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a17",
        "probe-a17",
    )
    .expect("retry after prelock kill");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn a18_locked_real_kill_leaves_no_pending_and_releases_locks() {
    let fixture = fixture("a18");
    let (grant, target, prepare_id, stage_id) = staged_fixture(&fixture, "a18");
    let ready = fixture.root.join("a18-ready");
    let release = fixture.root.join("a18-release");
    let result_path = fixture.root.join("a18-result.json");
    let mut child = spawn_admission_child(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a18",
        "probe-a18",
        &result_path,
        Some(("AFTER_PAIR_LOCKS_BEFORE_VERIFY", &ready, &release)),
        false,
    );
    wait_for_ready(&ready, &mut child);
    child.kill().expect("kill locked child");
    let _output = child.wait_with_output().expect("locked child output");
    assert_eq!(pending_count(&fixture.destination_registry), 0);
    call_admit(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        "activation-a18",
        "probe-a18",
    )
    .expect("retry after locked kill");
}
