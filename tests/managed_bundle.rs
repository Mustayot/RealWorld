use realworld::bundle::{ExportOptions, canonical_digest, export, export_managed_source};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    AuthorityState, DestinationBootstrap, DestinationOffer, MockScenario, Runtime, TransferBinding,
    TransferEvidence, TransferPhase, TransitionRequest,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn temporary_root(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2a-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(&root).expect("temporary root");
    root
}

struct FixtureRoot(PathBuf);

impl Drop for FixtureRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ManagedFixture {
    legacy_runtime: Option<Runtime>,
    _root: FixtureRoot,
    world: PathBuf,
    registry: AuthorityRegistry,
    operation_id: String,
}

fn export_options(source_db: &PathBuf, output_dir: &PathBuf) -> ExportOptions {
    ExportOptions {
        source_db: source_db.clone(),
        output_dir: output_dir.clone(),
        profile: "WORLD_DATA".into(),
        producer_revision: "0123456789abcdef0123456789abcdef01234567".into(),
    }
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn evidence_file_state(path: &Path) -> Value {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            let bytes = fs::read(path).expect("evidence file bytes");
            json!({
                "path": path.display().to_string(),
                "kind": "regular",
                "byte_length": bytes.len(),
                "sha256": digest_bytes(&bytes),
            })
        }
        Ok(metadata) if metadata.file_type().is_symlink() => json!({
            "path": path.display().to_string(),
            "kind": "symlink",
        }),
        Ok(_) => json!({
            "path": path.display().to_string(),
            "kind": "non_regular",
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({
            "path": path.display().to_string(),
            "kind": "missing",
        }),
        Err(error) => panic!("evidence file metadata: {error}"),
    }
}

fn evidence_file_family(path: &Path) -> Value {
    let paths = [
        path.to_path_buf(),
        PathBuf::from(format!("{}-wal", path.display())),
        PathBuf::from(format!("{}-shm", path.display())),
        PathBuf::from(format!("{}-journal", path.display())),
    ];
    Value::Array(paths.iter().map(|path| evidence_file_state(path)).collect())
}

fn evidence_source_snapshot(world: &Path, external_registry: &Path, authority: &Path) -> Value {
    json!({
        "world_file_family": evidence_file_family(world),
        "external_registry_file_family": evidence_file_family(external_registry),
        "authority_registry_file_family": evidence_file_family(authority),
    })
}

fn write_evidence_json(path: &Path, value: &Value) {
    fs::write(
        path,
        serde_json::to_vec_pretty(value).expect("evidence JSON"),
    )
    .expect("write evidence JSON");
}

fn managed_fixture(label: &str) -> ManagedFixture {
    managed_fixture_inner(label, false, true)
}

fn managed_fixture_with_legacy_handle(label: &str) -> ManagedFixture {
    managed_fixture_inner(label, true, true)
}

fn managed_fixture_unsealed(label: &str) -> ManagedFixture {
    managed_fixture_inner(label, false, false)
}

fn managed_fixture_inner(
    label: &str,
    keep_legacy_runtime: bool,
    seal_source: bool,
) -> ManagedFixture {
    let root = FixtureRoot(temporary_root(label));
    let world = root.0.join("world.sqlite");
    let runtime = Runtime::create_administration_scenario(&world, 17, MockScenario::default())
        .expect("world fixture");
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
    let legacy_runtime = if keep_legacy_runtime {
        Some(runtime)
    } else {
        drop(runtime);
        None
    };

    let key = AuthorityKey::new("device-wp5b4c2a", world_id, branch_id).expect("authority key");
    let registry = AuthorityRegistry::initialize_new_world(
        root.0.join("authority"),
        key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("source authority registry");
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

    let destination_key = AuthorityKey::new(
        "device-wp5b4c2a-target",
        key.world_id().to_owned(),
        key.branch_id().to_owned(),
    )
    .expect("destination key");
    let destination = AuthorityRegistry::initialize_destination(
        root.0.join("authority"),
        destination_key,
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let operation_id = "source-seal-wp5b4c2a".to_owned();
    let offer = DestinationOffer::new(
        "transfer-wp5b4c2a",
        key.device_instance_id(),
        "device-wp5b4c2a-target",
        "offer-wp5b4c2a",
        key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("destination offer");
    destination
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-wp5b4c2a", 1, 0, json!({}))
                .expect("destination offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("destination offer evidence"),
        )
        .expect("persist destination offer");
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
    .expect("source binding");
    let mut runtime = Runtime::open_managed(&world, registry.clone()).expect("managed open");
    registry
        .transition_source_with_offer(
            &TransitionRequest::new_with_binding(
                operation_id.clone(),
                control.writer_generation,
                control.revision,
                binding,
                json!({"reason":"wp5b4c2a test"}),
            )
            .expect("source sealing request")
            .with_evidence(TransferEvidence::DestinationOffer(offer))
            .expect("source sealing evidence"),
        )
        .expect("source ACTIVE -> SEALING");
    if seal_source {
        runtime
            .seal_pause_managed(&operation_id)
            .expect("managed seal pause");
    }
    drop(runtime);

    ManagedFixture {
        legacy_runtime,
        _root: root,
        world,
        registry,
        operation_id,
    }
}

fn world_control(path: &Path) -> Value {
    let connection = Connection::open(path).expect("control connection");
    let raw: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("control JSON");
    serde_json::from_str(&raw).expect("control value")
}

fn write_world_control(path: &Path, control: &Value) {
    let connection = Connection::open(path).expect("control update connection");
    connection
        .execute(
            "UPDATE control SET json=?1 WHERE id=0",
            params![serde_json::to_string(control).expect("control JSON")],
        )
        .expect("update control");
}

fn set_meta(path: &Path, key: &str, value: Option<&str>) {
    let connection = Connection::open(path).expect("meta connection");
    match value {
        Some(value) => connection
            .execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![key, value],
            )
            .expect("set meta"),
        None => connection
            .execute("DELETE FROM meta WHERE key=?1", params![key])
            .expect("delete meta"),
    };
}

fn bundle_files(root: &Path) -> Vec<PathBuf> {
    fn visit(path: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(path).expect("bundle directory") {
            let entry = entry.expect("bundle entry");
            let child = entry.path();
            if child.is_dir() {
                visit(&child, files);
            } else {
                files.push(child);
            }
        }
    }
    let mut files = Vec::new();
    visit(root, &mut files);
    files.sort();
    files
}

fn strict_bundle_readback(output: &Path, report: &realworld::bundle::ExportReport) {
    let manifest_path = output.join("manifest.json");
    let manifest_bytes = fs::read(&manifest_path).expect("manifest bytes");
    let manifest: Value = serde_json::from_slice(&manifest_bytes).expect("manifest JSON");
    let manifest_core = &manifest["manifest_core"];
    assert_eq!(manifest_core["format_version"], "rw.bundle/0.1-draft");
    assert_eq!(manifest_core["profile"], "WORLD_DATA");
    let root_digest = canonical_digest(manifest_core).expect("manifest root digest");
    assert_eq!(manifest["root_digest"], root_digest);
    assert_eq!(report.root_digest, root_digest);

    let expected_sections = BTreeSet::from([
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
    ]);
    let descriptors = manifest_core["sections"]
        .as_array()
        .expect("section descriptors");
    assert_eq!(descriptors.len(), expected_sections.len());
    let actual_sections = descriptors
        .iter()
        .map(|descriptor| descriptor["path"].as_str().expect("section path"))
        .collect::<BTreeSet<_>>();
    assert_eq!(actual_sections, expected_sections);
    for descriptor in descriptors {
        assert_eq!(descriptor["schema_version"], "rw.bundle/0.1-draft");
        let path = descriptor["path"].as_str().expect("section path");
        let bytes = fs::read(output.join(path)).expect("section bytes");
        assert_eq!(descriptor["byte_length"], bytes.len().to_string());
        assert_eq!(
            descriptor["digest"],
            format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes)))
        );
        let _: Value = serde_json::from_slice(&bytes).expect("section JSON");
    }

    let object_root = output.join("objects").join("sha256");
    let object_files = fs::read_dir(&object_root)
        .expect("object directory")
        .map(|entry| entry.expect("object entry").path())
        .collect::<Vec<_>>();
    assert_eq!(object_files.len(), report.object_count);
    for path in object_files {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .expect("object name");
        assert_eq!(name.len(), 64);
        assert!(name.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let bytes = fs::read(&path).expect("object bytes");
        assert_eq!(
            format!("{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes))),
            name
        );
        let _: Value = serde_json::from_slice(&bytes).expect("object JSON");
    }

    let files = bundle_files(output);
    assert_eq!(files.len(), 1 + report.section_count + report.object_count);
    for path in files {
        let bytes = fs::read(&path).expect("bundle file");
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("authority_contract_version"));
        assert!(!text.contains("authority_key_digest"));
    }
}

fn assert_no_published_output(output: &Path) {
    assert!(!output.exists(), "failed export published output");
}

#[test]
fn legacy_export_rejects_exact_managed_meta_triplet() {
    let root = temporary_root("legacy-characterization");
    let source = root.join("world.sqlite");
    let output = root.join("bundle");
    let runtime = Runtime::create_administration_scenario(&source, 17, MockScenario::default())
        .expect("world fixture");
    let state = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("world identity");
    let key = AuthorityKey::new(
        "device-wp5b4c2a-characterization",
        state["world_identity"]["world_id"]
            .as_str()
            .expect("world id"),
        state["world_identity"]["branch_id"]
            .as_str()
            .expect("branch id"),
    )
    .expect("authority key");
    drop(runtime);

    let connection = Connection::open(&source).expect("marker connection");
    for (name, value) in [
        ("authority_contract_version", "wp5b3b/managed"),
        ("authority_key_digest", key.key_digest().as_str()),
    ] {
        connection
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![name, value],
            )
            .expect("managed marker");
    }
    drop(connection);

    let before = fs::read(&source).expect("source bytes before export");
    let error = export(ExportOptions {
        source_db: source.clone(),
        output_dir: output.clone(),
        profile: "WORLD_DATA".into(),
        producer_revision: "0123456789abcdef0123456789abcdef01234567".into(),
    })
    .expect_err("legacy export must reject managed meta");
    assert_eq!(error.code(), "UNKNOWN_CRITICAL_SECTION");
    assert_eq!(
        fs::read(&source).expect("source bytes after export"),
        before
    );
    assert!(!output.exists());

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn valid_managed_export_emits_candidate_and_preserves_sealing_source() {
    let fixture = managed_fixture("valid");
    let evidence_dir = std::env::var_os("WP5B4C2A_EVIDENCE_DIR").map(PathBuf::from);
    if let Some(dir) = &evidence_dir {
        fs::create_dir_all(dir).expect("evidence directory");
    }
    let output = evidence_dir
        .as_ref()
        .map(|dir| dir.join("WORLD_DATA"))
        .unwrap_or_else(|| fixture._root.0.join("bundle"));
    let before_world = fs::read(&fixture.world).expect("world before export");
    let external_registry = fixture.world.with_file_name("world.wp3c-registry.sqlite");
    let before_external_registry =
        fs::read(&external_registry).expect("external registry before export");
    let before_registry = fs::read(fixture.registry.path()).expect("registry before export");
    let before_snapshot = evidence_dir.as_ref().map(|_| {
        evidence_source_snapshot(&fixture.world, &external_registry, fixture.registry.path())
    });

    let report = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect("managed export");
    assert_eq!(report.section_count, 10);
    assert!(output.join("manifest.json").is_file());

    let control = fixture.registry.read_control().expect("source control");
    assert_eq!(control.state, AuthorityState::Sealing);
    let operation = fixture
        .registry
        .read_operation(&fixture.operation_id)
        .expect("operation read")
        .expect("source sealing operation");
    assert_eq!(operation.phase, TransferPhase::SourceSealing);
    assert_eq!(
        fs::read(&fixture.world).expect("world after export"),
        before_world
    );
    assert_eq!(
        fs::read(&external_registry).expect("external registry after export"),
        before_external_registry
    );
    assert_eq!(
        fs::read(fixture.registry.path()).expect("registry after export"),
        before_registry
    );
    let connection = Connection::open(&fixture.world).expect("branch path connection");
    let branch_path: String = connection
        .query_row(
            "SELECT json FROM branch_registry WHERE branch_id='branch-baseline'",
            [],
            |row| row.get(0),
        )
        .expect("branch row");
    let branch: Value = serde_json::from_str(&branch_path).expect("branch JSON");
    assert_eq!(
        Path::new(branch["branch_path"].as_str().expect("branch path")),
        fixture.world.as_path()
    );

    let manifest: Value =
        serde_json::from_slice(&fs::read(output.join("manifest.json")).expect("manifest"))
            .expect("manifest JSON");
    assert_eq!(manifest["root_digest"], report.root_digest);
    strict_bundle_readback(&output, &report);
    for path in bundle_files(&output) {
        let bytes = fs::read(path).expect("bundle bytes");
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(&fixture.registry.key_digest()));
    }

    if let Some(dir) = evidence_dir {
        let control = fixture.registry.read_control().expect("evidence control");
        let operation = fixture
            .registry
            .read_operation(&fixture.operation_id)
            .expect("evidence operation read")
            .expect("evidence operation");
        let after_snapshot =
            evidence_source_snapshot(&fixture.world, &external_registry, fixture.registry.path());
        write_evidence_json(
            &dir.join("source_registry_file_snapshots.json"),
            &json!({
                "before": before_snapshot.expect("before snapshot"),
                "after": after_snapshot,
                "byte_identity_preserved": {
                    "world": fs::read(&fixture.world).expect("world evidence bytes") == before_world,
                    "external_registry": fs::read(&external_registry).expect("external evidence bytes") == before_external_registry,
                    "authority_registry": fs::read(fixture.registry.path()).expect("authority evidence bytes") == before_registry,
                },
                "managed_control": {
                    "state": format!("{:?}", control.state),
                    "writer_generation": control.writer_generation,
                    "revision": control.revision,
                },
                "source_sealing_operation": {
                    "phase": format!("{:?}", operation.phase),
                    "writer_generation": operation.writer_generation,
                    "revision": operation.revision,
                },
            }),
        );
        write_evidence_json(
            &dir.join("export_report.json"),
            &json!({
                "snapshot_id": report.snapshot_id,
                "root_digest": report.root_digest,
                "data_portability": report.data_portability,
                "resource_closure_status": report.resource_closure_status,
                "section_count": report.section_count,
                "object_count": report.object_count,
                "publication_durability": report.publication_durability,
                "candidate": output.display().to_string(),
                "privacy": {
                    "authority_contract_version_emitted": false,
                    "authority_key_digest_emitted": false,
                },
            }),
        );
    }
}

#[test]
fn managed_export_rejects_wrong_registry_state_and_operation() {
    let fixture = managed_fixture("wrong-registry-state");
    let output = fixture._root.0.join("state-bundle");
    let before_world = fs::read(&fixture.world).expect("world before");
    let same_registry =
        AuthorityRegistry::open_existing(fixture.registry.root(), fixture.registry.key().clone())
            .expect("same registry");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &same_registry,
        "wrong-operation",
    )
    .expect_err("wrong operation must reject");
    assert_eq!(error.code(), "REGISTRY_STATE");
    assert_no_published_output(&output);
    assert_eq!(fs::read(&fixture.world).expect("world after"), before_world);

    let active_root = temporary_root("active-registry");
    let active_registry = AuthorityRegistry::initialize_new_world(
        active_root.join("authority"),
        fixture.registry.key().clone(),
        AuthorityBootstrap::default(),
    )
    .expect("active registry");
    let active_output = fixture._root.0.join("active-bundle");
    let error = export_managed_source(
        export_options(&fixture.world, &active_output),
        &active_registry,
        &fixture.operation_id,
    )
    .expect_err("ACTIVE registry must reject");
    assert_eq!(error.code(), "REGISTRY_STATE");
    assert_no_published_output(&active_output);
    fs::remove_dir_all(active_root).expect("active registry cleanup");
}

#[test]
fn managed_export_rejects_partial_empty_extra_and_mismatched_markers() {
    let cases = [
        (
            "partial",
            "authority_contract_version",
            None,
            "UNKNOWN_CRITICAL_SECTION",
        ),
        (
            "empty",
            "authority_contract_version",
            Some(""),
            "AUTHORITY_MISMATCH",
        ),
        (
            "mismatched",
            "authority_key_digest",
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            "AUTHORITY_MISMATCH",
        ),
    ];
    for (label, key, value, expected) in cases {
        let fixture = managed_fixture(label);
        set_meta(&fixture.world, key, value);
        let output = fixture._root.0.join("bundle");
        let before = fs::read(&fixture.world).expect("world before");
        let error = export_managed_source(
            export_options(&fixture.world, &output),
            &fixture.registry,
            &fixture.operation_id,
        )
        .expect_err("marker variation must reject");
        assert_eq!(error.code(), expected, "marker case {label}");
        assert_no_published_output(&output);
        assert_eq!(fs::read(&fixture.world).expect("world after"), before);
    }

    let fixture = managed_fixture("extra-marker");
    set_meta(&fixture.world, "unexpected_authority_marker", Some("value"));
    let output = fixture._root.0.join("bundle");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect_err("extra marker must reject");
    assert_eq!(error.code(), "UNKNOWN_CRITICAL_SECTION");
    assert_no_published_output(&output);
}

#[test]
fn managed_export_requires_paused_world_and_exact_seal_marker() {
    let fixture = managed_fixture_unsealed("unsealed-reopen");
    let output = fixture._root.0.join("unsealed-bundle");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect_err("reopened unsealed source must reject");
    assert_eq!(error.code(), "TRANSFER_MISMATCH");
    assert_no_published_output(&output);

    let fixture = managed_fixture("wrong-control");
    let mut control = world_control(&fixture.world);
    control["run_state"] = json!("RUNNING");
    write_world_control(&fixture.world, &control);
    let output = fixture._root.0.join("running-bundle");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect_err("running source must reject");
    assert_eq!(error.code(), "SOURCE_NOT_PAUSED");
    assert_no_published_output(&output);

    let fixture = managed_fixture("wrong-marker");
    let mut control = world_control(&fixture.world);
    control["last_pause_reason"] = json!("authority_seal:other-operation");
    write_world_control(&fixture.world, &control);
    let output = fixture._root.0.join("marker-bundle");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect_err("wrong pause marker must reject");
    assert_eq!(error.code(), "TRANSFER_MISMATCH");
    assert_no_published_output(&output);
}

#[test]
fn managed_export_rejects_unsafe_source_file_family_before_open() {
    let fixture = managed_fixture("unsafe-family");
    let sidecar = PathBuf::from(format!("{}-wal", fixture.world.display()));
    fs::write(&sidecar, b"unsafe sidecar").expect("sidecar");
    let output = fixture._root.0.join("bundle");
    let before_world = fs::read(&fixture.world).expect("world before");
    let before_registry = fs::read(fixture.registry.path()).expect("registry before");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect_err("unsafe sidecar must reject");
    assert_eq!(error.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
    assert_no_published_output(&output);
    assert_eq!(fs::read(&fixture.world).expect("world after"), before_world);
    assert_eq!(
        fs::read(fixture.registry.path()).expect("registry after"),
        before_registry
    );
    fs::remove_file(sidecar).expect("sidecar cleanup");
}

#[test]
fn managed_export_preserves_legacy_history_validation() {
    let fixture = managed_fixture("history-tamper");
    let mut control = world_control(&fixture.world);
    control["head_seq"] = json!("1");
    write_world_control(&fixture.world, &control);
    let output = fixture._root.0.join("bundle");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect_err("tampered history must reject");
    assert_eq!(error.code(), "HISTORY_INVALID");
    assert_no_published_output(&output);
}

#[test]
fn managed_export_preserves_atomic_failure_and_existing_output_rules() {
    let fixture = managed_fixture("output-rules");
    let output = fixture._root.0.join("existing-bundle");
    fs::create_dir(&output).expect("existing output");
    fs::write(output.join("sentinel"), b"keep").expect("sentinel");
    let error = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect_err("existing output must reject");
    assert_eq!(error.code(), "OUTPUT_ALREADY_EXISTS");
    assert_eq!(
        fs::read(output.join("sentinel")).expect("sentinel"),
        b"keep"
    );

    let fixture = managed_fixture("injected-failure");
    let output = fixture._root.0.join("failed-bundle");
    let guard = ENV_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .expect("env lock");
    unsafe { std::env::set_var("WP5B2A_FAIL_AFTER_OBJECTS", "1") };
    let result = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    );
    unsafe { std::env::remove_var("WP5B2A_FAIL_AFTER_OBJECTS") };
    drop(guard);
    let error = result.expect_err("injected publication failure must reject");
    assert_eq!(error.code(), "INJECTED_FAILURE");
    assert_no_published_output(&output);
    let stage_prefix = format!(".failed-bundle.wp5b2a-stage-");
    assert!(
        !fs::read_dir(&fixture._root.0)
            .expect("root directory")
            .any(|entry| {
                entry
                    .expect("root entry")
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&stage_prefix)
            })
    );
}

#[test]
fn ordinary_runtime_handle_remains_denied_after_managed_export() {
    let mut fixture = managed_fixture_with_legacy_handle("ordinary-handle");
    let output = fixture._root.0.join("bundle");
    let report = export_managed_source(
        export_options(&fixture.world, &output),
        &fixture.registry,
        &fixture.operation_id,
    )
    .expect("managed export");
    assert!(report.root_digest.starts_with("sha256:"));
    let before = fs::read(&fixture.world).expect("world before ordinary attempt");
    let mut legacy = fixture.legacy_runtime.take().expect("legacy handle");
    let error = legacy
        .run()
        .expect_err("ordinary handle must remain denied");
    assert_eq!(error.code(), "AUTHORITY_REQUIRED");
    assert_eq!(
        fs::read(&fixture.world).expect("world after ordinary attempt"),
        before
    );
}
