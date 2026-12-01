use realworld::bundle::{
    ExportOptions, export_managed_source, finalize_managed_source_seal,
    issue_managed_transfer_grant_verified,
};
use realworld::bundle_import::{
    ManagedTargetActivationReport, admit_managed_destination_activation_verified,
    bind_managed_destination_stage_verified, prepare_managed_destination_verified,
    publish_managed_destination_activation_verified,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    DestinationBootstrap, DestinationOffer, MockEffect, MockScenario, MockTaskSpec,
    ProbeImportRecord, ProbeStatus, Runtime, TransferEvidence, TransferPhase, TransitionRequest,
};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::io::Read;
#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::process::{Child, Command, Stdio};
#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::thread;
#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::time::{Duration, Instant};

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
    fixture_with_external(label, false)
}

fn fixture_with_external(label: &str, keep_external_registry: bool) -> Fixture {
    fixture_with_scenario(
        label,
        keep_external_registry,
        MockScenario::default(),
        false,
    )
}

fn fixture_with_event_history(label: &str) -> Fixture {
    // Known-valid non-LLM event fixture from core/tests/wp5b2a_export.rs::eventful_source.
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
    fixture_with_scenario(label, false, scenario, true)
}

fn fixture_with_scenario(
    label: &str,
    keep_external_registry: bool,
    scenario: MockScenario,
    emit_event: bool,
) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c4-activation-{label}-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&root).expect("fixture root");
    let world = root.join("world.sqlite");
    // The non-empty event history fixture follows the proven wp5b2a_export.rs
    // eventful_source setup exactly: due_time=0 and initial seed/time argument=0.
    // Keep the original 17 for all pre-existing activation fixtures.
    let scenario_seed = if emit_event { 0 } else { 17 };
    let mut runtime =
        Runtime::create_wp3_c_scenario(&world, scenario_seed, scenario).expect("world");
    if emit_event {
        let binding = runtime.run().expect("eventful scenario run");
        runtime
            .seal_frontier(&binding, 0)
            .expect("seal event frontier");
        runtime
            .return_mock(
                &binding,
                "event-task",
                MockEffect::ClaimItem {
                    item_id: "key-unique".into(),
                },
            )
            .expect("return eventful mock");
        for _ in 0..4 {
            if runtime.status().expect("eventful status").run_state != "RUNNING" {
                break;
            }
            runtime.tick(&binding).expect("eventful tick");
        }
        if runtime.status().expect("eventful final status").run_state == "RUNNING" {
            runtime.pause("user").expect("pause eventful source");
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

    // P01 is the root/no-external-Registry baseline.  P02 keeps the ordinary
    // genesis sidecar so the managed export carries a real external Registry.
    if !keep_external_registry {
        fs::remove_file(root.join("world.wp3c-registry.sqlite")).expect("remove optional registry");
    }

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
            "INSERT OR REPLACE INTO meta (key,value) VALUES ('authority_contract_version','wp5b3b/managed')",
            [],
        )
        .expect("managed marker");
    connection
        .execute(
            "INSERT OR REPLACE INTO meta (key,value) VALUES ('authority_key_digest',?1)",
            params![source_key.key_digest()],
        )
        .expect("authority marker");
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
    let source_sealing_operation_id = "source-sealing-activation-p01".to_owned();
    let offer = DestinationOffer::new(
        "transfer-activation-p01",
        source_key.device_instance_id(),
        "device-wp5b4c2c4-target",
        "offer-activation-p01",
        source_key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    destination_registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-activation-p01", 1, 0, json!({}))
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
                json!({"reason":"activation-02 p01"}),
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
    let source_sealed_operation_id = "source-sealed-activation-p01".to_owned();
    finalize_managed_source_seal(
        &world,
        &candidate,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .expect("source seal");

    let target_parent = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c4-activation-target-{label}-{}-{}",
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

fn stage_and_bind(
    fixture: &Fixture,
    label: &str,
) -> (realworld::TransferGrant, PathBuf, String, String) {
    let grant = issue_managed_transfer_grant_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        fixture.offer.clone(),
    )
    .expect("grant");
    let target = fixture.target_parent.join(format!("{label}-stage"));
    let prepare_id = format!("prepare-{label}");
    let stage_id = format!("stage-{label}");
    prepare_managed_destination_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_id,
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
        &prepare_id,
        &target,
        &stage_id,
    )
    .expect("stage bind");
    (grant, target, prepare_id, stage_id)
}

fn stage_and_admit(
    fixture: &Fixture,
    label: &str,
) -> (realworld::TransferGrant, PathBuf, String, String, String) {
    let (grant, target, prepare_id, stage_id) = stage_and_bind(fixture, label);
    let activation_id = format!("activation-{label}");
    admit_managed_destination_activation_verified(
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
        &activation_id,
        &format!("probe-{label}"),
    )
    .expect("admit pending");
    (grant, target, prepare_id, stage_id, activation_id)
}

fn published_dir_for(target: &Path, activation_operation_id: &str) -> PathBuf {
    let digest = format!("{:x}", Sha256::digest(activation_operation_id.as_bytes()));
    target
        .parent()
        .expect("target parent")
        .join(format!("rw-published-{digest}"))
}

fn file_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(root)
        .expect("tree")
        .map(|entry| {
            let entry = entry.expect("entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, fs::read(entry.path()).expect("file bytes"))
        })
        .collect()
}

fn file_tree_sha256(root: &Path) -> BTreeMap<String, String> {
    file_tree(root)
        .into_iter()
        .map(|(name, bytes)| (name, format!("sha256:{:x}", Sha256::digest(bytes))))
        .collect()
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn table_names(path: &Path) -> Vec<String> {
    let connection =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("read-only db");
    connection
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .expect("tables")
        .query_map([], |row| row.get::<_, String>(0))
        .expect("table rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("table names")
}

fn raw_control(path: &Path) -> Value {
    let connection =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("control db");
    let raw: String = connection
        .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
        .expect("control row");
    serde_json::from_str(&raw).expect("control JSON")
}

fn no_sqlite_sidecars(path: &Path) {
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(!PathBuf::from(format!("{}{}", path.display(), suffix)).exists());
    }
}

fn stage_world_path(target: &Path) -> PathBuf {
    fs::read_dir(target)
        .expect("stage directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("world.stage.") && name.ends_with(".sqlite"))
        })
        .expect("stage world database")
}

fn external_stage_path(target: &Path) -> Option<PathBuf> {
    fs::read_dir(target)
        .expect("stage directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains("wp3c-registry") && name.ends_with(".sqlite"))
        })
}

fn activation_attempt_names(parent: &Path) -> Vec<String> {
    let mut names = fs::read_dir(parent)
        .expect("activation parent")
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(".rw-activation-attempt-").then_some(name)
        })
        .collect::<Vec<_>>();
    names.sort();
    names
}

fn raw_registry_snapshot(registry: &AuthorityRegistry) -> Value {
    let connection = Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("raw registry snapshot");
    let control = connection
        .query_row(
            "SELECT source_state,destination_state,writer_generation,revision
             FROM writer_control WHERE id=0",
            [],
            |row| {
                Ok(json!({
                    "authority_state": row.get::<_, String>(0)?,
                    "destination_state": row.get::<_, String>(1)?,
                    "writer_generation": row.get::<_, String>(2)?,
                    "revision": row.get::<_, String>(3)?,
                }))
            },
        )
        .expect("raw writer control");
    let operations = connection
        .prepare(
            "SELECT operation_id,phase,writer_generation,revision,request_digest
             FROM transfer_operations ORDER BY operation_id,phase",
        )
        .expect("raw operation inventory")
        .query_map([], |row| {
            Ok(json!({
                "operation_id": row.get::<_, String>(0)?,
                "phase": row.get::<_, String>(1)?,
                "writer_generation": row.get::<_, String>(2)?,
                "revision": row.get::<_, String>(3)?,
                "request_digest": row.get::<_, String>(4)?,
            }))
        })
        .expect("raw operation inventory rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("raw operation inventory");
    json!({"control": control, "operations": operations})
}

fn world_semantic_summary(path: &Path) -> Value {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("semantic world read");
    let names = table_names(path).into_iter().collect::<BTreeSet<_>>();
    let mut counts = BTreeMap::new();
    for table in [
        "events",
        "mind_jobs",
        "tasks",
        "outbox",
        "config_revisions",
        "idempotency",
        "receipts",
        "branch_registry",
        "branch_operations",
        "branch_provenance",
    ] {
        if names.contains(table) {
            let count: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("semantic table count");
            counts.insert(table.to_owned(), count);
        }
    }
    // Independently compare durable non-projection mirror rows, not merely counts.
    let mut mirror_rows = BTreeMap::new();
    for table in [
        "mind_jobs",
        "tasks",
        "outbox",
        "config_revisions",
        "idempotency",
        "receipts",
    ] {
        if names.contains(table) {
            let sql = format!("SELECT json FROM {table} ORDER BY json");
            let mut statement = connection.prepare(&sql).expect("mirror table statement");
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .expect("mirror table rows")
                .collect::<Result<Vec<_>, _>>()
                .expect("mirror table values");
            mirror_rows.insert(table.to_owned(), rows);
        }
    }
    // CRITICAL: world_identity and physical_state live in PROJECTION, not CONTROL.
    // semantic_hash is a separate projection column. CONTROL owns `head_seq`.
    let (projection_json, semantic_hash): (String, String) = connection
        .query_row(
            "SELECT json,semantic_hash FROM projection WHERE id=0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("projection and semantic hash");
    let projection: Value = serde_json::from_str(&projection_json).expect("projection JSON");
    let control = raw_control(path);
    let actors = projection["physical_state"]["actors"]
        .as_object()
        .expect("actors map");
    let locations = projection["physical_state"]["locations"]
        .as_object()
        .expect("locations map");
    let npc_count = actors.keys().filter(|key| key.starts_with("npc-")).count();
    let actor_count = actors.len();
    let location_count = locations.len();
    let world_identity = projection["world_identity"].clone();
    let events: Vec<Value> = connection
        .prepare(
            "SELECT seq,event_id,prev_hash,post_hash,json FROM events ORDER BY length(seq),seq",
        )
        .expect("event rows")
        .query_map([], |row| {
            let json_text: String = row.get(4)?;
            Ok(json!({
                "seq": row.get::<_, String>(0)?,
                "event_id": row.get::<_, String>(1)?,
                "prev_hash": row.get::<_, String>(2)?,
                "post_hash": row.get::<_, String>(3)?,
                "event": serde_json::from_str::<Value>(&json_text).expect("event JSON"),
            }))
        })
        .expect("event query")
        .collect::<Result<Vec<_>, _>>()
        .expect("event inventory");
    let history_hash = events
        .last()
        .and_then(|row| row["post_hash"].as_str())
        .map(str::to_owned);
    json!({
        "world_identity": world_identity,
        "projection": projection,
        "run_state": control["run_state"],
        "writer_state": control["writer_state"],
        "run_epoch": control["run_epoch"],
        "event_head_seq": control["head_seq"],
        "semantic_state_hash": semantic_hash,
        "history_hash": history_hash,
        "event_rows": events,
        "actor_count": actor_count,
        "npc_count": npc_count,
        "location_count": location_count,
        "table_counts": counts,
        "mirror_rows": mirror_rows,
    })
}

fn emit_supplemental_case(
    case_id: &str,
    input: Value,
    precondition: Value,
    expected: Value,
    observed: Value,
    raw_evidence: Value,
    verdict: &str,
) {
    let input_sha256 = sha256(&serde_json::to_vec(&input).expect("case input JSON"));
    eprintln!(
        "ACTIVATION_02_SUPPLEMENTAL_CASE {}",
        serde_json::to_string(&json!({
            "case_id": case_id,
            "input_sha256": input_sha256,
            "precondition": precondition,
            "expected": expected,
            "observed": observed,
            "raw_evidence": raw_evidence,
            "verdict": verdict,
        }))
        .expect("case evidence JSON")
    );
}

fn make_directory_symlink(source: &Path, alias: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(source, alias).map_err(|error| error.to_string())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, alias).map_err(|error| error.to_string())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (source, alias);
        Err("SYMLINK_FIXTURE_UNAVAILABLE".to_owned())
    }
}

#[test]
fn p01_root_without_external_registry_publishes_paused_managed_world() {
    let fixture = fixture("p01");
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "p01");
    let stage_before = file_tree(&target);
    let report: ManagedTargetActivationReport = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-p01",
    )
    .expect("published activation");

    assert_eq!(report.activation_operation_id, activation_id);
    assert_eq!(report.transfer_id, grant.binding.transfer_id);
    assert_eq!(report.destination_state, "ACTIVE_PAUSED");
    assert_eq!(report.world_run_state, "PAUSED");
    assert_eq!(report.writer_ownership, "TARGET_ONLY");
    assert_eq!(report.source_state, "SEALED");
    assert_eq!(file_tree(&target), stage_before);
    assert_eq!(report.world_db, report.published_dir.join("world.sqlite"));
    assert_eq!(
        fs::read_dir(&report.published_dir)
            .expect("published dir")
            .map(|entry| entry
                .expect("published entry")
                .file_name()
                .to_string_lossy()
                .into_owned())
            .collect::<std::collections::BTreeSet<_>>(),
        [
            "activation-probe.sqlite",
            "publication_manifest.json",
            "world.sqlite"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
    assert!(
        !report
            .published_dir
            .join("world.wp3c-registry.sqlite")
            .exists()
    );

    no_sqlite_sidecars(&report.world_db);
    no_sqlite_sidecars(&report.published_dir.join("activation-probe.sqlite"));
    assert_eq!(raw_control(&report.world_db)["run_state"], "PAUSED");
    assert_eq!(raw_control(&report.world_db)["writer_state"], "ACTIVE");
    assert!(!table_names(&report.world_db).contains(&"probe_control".to_owned()));

    let probe = ProbeImportRecord::read_imported_from_path(
        report.published_dir.join("activation-probe.sqlite"),
        &grant.binding.transfer_id,
        &activation_id,
    )
    .expect("probe readback");
    assert_eq!(probe.record().status, ProbeStatus::Imported);
    assert_eq!(probe.record().imported_probe_operation_id, "probe-p01");
    assert_eq!(
        report.activation_receipt.imported_probe_operation_id,
        "probe-p01"
    );

    let final_operation = fixture
        .destination_registry
        .read_operation(&activation_id)
        .expect("final operation read")
        .expect("final operation");
    assert_eq!(
        final_operation.phase,
        TransferPhase::DestinationActivePaused
    );
    assert_eq!(
        final_operation.revision,
        fixture
            .destination_registry
            .read_control()
            .expect("destination control")
            .revision
    );
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source control")
            .state,
        realworld::AuthorityState::Sealed
    );
    assert_eq!(
        Runtime::open(&report.world_db)
            .expect_err("legacy open must remain blocked")
            .code(),
        "AUTHORITY_REQUIRED"
    );
    let manifest: Value = serde_json::from_slice(
        &fs::read(report.published_dir.join("publication_manifest.json")).expect("manifest"),
    )
    .expect("manifest JSON");
    assert!(manifest["files"]["publication_manifest.json"].is_null());
    assert_eq!(
        manifest["files"]["world.sqlite"]["sha256"],
        sha256(&fs::read(&report.world_db).expect("world bytes"))
    );

    let managed = Runtime::open_managed(&report.world_db, fixture.destination_registry.clone())
        .expect("managed reopen after registry final");
    assert_eq!(
        managed.status().expect("managed status").run_state,
        "PAUSED"
    );
}

#[test]
fn p02_root_with_external_registry_publishes_both_private_authority_files() {
    let fixture = fixture_with_external("p02", true);
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "p02");
    let stage_before = file_tree(&target);
    let report = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-p02",
    )
    .expect("published external activation");

    assert_eq!(file_tree(&target), stage_before);
    let external = report.published_dir.join("world.wp3c-registry.sqlite");
    assert!(external.is_file());
    no_sqlite_sidecars(&external);
    let connection = Connection::open_with_flags(&external, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("external registry");
    let branch_json: String = connection
        .query_row(
            "SELECT json FROM registry_branches WHERE branch_id='branch-baseline'",
            [],
            |row| row.get(0),
        )
        .expect("external branch");
    let branch: Value = serde_json::from_str(&branch_json).expect("external branch JSON");
    assert_eq!(branch["status"], "PUBLISHED");
    assert_eq!(branch["branch_path"], report.world_db.display().to_string());
    let operations: i64 = connection
        .query_row("SELECT COUNT(*) FROM registry_operations", [], |row| {
            row.get(0)
        })
        .expect("external operations");
    assert_eq!(operations, 0);
    drop(connection);
    let managed = Runtime::open_managed(&report.world_db, fixture.destination_registry.clone())
        .expect("managed external reopen");
    assert_eq!(
        managed.status().expect("managed status").run_state,
        "PAUSED"
    );
}

#[test]
fn p06_same_operation_retry_returns_same_published_artifact_without_repromotion() {
    let fixture = fixture("p06");
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "p06");
    let first = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-p06",
    )
    .expect("first activation");
    let destination_before = fixture
        .destination_registry
        .read_control()
        .expect("destination before retry");
    let world_before = fs::read(&first.world_db).expect("world before retry");
    let second = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-p06",
    )
    .expect("idempotent activation retry");
    assert_eq!(second, first);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination after retry"),
        destination_before
    );
    assert_eq!(
        fs::read(&second.world_db).expect("world after retry"),
        world_before
    );
    assert_eq!(
        fixture
            .destination_registry
            .read_operation(&activation_id)
            .expect("final operation")
            .expect("final operation")
            .phase,
        TransferPhase::DestinationActivePaused
    );
}

#[test]
fn n01_missing_pending_is_rejected_without_attempt_or_registry_change() {
    let fixture = fixture("n01");
    let (grant, target, prepare_id, stage_id) = stage_and_bind(&fixture, "n01");
    let before_tree = file_tree(&target);
    let before_control = fixture
        .destination_registry
        .read_control()
        .expect("destination control before n01");
    let activation_id = "activation-n01";
    let error = publish_managed_destination_activation_verified(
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
        activation_id,
        "probe-n01",
    )
    .expect_err("staged material without durable pending must fail closed");
    assert_eq!(error.code(), "STAGE_BINDING_CONFLICT");
    assert_eq!(file_tree(&target), before_tree);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control after n01"),
        before_control
    );
    assert!(!published_dir_for(&target, activation_id).exists());
}

#[test]
fn n02_stage_revision_overflow_is_rejected_without_panic_or_publication() {
    let fixture = fixture("n02-revision-overflow");
    let (grant, target, prepare_id, stage_id, activation_id) =
        stage_and_admit(&fixture, "n02-revision-overflow");
    let stage_before = file_tree(&target);
    let max_revision = u64::MAX.to_string();
    let connection = Connection::open(fixture.destination_registry.path()).expect("registry write");
    connection
        .execute(
            "UPDATE transfer_operations SET revision=?1
             WHERE operation_id=?2 AND phase='DESTINATION_STAGED'",
            params![max_revision, stage_id],
        )
        .expect("persist near-boundary stage revision");
    drop(connection);
    let input = json!({
        "case_id": "N02",
        "stage_operation_id": stage_id,
        "stage_revision": u64::MAX.to_string(),
        "activation_operation_id": activation_id,
    });
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n02-revision-overflow",
    )
    .expect_err("checked revision overflow must fail closed");
    assert_eq!(error.code(), "CORRUPT_STATE");
    assert_eq!(file_tree(&target), stage_before);
    assert!(activation_attempt_names(&fixture.target_parent).is_empty());
    assert!(!published_dir_for(&target, &activation_id).exists());
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source after N02")
            .state,
        realworld::AuthorityState::Sealed
    );
    emit_supplemental_case(
        "N02",
        input,
        json!({"pending": true, "registry_revision_storage": "decimal-string"}),
        json!({
            "error_code": "CORRUPT_STATE",
            "checked_add_path": "DOMAIN_UNREACHABLE_WITH_SCHEMA",
            "attempt_created": false,
            "final_created": false,
            "source_state": "SEALED",
        }),
        json!({"error_code": error.code(), "attempts": activation_attempt_names(&fixture.target_parent), "final_present": published_dir_for(&target, &activation_id).exists()}),
        json!({"destination_registry": raw_registry_snapshot(&fixture.destination_registry), "stage_tree_sha256": file_tree_sha256(&target), "source_control": format!("{:?}", fixture.source_registry.read_control().expect("source"))}),
        "DOMAIN_UNREACHABLE_WITH_SCHEMA",
    );
}

#[test]
fn n04_source_transfer_uncertain_is_rejected_before_publication() {
    let fixture = fixture("n04-source-uncertain");
    let (grant, target, prepare_id, stage_id) = stage_and_bind(&fixture, "n04-source-uncertain");
    let control = fixture
        .source_registry
        .read_control()
        .expect("source control");
    fixture
        .source_registry
        .mark_transfer_uncertain(
            &TransitionRequest::new_with_binding(
                "uncertain-n04-source",
                control.writer_generation,
                control.revision,
                grant.binding.clone(),
                json!({"case_id":"N04"}),
            )
            .expect("uncertain request"),
        )
        .expect("mark source uncertain");
    let before_tree = file_tree(&target);
    let input = json!({"case_id":"N04","source_state":"TRANSFER_UNCERTAIN"});
    let expected =
        json!({"error_code":"TRANSFER_UNCERTAIN","attempt_created":false,"final_created":false});
    let error = publish_managed_destination_activation_verified(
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
        "activation-n04-source",
        "probe-n04-source",
    )
    .expect_err("uncertain source must fail closed");
    assert_eq!(error.code(), "TRANSFER_UNCERTAIN");
    assert_eq!(file_tree(&target), before_tree);
    assert!(activation_attempt_names(&fixture.target_parent).is_empty());
    assert!(published_dir_for(&target, "activation-n04-source").exists() == false);
    emit_supplemental_case(
        "N04",
        input,
        json!({"stage_bound":true,"source_registry_mutated_intentionally":true}),
        expected,
        json!({"error_code":error.code(),"final_present":published_dir_for(&target,"activation-n04-source").exists()}),
        json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":file_tree_sha256(&target)}),
        "PASS",
    );
}

#[test]
fn n05_destination_transfer_uncertain_is_rejected_before_publication() {
    let fixture = fixture("n05-destination-uncertain");
    let (grant, target, prepare_id, stage_id) =
        stage_and_bind(&fixture, "n05-destination-uncertain");
    let control = fixture
        .destination_registry
        .read_control()
        .expect("destination control");
    fixture
        .destination_registry
        .mark_transfer_uncertain(
            &TransitionRequest::new_with_binding(
                "uncertain-n05-destination",
                control.writer_generation,
                control.revision,
                grant.binding.clone(),
                json!({"case_id":"N05"}),
            )
            .expect("uncertain destination request"),
        )
        .expect("mark destination uncertain");
    let before_tree = file_tree(&target);
    let input = json!({"case_id":"N05","destination_state":"TRANSFER_UNCERTAIN"});
    let expected =
        json!({"error_code":"TRANSFER_UNCERTAIN","attempt_created":false,"final_created":false});
    let error = publish_managed_destination_activation_verified(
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
        "activation-n05-destination",
        "probe-n05-destination",
    )
    .expect_err("uncertain destination must fail closed");
    assert_eq!(error.code(), "TRANSFER_UNCERTAIN");
    assert_eq!(file_tree(&target), before_tree);
    assert!(activation_attempt_names(&fixture.target_parent).is_empty());
    emit_supplemental_case(
        "N05",
        input,
        json!({"stage_bound":true,"destination_registry_mutated_intentionally":true}),
        expected,
        json!({"error_code":error.code(),"final_present":published_dir_for(&target,"activation-n05-destination").exists()}),
        json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":file_tree_sha256(&target)}),
        "PASS",
    );
}

#[test]
fn n06_foreign_authority_root_is_rejected_without_material_change() {
    let fixture = fixture("n06-foreign-root");
    let (grant, target, prepare_id, stage_id) = stage_and_bind(&fixture, "n06-foreign-root");
    let destination_key = AuthorityKey::new(
        fixture.destination_registry.key().device_instance_id(),
        fixture.destination_registry.key().world_id(),
        fixture.destination_registry.key().branch_id(),
    )
    .expect("destination key");
    let foreign_root = fixture.root.join("foreign-authority-root");
    let foreign_registry = AuthorityRegistry::initialize_destination(
        &foreign_root,
        destination_key,
        DestinationBootstrap::default(),
    )
    .expect("foreign destination registry");
    let before_tree = file_tree(&target);
    let input = json!({"case_id":"N06","authority_root":"foreign"});
    let expected = json!({"error_code":"UNSUPPORTED_AUTHORITY_SCOPE","attempt_created":false,"final_created":false});
    let error = publish_managed_destination_activation_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &foreign_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_id,
        &target,
        &stage_id,
        "activation-n06-foreign-root",
        "probe-n06-foreign-root",
    )
    .expect_err("foreign authority root must fail closed");
    assert_eq!(error.code(), "UNSUPPORTED_AUTHORITY_SCOPE");
    assert_eq!(file_tree(&target), before_tree);
    assert!(activation_attempt_names(&fixture.target_parent).is_empty());
    emit_supplemental_case(
        "N06-foreign-root",
        input,
        json!({"source_root":fixture.source_registry.root(),"destination_root":foreign_registry.root()}),
        expected,
        json!({"error_code":error.code(),"final_present":published_dir_for(&target,"activation-n06-foreign-root").exists()}),
        json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"foreign_registry":raw_registry_snapshot(&foreign_registry),"stage_tree_sha256":file_tree_sha256(&target)}),
        "PASS",
    );
}

#[test]
fn n06_target_directory_symlink_is_rejected_or_recorded_unavailable() {
    let fixture = fixture("n06-target-symlink");
    let (grant, target, prepare_id, stage_id) = stage_and_bind(&fixture, "n06-target-symlink");
    let alias = fixture.target_parent.join("n06-target-alias");
    let input = json!({"case_id":"N06-target-symlink","target":"directory-symlink"});
    match make_directory_symlink(&target, &alias) {
        Ok(()) => {
            let before_tree = file_tree(&target);
            let error = publish_managed_destination_activation_verified(
                &fixture.world,
                &fixture.candidate,
                &fixture.source_registry,
                &fixture.destination_registry,
                &fixture.source_sealing_operation_id,
                &fixture.source_sealed_operation_id,
                &grant,
                &prepare_id,
                &alias,
                &stage_id,
                "activation-n06-target-symlink",
                "probe-n06-target-symlink",
            )
            .expect_err("target directory symlink must fail closed");
            assert!(!error.code().is_empty());
            assert_eq!(file_tree(&target), before_tree);
            assert!(activation_attempt_names(&fixture.target_parent).is_empty());
            emit_supplemental_case(
                "N06-target-symlink",
                input,
                json!({"symlink_created":true}),
                json!({"error_code":"nonempty_rejection_code","attempt_created":false}),
                json!({"error_code":error.code(),"final_present":published_dir_for(&target,"activation-n06-target-symlink").exists()}),
                json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":file_tree_sha256(&target)}),
                "PASS",
            );
        }
        Err(reason) => {
            emit_supplemental_case(
                "N06-target-symlink",
                input,
                json!({"symlink_created":false,"reason":reason}),
                json!({"verdict":"SYMLINK_FIXTURE_UNAVAILABLE"}),
                json!({"verdict":"SYMLINK_FIXTURE_UNAVAILABLE"}),
                json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry)}),
                "SYMLINK_FIXTURE_UNAVAILABLE",
            );
        }
    }
}

#[test]
fn n07_external_child_lineage_is_rejected_without_promotion() {
    let fixture = fixture_with_external("n07-child-lineage", true);
    let (grant, target, prepare_id, stage_id, activation_id) =
        stage_and_admit(&fixture, "n07-child-lineage");
    let external = external_stage_path(&target).expect("external stage registry");
    let connection = Connection::open(&external).expect("external registry write");
    let raw: String = connection
        .query_row(
            "SELECT json FROM registry_branches WHERE branch_id='branch-baseline'",
            [],
            |row| row.get(0),
        )
        .expect("external branch JSON");
    let mut branch: Value = serde_json::from_str(&raw).expect("branch JSON");
    branch["parent_branch_id"] = json!("branch-parent");
    connection
        .execute(
            "UPDATE registry_branches SET json=?1 WHERE branch_id='branch-baseline'",
            params![branch.to_string()],
        )
        .expect("persist child lineage");
    drop(connection);
    let before_tree = file_tree(&target);
    let input = json!({"case_id":"N07","parent_branch_id":"branch-parent","activation_operation_id":activation_id});
    let expected = json!({"error_code":"UNSUPPORTED_LINEAGE_SCOPE","final_created":false,"source_state":"SEALED"});
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n07-child-lineage",
    )
    .expect_err("child lineage must fail closed");
    assert!(!error.code().is_empty());
    assert_eq!(file_tree(&target), before_tree);
    assert!(activation_attempt_names(&fixture.target_parent).is_empty());
    assert!(!published_dir_for(&target, &activation_id).exists());
    emit_supplemental_case(
        "N07",
        input,
        json!({"external_stage_registry_mutated_intentionally":true}),
        expected,
        json!({"error_code":error.code(),"final_present":published_dir_for(&target,&activation_id).exists()}),
        json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":file_tree_sha256(&target),"external_stage_present":external_stage_path(&target).is_some()}),
        "PASS",
    );
}

#[test]
fn n07_non_root_branch_id_is_rejected_without_promotion() {
    let fixture = fixture_with_external("n07-non-root-id", true);
    let (grant, target, prepare_id, stage_id, activation_id) =
        stage_and_admit(&fixture, "n07-non-root-id");
    let external = external_stage_path(&target).expect("external stage registry");
    let connection = Connection::open(&external).expect("external registry write");
    let raw: String = connection
        .query_row(
            "SELECT json FROM registry_branches WHERE branch_id='branch-baseline'",
            [],
            |row| row.get(0),
        )
        .expect("external root branch JSON");
    let mut branch: Value = serde_json::from_str(&raw).expect("branch JSON");
    branch["branch_id"] = json!("branch-child");
    branch["parent_branch_id"] = json!("branch-parent");
    connection
        .execute(
            "UPDATE registry_branches SET json=?1 WHERE branch_id='branch-baseline'",
            params![branch.to_string()],
        )
        .expect("persist non-root branch id");
    drop(connection);
    let before_tree = file_tree(&target);
    let input = json!({
        "case_id": "N07-root-vs-non-root",
        "branch_id": "branch-child",
        "parent_branch_id": "branch-parent",
        "activation_operation_id": activation_id,
    });
    let expected = json!({
        "error_code": "nonempty_rejection_code",
        "final_created": false,
        "source_state": "SEALED",
    });
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n07-non-root-id",
    )
    .expect_err("non-root branch id must fail closed");
    assert!(!error.code().is_empty());
    assert_eq!(file_tree(&target), before_tree);
    assert!(activation_attempt_names(&fixture.target_parent).is_empty());
    assert!(!published_dir_for(&target, &activation_id).exists());
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source after N07 non-root")
            .state,
        realworld::AuthorityState::Sealed
    );
    emit_supplemental_case(
        "N07-root-vs-non-root",
        input,
        json!({"external_stage_registry_mutated_intentionally":true,"root_id":"branch-baseline"}),
        expected,
        json!({"error_code":error.code(),"final_present":published_dir_for(&target,&activation_id).exists()}),
        json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":file_tree_sha256(&target),"external_stage_present":external_stage_path(&target).is_some()}),
        "PASS",
    );
}

#[test]
fn n08_unknown_stage_sibling_is_rejected_without_stage_mutation() {
    let fixture = fixture("n08");
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "n08");
    fs::write(
        target.join("unexpected-sibling"),
        b"not part of the frozen stage",
    )
    .expect("unknown stage sibling");
    let before_tree = file_tree(&target);
    let before_control = fixture
        .destination_registry
        .read_control()
        .expect("destination control before n08");
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n08",
    )
    .expect_err("unknown sibling must fail closed");
    assert!(!error.code().is_empty());
    assert_eq!(file_tree(&target), before_tree);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control after n08"),
        before_control
    );
    assert!(!published_dir_for(&target, &activation_id).exists());
}

#[test]
fn n08_stage_wal_receipt_and_external_mutations_fail_closed() {
    {
        let fixture = fixture("n08-wal");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "n08-wal");
        let stage_db = stage_world_path(&target);
        let sidecar = PathBuf::from(format!("{}-wal", stage_db.display()));
        fs::write(&sidecar, b"deliberate stage WAL sidecar").expect("stage WAL sidecar");
        let mutated_tree = file_tree(&target);
        let error = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-n08-wal",
        )
        .expect_err("stage WAL sidecar must fail closed");
        assert!(!error.code().is_empty());
        assert_eq!(file_tree(&target), mutated_tree);
        assert!(!published_dir_for(&target, &activation_id).exists());
        emit_supplemental_case(
            "N08-wal",
            json!({"case_id":"N08-wal","sidecar":sidecar.display().to_string()}),
            json!({"stage_bound":true,"sidecar_intentionally_created":true}),
            json!({"error_code":"nonempty_rejection_code","stage_unchanged_after_mutation":true}),
            json!({"error_code":error.code(),"stage_tree_sha256":file_tree_sha256(&target),"final_present":published_dir_for(&target,&activation_id).exists()}),
            json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry)}),
            "PASS",
        );
    }
    {
        let fixture = fixture("n08-receipt");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "n08-receipt");
        let stage_before = file_tree(&target);
        let connection =
            Connection::open(fixture.destination_registry.path()).expect("registry write");
        connection
            .execute(
                "UPDATE transfer_operations SET receipt_json='{}'
                 WHERE operation_id=?1 AND phase='DESTINATION_STAGED'",
                params![stage_id],
            )
            .expect("tamper stage receipt");
        drop(connection);
        let error = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-n08-receipt",
        )
        .expect_err("stage receipt tamper must fail closed");
        assert!(!error.code().is_empty());
        assert_eq!(file_tree(&target), stage_before);
        assert!(!published_dir_for(&target, &activation_id).exists());
        emit_supplemental_case(
            "N08-receipt",
            json!({"case_id":"N08-receipt","stage_operation_id":stage_id}),
            json!({"stage_bound":true,"receipt_intentionally_tampered":true}),
            json!({"error_code":"nonempty_rejection_code","stage_tree_unchanged":true}),
            json!({"error_code":error.code(),"stage_tree_sha256":file_tree_sha256(&target),"final_present":published_dir_for(&target,&activation_id).exists()}),
            json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry)}),
            "PASS",
        );
    }
    {
        let fixture = fixture_with_external("n08-external", true);
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "n08-external");
        let external = external_stage_path(&target).expect("external stage registry");
        let connection = Connection::open(&external).expect("external registry write");
        let raw: String = connection
            .query_row(
                "SELECT json FROM registry_branches WHERE branch_id='branch-baseline'",
                [],
                |row| row.get(0),
            )
            .expect("external branch JSON");
        let mut branch: Value = serde_json::from_str(&raw).expect("external branch JSON");
        branch["status"] = json!("BROKEN");
        connection
            .execute(
                "UPDATE registry_branches SET json=?1 WHERE branch_id='branch-baseline'",
                params![branch.to_string()],
            )
            .expect("tamper external branch");
        drop(connection);
        let mutated_tree = file_tree(&target);
        let error = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-n08-external",
        )
        .expect_err("external registry tamper must fail closed");
        assert!(!error.code().is_empty());
        assert_eq!(file_tree(&target), mutated_tree);
        assert!(!published_dir_for(&target, &activation_id).exists());
        emit_supplemental_case(
            "N08-external",
            json!({"case_id":"N08-external","external_registry":external.display().to_string()}),
            json!({"stage_bound":true,"external_branch_intentionally_tampered":true}),
            json!({"error_code":"nonempty_rejection_code","stage_unchanged_after_mutation":true}),
            json!({"error_code":error.code(),"stage_tree_sha256":file_tree_sha256(&target),"final_present":published_dir_for(&target,&activation_id).exists()}),
            json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry)}),
            "PASS",
        );
    }
}

#[test]
fn n15_mutated_grant_sealed_binding_is_rejected_without_source_release() {
    let fixture = fixture("n15-grant-binding");
    let (mut grant, target, prepare_id, stage_id, activation_id) =
        stage_and_admit(&fixture, "n15-grant-binding");
    grant.binding.sealed_head = Some(grant.binding.sealed_head.expect("sealed head") + 1);
    let stage_before = file_tree(&target);
    let input = json!({"case_id":"N15","mutated":"grant.binding.sealed_head","activation_operation_id":activation_id});
    let expected = json!({"error_code":"nonempty_rejection_code","source_state":"SEALED","final_created":false});
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n15-grant-binding",
    )
    .expect_err("mutated grant binding must fail closed");
    assert!(!error.code().is_empty());
    assert_eq!(file_tree(&target), stage_before);
    assert!(activation_attempt_names(&fixture.target_parent).is_empty());
    assert!(!published_dir_for(&target, &activation_id).exists());
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source control")
            .state,
        realworld::AuthorityState::Sealed
    );
    emit_supplemental_case(
        "N15",
        input,
        json!({"stage_bound":true,"grant_mutated_in_copy":true}),
        expected,
        json!({"error_code":error.code(),"source_state":"SEALED","final_present":published_dir_for(&target,&activation_id).exists()}),
        json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":file_tree_sha256(&target)}),
        "PASS",
    );
}

#[test]
fn c04_source_never_reopens_and_only_final_target_managed_open_succeeds() {
    let fixture = fixture("c04-writer-ownership");
    let (grant, target, prepare_id, stage_id, activation_id) =
        stage_and_admit(&fixture, "c04-writer-ownership");
    let source_before = Runtime::open_managed(&fixture.world, fixture.source_registry.clone())
        .expect_err("sealed source must not expose a new managed writer");
    let report = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-c04-writer-ownership",
    )
    .expect("C04 publication");
    let source_after = Runtime::open_managed(&fixture.world, fixture.source_registry.clone())
        .expect_err("sealed source must remain denied after final");
    let target_open = Runtime::open_managed(&report.world_db, fixture.destination_registry.clone())
        .expect("final target managed open");
    assert_eq!(
        target_open.status().expect("target status").run_state,
        "PAUSED"
    );
    assert_ne!(source_before.code(), "SQLITE_BUSY");
    assert_ne!(source_after.code(), "SQLITE_BUSY");
    emit_supplemental_case(
        "C04",
        json!({"case_id":"C04","activation_operation_id":activation_id}),
        json!({"source_state":"SEALED","destination_pending":true}),
        json!({"source_managed_open":"rejected","final_target_managed_open":"PAUSED","source_unsealed":false}),
        json!({"source_before_error":source_before.code(),"source_after_error":source_after.code(),"target_run_state":"PAUSED"}),
        json!({"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"source_world":world_semantic_summary(&fixture.world),"final_world":world_semantic_summary(&report.world_db)}),
        "PASS",
    );
}

#[test]
fn p07_world_semantic_summary_is_preserved_from_stage_to_final() {
    let fixture = fixture_with_event_history("p07-semantic-summary");
    let source_summary = world_semantic_summary(&fixture.world);
    // Independent immutable expected comes from the real source before Stage and Publication.
    assert_eq!(
        source_summary["actor_count"], 6,
        "six actors, including five NPCs"
    );
    assert_eq!(
        source_summary["npc_count"], 5,
        "five NPC identities must exist"
    );
    assert_eq!(
        source_summary["location_count"], 3,
        "three real locations must exist"
    );
    // Persisted control.head_seq uses a decimal JSON string, not a JSON number.
    // Log the raw field and event count before any strict conversion can panic.
    let source_events = source_summary["event_rows"]
        .as_array()
        .expect("P07 SELECT events must return a JSON array");
    eprintln!(
        "P07_SOURCE_PRESTAGE seed=0 head_seq_raw={} event_rows={} actors={} npc={} locations={}",
        source_summary["event_head_seq"],
        source_events.len(),
        source_summary["actor_count"],
        source_summary["npc_count"],
        source_summary["location_count"]
    );
    let source_head_text = source_summary["event_head_seq"]
        .as_str()
        .expect("P07 control.head_seq must be a decimal JSON string");
    let source_head = source_head_text
        .parse::<u64>()
        .expect("P07 control.head_seq must encode a valid u64");
    assert!(
        source_head_text == source_head.to_string(),
        "P07 control.head_seq must use canonical decimal encoding"
    );
    assert!(
        !source_events.is_empty(),
        "P07 requires an actually committed event row; see P07_SOURCE_PRESTAGE"
    );
    assert!(
        source_head > 0,
        "P07 requires a nonzero durable control.head_seq"
    );
    assert!(source_summary["world_identity"].is_object());
    assert!(source_summary["semantic_state_hash"].is_string());
    assert!(source_summary["history_hash"].is_string());
    let (grant, target, prepare_id, stage_id, activation_id) =
        stage_and_admit(&fixture, "p07-semantic-summary");
    let stage_world = stage_world_path(&target);
    let stage_tree_before = file_tree_sha256(&target);
    let stage_summary = world_semantic_summary(&stage_world);
    let business_keys = [
        "world_identity",
        "projection",
        "event_head_seq",
        "semantic_state_hash",
        "history_hash",
        "event_rows",
        "actor_count",
        "npc_count",
        "location_count",
        "table_counts",
        "mirror_rows",
    ];
    for key in business_keys {
        assert_eq!(
            stage_summary[key], source_summary[key],
            "source → staged business content: {key}"
        );
    }
    let report = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-p07-semantic-summary",
    )
    .expect("P07 publication");
    let final_summary = world_semantic_summary(&report.world_db);
    for key in business_keys {
        assert_eq!(
            final_summary[key], source_summary[key],
            "source → published business content: {key}"
        );
    }
    assert_eq!(final_summary["run_state"], "PAUSED");
    assert_eq!(
        file_tree_sha256(&target),
        stage_tree_before,
        "STAGED immutable"
    );
    emit_supplemental_case(
        "P07",
        json!({"case_id":"P07","fixture":"nonempty WP3C MockScenario","seed":0,"event_task":"event-task"}),
        json!({"stage_prepared":true,"source_sealed":true,"final_absent_before_publish":true,
            "independent_source_hash":sha256(&serde_json::to_vec(&source_summary).expect("expected JSON"))}),
        json!({"source_stage_final_business_equal":true,"actor_count":6,"npc_count":5,
            "location_count":3,"event_head_seq_nonzero":true,"semantic_history_hash_nonnull":true,
            "run_state":"PAUSED","staged_tree_immutable":true}),
        json!({"actor_count":final_summary["actor_count"],"npc_count":final_summary["npc_count"],
            "location_count":final_summary["location_count"],"event_head_seq":final_summary["event_head_seq"],
            "semantic_state_hash":final_summary["semantic_state_hash"],"history_hash":final_summary["history_hash"],
            "run_state":final_summary["run_state"],"stage_tree_sha256":file_tree_sha256(&target)}),
        json!({"source_summary":source_summary,"stage_summary":stage_summary,
            "final_summary":final_summary,"source_registry":raw_registry_snapshot(&fixture.source_registry),
            "destination_registry":raw_registry_snapshot(&fixture.destination_registry)}),
        "PASS",
    );
}

#[test]
fn n09_existing_final_conflict_is_not_overwritten_or_claimed() {
    let fixture = fixture("n09");
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "n09");
    let published_dir = published_dir_for(&target, &activation_id);
    fs::create_dir_all(&published_dir).expect("rogue final directory");
    fs::write(published_dir.join("rogue"), b"must remain untouched").expect("rogue final");
    let before_tree = file_tree(&published_dir);
    let before_control = fixture
        .destination_registry
        .read_control()
        .expect("destination control before n09");
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n09",
    )
    .expect_err("deterministic rogue final must fail closed");
    assert!(!error.code().is_empty());
    assert_eq!(file_tree(&published_dir), before_tree);
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control after n09"),
        before_control
    );
}

#[test]
fn n03_different_operation_after_final_is_rejected_without_second_final() {
    let fixture = fixture("n03");
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "n03");
    let first = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n03",
    )
    .expect("first n03 activation");
    let before_control = fixture
        .destination_registry
        .read_control()
        .expect("destination control before competing operation");
    let before_world = fs::read(&first.world_db).expect("world before competing operation");
    let error = publish_managed_destination_activation_verified(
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
        "activation-n03-other",
        "probe-n03-other",
    )
    .expect_err("different operation must not claim an active target");
    assert_eq!(error.code(), "ACTIVATION_RECOVERY_UNCERTAIN");
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control after competing operation"),
        before_control
    );
    assert_eq!(
        fs::read(&first.world_db).expect("world after competing operation"),
        before_world
    );
    assert!(
        fixture
            .destination_registry
            .read_operation("activation-n03-other")
            .expect("competing operation lookup")
            .is_none()
    );
}

#[test]
fn n14_tampered_final_returns_recovery_uncertain_without_repromotion() {
    let fixture = fixture("n14");
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "n14");
    let first = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n14",
    )
    .expect("first n14 activation");
    let before_control = fixture
        .destination_registry
        .read_control()
        .expect("destination control before tamper");
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&first.world_db)
        .expect("open final world for tamper");
    use std::io::Write;
    file.write_all(b"tampered-final")
        .expect("tamper final world");
    file.sync_all().expect("sync tamper");
    drop(file);
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n14",
    )
    .expect_err("tampered final must not be re-promoted");
    assert_eq!(error.code(), "ACTIVATION_RECOVERY_UNCERTAIN");
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control after tamper"),
        before_control
    );
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source control after tamper")
            .state,
        realworld::AuthorityState::Sealed
    );
}

#[test]
fn n14_missing_final_returns_recovery_uncertain_without_new_attempt() {
    let fixture = fixture("n14-missing-final");
    let (grant, target, prepare_id, stage_id, activation_id) =
        stage_and_admit(&fixture, "n14-missing-final");
    let first = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n14-missing-final",
    )
    .expect("initial N14 publication");
    let archived = fixture.target_parent.join("n14-final-archived");
    fs::rename(&first.published_dir, &archived).expect("move final to isolated archive");
    let before_control = fixture
        .destination_registry
        .read_control()
        .expect("destination before retry");
    let before_attempts = activation_attempt_names(&fixture.target_parent);
    let error = publish_managed_destination_activation_verified(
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
        &activation_id,
        "probe-n14-missing-final",
    )
    .expect_err("missing final must fail closed");
    assert_eq!(error.code(), "ACTIVATION_RECOVERY_UNCERTAIN");
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination after retry"),
        before_control
    );
    assert_eq!(
        activation_attempt_names(&fixture.target_parent),
        before_attempts
    );
    assert!(!published_dir_for(&target, &activation_id).exists());
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source after retry")
            .state,
        realworld::AuthorityState::Sealed
    );
    emit_supplemental_case(
        "N14-missing-final",
        json!({"case_id":"N14-missing-final","activation_operation_id":activation_id}),
        json!({"initial_final_published":true,"final_moved_to_isolated_archive":true}),
        json!({"error_code":"ACTIVATION_RECOVERY_UNCERTAIN","new_attempt":false,"source_state":"SEALED"}),
        json!({"error_code":error.code(),"final_present":published_dir_for(&target,&activation_id).exists(),"attempts":activation_attempt_names(&fixture.target_parent)}),
        json!({"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"source_registry":raw_registry_snapshot(&fixture.source_registry),"archived_tree_sha256":file_tree_sha256(&archived)}),
        "PASS",
    );
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
mod fault_matrix {
    use super::*;
    use std::env;

    const REQUIRED_GATES: [&str; 6] = [
        "BEFORE_WORLD_WRITE",
        "AFTER_WORLD_COMMIT_BEFORE_PUBLISH",
        "BEFORE_DIRECTORY_RENAME",
        "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
        "BEFORE_FINAL_REGISTRY_COMMIT",
        "AFTER_FINAL_REGISTRY_COMMIT_BEFORE_RESPONSE",
    ];

    const PENDING_PHASES: [&str; 1] = ["ACTIVATION_PENDING"];
    const FINAL_PHASES: [&str; 2] = ["ACTIVATION_PENDING", "DESTINATION_ACTIVE_PAUSED"];
    const PRE_WORLD_WRITE_FILES: [&str; 1] = ["world.sqlite"];
    const COMPLETE_ATTEMPT_FILES: [&str; 3] = [
        "activation-probe.sqlite",
        "publication_manifest.json",
        "world.sqlite",
    ];

    #[derive(Debug, Clone, Copy)]
    struct FaultCutOracle {
        expected_destination_authority_state: &'static str,
        expected_destination_state: &'static str,
        expected_destination_revision: u64,
        expected_operation_phases: &'static [&'static str],
        expected_final_present: bool,
        expected_attempt_count: usize,
        expected_attempt_files: &'static [&'static str],
        expected_world_commit: bool,
    }

    fn fault_cut_oracle(gate: &str) -> FaultCutOracle {
        match gate {
            "BEFORE_WORLD_WRITE" => FaultCutOracle {
                expected_destination_authority_state: "INACTIVE",
                expected_destination_state: "STAGED",
                expected_destination_revision: 3,
                expected_operation_phases: &PENDING_PHASES,
                expected_final_present: false,
                expected_attempt_count: 1,
                expected_attempt_files: &PRE_WORLD_WRITE_FILES,
                expected_world_commit: false,
            },
            "AFTER_WORLD_COMMIT_BEFORE_PUBLISH" | "BEFORE_DIRECTORY_RENAME" => FaultCutOracle {
                expected_destination_authority_state: "INACTIVE",
                expected_destination_state: "STAGED",
                expected_destination_revision: 3,
                expected_operation_phases: &PENDING_PHASES,
                expected_final_present: false,
                expected_attempt_count: 1,
                expected_attempt_files: &COMPLETE_ATTEMPT_FILES,
                expected_world_commit: true,
            },
            "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY" | "BEFORE_FINAL_REGISTRY_COMMIT" => {
                FaultCutOracle {
                    expected_destination_authority_state: "INACTIVE",
                    expected_destination_state: "STAGED",
                    expected_destination_revision: 3,
                    expected_operation_phases: &PENDING_PHASES,
                    expected_final_present: true,
                    expected_attempt_count: 0,
                    expected_attempt_files: &[],
                    expected_world_commit: true,
                }
            }
            "AFTER_FINAL_REGISTRY_COMMIT_BEFORE_RESPONSE" => FaultCutOracle {
                expected_destination_authority_state: "ACTIVE",
                expected_destination_state: "ACTIVE_PAUSED",
                expected_destination_revision: 4,
                expected_operation_phases: &FINAL_PHASES,
                expected_final_present: true,
                expected_attempt_count: 0,
                expected_attempt_files: &[],
                expected_world_commit: true,
            },
            other => panic!("unknown activation fault gate {other}"),
        }
    }

    fn child_registry(root: &Path, prefix: &str) -> AuthorityRegistry {
        let key = AuthorityKey::new(
            env::var(format!("ACTIVATION_02_CHILD_{prefix}_DEVICE")).expect("child device"),
            env::var(format!("ACTIVATION_02_CHILD_{prefix}_WORLD")).expect("child world"),
            env::var(format!("ACTIVATION_02_CHILD_{prefix}_BRANCH")).expect("child branch"),
        )
        .expect("child authority key");
        AuthorityRegistry::open_existing(root, key).expect("child authority registry")
    }

    fn child_value(name: &str) -> String {
        env::var(name).unwrap_or_else(|_| panic!("missing child environment variable {name}"))
    }

    fn child_path(name: &str) -> PathBuf {
        PathBuf::from(child_value(name))
    }

    fn wait_for_ready(child: &mut Child, ready: &Path) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if ready.is_file() {
                return;
            }
            if let Some(status) = child.try_wait().expect("poll child") {
                let mut stdout = Vec::new();
                let mut stderr = Vec::new();
                if let Some(mut stream) = child.stdout.take() {
                    let _ = stream.read_to_end(&mut stdout);
                }
                if let Some(mut stream) = child.stderr.take() {
                    let _ = stream.read_to_end(&mut stderr);
                }
                panic!(
                    "activation child exited before ready: status={status:?} stdout={} stderr={}",
                    String::from_utf8_lossy(&stdout),
                    String::from_utf8_lossy(&stderr)
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let status = child.wait().expect("collect timed out child");
        panic!("timed out waiting for activation child ready: status={status:?}");
    }

    fn spawn_publish_child(
        fixture: &Fixture,
        target: &Path,
        prepare_id: &str,
        stage_id: &str,
        activation_id: &str,
        probe_id: &str,
        gate: &str,
        ready: &Path,
        release: &Path,
    ) -> Child {
        spawn_publish_child_with_order(
            fixture,
            target,
            prepare_id,
            stage_id,
            activation_id,
            probe_id,
            gate,
            ready,
            release,
            false,
        )
    }

    fn spawn_publish_child_with_order(
        fixture: &Fixture,
        target: &Path,
        prepare_id: &str,
        stage_id: &str,
        activation_id: &str,
        probe_id: &str,
        gate: &str,
        ready: &Path,
        release: &Path,
        reverse_keys: bool,
    ) -> Child {
        let executable = env::current_exe().expect("activation test executable");
        let mut command = Command::new(executable);
        command
            .arg("--exact")
            .arg("fault_matrix::child_publish_activation")
            .arg("--nocapture")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("ACTIVATION_02_CHILD_MODE", "publish")
            .env("ACTIVATION_02_CHILD_ROOT", fixture.source_registry.root())
            .env("ACTIVATION_02_CHILD_WORLD_DB", &fixture.world)
            .env("ACTIVATION_02_CHILD_CANDIDATE", &fixture.candidate)
            .env("ACTIVATION_02_CHILD_TARGET", target)
            .env("ACTIVATION_02_CHILD_PREPARE", prepare_id)
            .env("ACTIVATION_02_CHILD_STAGE", stage_id)
            .env("ACTIVATION_02_CHILD_ACTIVATION", activation_id)
            .env("ACTIVATION_02_CHILD_PROBE", probe_id)
            .env(
                "ACTIVATION_02_CHILD_SOURCE_SEALING",
                &fixture.source_sealing_operation_id,
            )
            .env(
                "ACTIVATION_02_CHILD_SOURCE_SEALED",
                &fixture.source_sealed_operation_id,
            )
            .env(
                "ACTIVATION_02_CHILD_SOURCE_DEVICE",
                fixture.source_registry.key().device_instance_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_SOURCE_WORLD",
                fixture.source_registry.key().world_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_SOURCE_BRANCH",
                fixture.source_registry.key().branch_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_DESTINATION_DEVICE",
                fixture.destination_registry.key().device_instance_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_DESTINATION_WORLD",
                fixture.destination_registry.key().world_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_DESTINATION_BRANCH",
                fixture.destination_registry.key().branch_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_REVERSE_KEYS",
                if reverse_keys { "1" } else { "0" },
            )
            .env("WP5B4C2C4_ACTIVATION_FAULT_GATE", gate)
            .env("WP5B4C2C4_ACTIVATION_FAULT_READY", ready)
            .env("WP5B4C2C4_ACTIVATION_FAULT_RELEASE", release);
        command.spawn().expect("spawn activation child")
    }

    fn spawn_open_paths_child(fixture: &Fixture, world_db: &Path, result: &Path) -> Child {
        let executable = env::current_exe().expect("activation test executable");
        Command::new(executable)
            .args(["--exact", "fault_matrix::child_open_paths", "--nocapture"])
            .env("ACTIVATION_02_CHILD_MODE", "open")
            .env("ACTIVATION_02_CHILD_ROOT", fixture.source_registry.root())
            .env("ACTIVATION_02_CHILD_WORLD_DB", world_db)
            .env(
                "ACTIVATION_02_CHILD_DESTINATION_DEVICE",
                fixture.destination_registry.key().device_instance_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_DESTINATION_WORLD",
                fixture.destination_registry.key().world_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_DESTINATION_BRANCH",
                fixture.destination_registry.key().branch_id(),
            )
            .env("ACTIVATION_02_CHILD_RESULT", result)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn open-path child")
    }

    fn spawn_source_read_child(fixture: &Fixture, result: &Path) -> Child {
        let executable = env::current_exe().expect("activation test executable");
        Command::new(executable)
            .args(["--exact", "fault_matrix::child_read_source", "--nocapture"])
            .env("ACTIVATION_02_CHILD_MODE", "source-read")
            .env("ACTIVATION_02_CHILD_ROOT", fixture.source_registry.root())
            .env(
                "ACTIVATION_02_CHILD_SOURCE_DEVICE",
                fixture.source_registry.key().device_instance_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_SOURCE_WORLD",
                fixture.source_registry.key().world_id(),
            )
            .env(
                "ACTIVATION_02_CHILD_SOURCE_BRANCH",
                fixture.source_registry.key().branch_id(),
            )
            .env("ACTIVATION_02_CHILD_RESULT", result)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn source-read child")
    }

    fn orphan_attempts(parent: &Path) -> Vec<String> {
        let mut names = fs::read_dir(parent)
            .expect("activation parent")
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.starts_with(".rw-activation-attempt-").then_some(name)
            })
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    fn orphan_attempt_paths(parent: &Path) -> Vec<PathBuf> {
        let mut paths = fs::read_dir(parent)
            .expect("activation parent")
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.starts_with(".rw-activation-attempt-")
                    .then_some(entry.path())
            })
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    fn raw_authority_snapshot(registry: &AuthorityRegistry, operation_id: &str) -> Value {
        let connection =
            Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("raw authority registry");
        let control = connection
            .query_row(
                "SELECT source_state,destination_state,writer_generation,revision
                 FROM writer_control WHERE id=0",
                [],
                |row| {
                    Ok(json!({
                        "authority_state": row.get::<_, String>(0)?,
                        "destination_state": row.get::<_, String>(1)?,
                        "writer_generation": row.get::<_, String>(2)?,
                        "revision": row.get::<_, String>(3)?,
                    }))
                },
            )
            .expect("raw writer control");
        let phases = connection
            .prepare(
                "SELECT phase FROM transfer_operations
                 WHERE operation_id=?1 ORDER BY phase",
            )
            .expect("raw operation phases")
            .query_map(params![operation_id], |row| row.get::<_, String>(0))
            .expect("raw operation rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("raw operation phases");
        let all_operations = connection
            .prepare(
                "SELECT operation_id,phase,writer_generation,revision,request_digest
                 FROM transfer_operations ORDER BY operation_id,phase",
            )
            .expect("raw operation inventory")
            .query_map([], |row| {
                Ok(json!({
                    "operation_id": row.get::<_, String>(0)?,
                    "phase": row.get::<_, String>(1)?,
                    "writer_generation": row.get::<_, String>(2)?,
                    "revision": row.get::<_, String>(3)?,
                    "request_digest": row.get::<_, String>(4)?,
                }))
            })
            .expect("raw operation inventory rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("raw operation inventory");
        json!({
            "control": control,
            "operation_phases": phases,
            "all_operations": all_operations,
        })
    }

    #[test]
    fn child_publish_activation() {
        if env::var("ACTIVATION_02_CHILD_MODE").ok().as_deref() != Some("publish") {
            return;
        }
        let root = child_path("ACTIVATION_02_CHILD_ROOT");
        let (source_registry, destination_registry) =
            if env::var("ACTIVATION_02_CHILD_REVERSE_KEYS").ok().as_deref() == Some("1") {
                let destination = child_registry(&root, "DESTINATION");
                let source = child_registry(&root, "SOURCE");
                (source, destination)
            } else {
                (
                    child_registry(&root, "SOURCE"),
                    child_registry(&root, "DESTINATION"),
                )
            };
        let grant = issue_managed_transfer_grant_verified(
            &child_path("ACTIVATION_02_CHILD_WORLD_DB"),
            &child_path("ACTIVATION_02_CHILD_CANDIDATE"),
            &source_registry,
            &child_value("ACTIVATION_02_CHILD_SOURCE_SEALING"),
            &child_value("ACTIVATION_02_CHILD_SOURCE_SEALED"),
            destination_registry
                .read_control()
                .expect("child destination control")
                .destination_offer
                .expect("child destination offer"),
        )
        .expect("child grant");
        let result = publish_managed_destination_activation_verified(
            &child_path("ACTIVATION_02_CHILD_WORLD_DB"),
            &child_path("ACTIVATION_02_CHILD_CANDIDATE"),
            &source_registry,
            &destination_registry,
            &child_value("ACTIVATION_02_CHILD_SOURCE_SEALING"),
            &child_value("ACTIVATION_02_CHILD_SOURCE_SEALED"),
            &grant,
            &child_value("ACTIVATION_02_CHILD_PREPARE"),
            &child_path("ACTIVATION_02_CHILD_TARGET"),
            &child_value("ACTIVATION_02_CHILD_STAGE"),
            &child_value("ACTIVATION_02_CHILD_ACTIVATION"),
            &child_value("ACTIVATION_02_CHILD_PROBE"),
        );
        fs::write(
            child_path("WP5B4C2C4_ACTIVATION_FAULT_RELEASE"),
            b"child completed",
        )
        .expect("child release marker");
        result.expect("child activation after fault gate");
    }

    #[test]
    fn child_open_paths() {
        if env::var("ACTIVATION_02_CHILD_MODE").ok().as_deref() != Some("open") {
            return;
        }
        let root = child_path("ACTIVATION_02_CHILD_ROOT");
        let destination_registry = child_registry(&root, "DESTINATION");
        let world_db = child_path("ACTIVATION_02_CHILD_WORLD_DB");
        let managed = Runtime::open_managed(&world_db, destination_registry)
            .map(|runtime| runtime.status().expect("managed child status").run_state)
            .map_err(|error| error.code().to_owned());
        let legacy = Runtime::open(&world_db)
            .map(|_| "OPENED".to_owned())
            .map_err(|error| error.code().to_owned());
        fs::write(
            child_path("ACTIVATION_02_CHILD_RESULT"),
            serde_json::to_vec(&json!({"managed":managed,"legacy":legacy}))
                .expect("open child result JSON"),
        )
        .expect("write open child result");
    }

    #[test]
    fn child_read_source() {
        if env::var("ACTIVATION_02_CHILD_MODE").ok().as_deref() != Some("source-read") {
            return;
        }
        let root = child_path("ACTIVATION_02_CHILD_ROOT");
        let source_registry = child_registry(&root, "SOURCE");
        let result = source_registry
            .read_control()
            .map(|control| {
                json!({
                    "state": format!("{:?}", control.state),
                    "destination_state": format!("{:?}", control.destination_state),
                    "revision": control.revision,
                })
            })
            .map_err(|error| error.code().to_owned());
        fs::write(
            child_path("ACTIVATION_02_CHILD_RESULT"),
            serde_json::to_vec(&result).expect("source child result JSON"),
        )
        .expect("write source child result");
    }

    #[test]
    fn k01_before_pair_locks_kill_recovers_in_a_new_child() {
        let fixture = fixture("k01-before-pair-locks");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "k01-before-pair-locks");
        let ready = fixture.root.join("k01-ready");
        let release = fixture.root.join("k01-release");
        let mut killed = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-k01-before-pair-locks",
            "BEFORE_PAIR_LOCKS",
            &ready,
            &release,
        );
        wait_for_ready(&mut killed, &ready);
        let stage_before = file_tree_sha256(&target);
        let before = raw_registry_snapshot(&fixture.destination_registry);
        let killed_pid = killed.id();
        killed.kill().expect("kill before pair locks child");
        let killed_output = killed.wait_with_output().expect("wait K01 child");
        assert!(!killed_output.status.success());
        assert_eq!(file_tree_sha256(&target), stage_before);
        assert_eq!(raw_registry_snapshot(&fixture.destination_registry), before);
        assert!(activation_attempt_names(&fixture.target_parent).is_empty());
        assert!(!published_dir_for(&target, &activation_id).exists());

        let recovery_ready = fixture.root.join("k01-recovery-ready");
        let recovery_release = fixture.root.join("k01-recovery-release");
        let mut recovery = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-k01-before-pair-locks",
            "NO_GATE",
            &recovery_ready,
            &recovery_release,
        );
        let recovery_pid = recovery.id();
        let recovery_output = recovery
            .wait_with_output()
            .expect("wait K01 recovery child");
        assert!(
            recovery_output.status.success(),
            "new recovery child failed"
        );
        assert_eq!(
            fixture
                .destination_registry
                .read_operation(&activation_id)
                .expect("K01 operation")
                .expect("K01 final")
                .phase,
            TransferPhase::DestinationActivePaused
        );
        assert_eq!(
            fixture
                .destination_registry
                .read_control()
                .expect("K01 control")
                .revision,
            4
        );
        emit_supplemental_case(
            "K01",
            json!({"case_id":"K01","gate":"BEFORE_PAIR_LOCKS","activation_operation_id":activation_id}),
            json!({"child_pid":killed_pid,"ready":true,"killed":true,"source_state":"SEALED","destination_state":"STAGED"}),
            json!({"post_kill":"STAGED_PENDING_NO_FINAL","recovery":"new_child","final_revision_delta":1}),
            json!({"killed_exit":killed_output.status.code(),"recovery_pid":recovery_pid,"recovery_exit":recovery_output.status.code(),"final_phase":"DESTINATION_ACTIVE_PAUSED"}),
            json!({"pre_kill_registry":before,"post_kill_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":file_tree_sha256(&target),"recovery_stdout":String::from_utf8_lossy(&recovery_output.stdout),"recovery_stderr":String::from_utf8_lossy(&recovery_output.stderr)}),
            "PASS",
        );
        let _ = grant;
    }

    #[test]
    fn c01_same_id_two_publish_children_have_one_final_and_one_revision() {
        let fixture = fixture("c01-same-id");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "c01-same-id");
        let ready_a = fixture.root.join("c01-a-ready");
        let release_a = fixture.root.join("c01-a-release");
        let mut first = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-c01-same-id",
            "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
            &ready_a,
            &release_a,
        );
        let first_pid = first.id();
        wait_for_ready(&mut first, &ready_a);
        let ready_b = fixture.root.join("c01-b-ready");
        let release_b = fixture.root.join("c01-b-release");
        let mut second = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-c01-same-id",
            "NO_GATE",
            &ready_b,
            &release_b,
        );
        let second_pid = second.id();
        thread::sleep(Duration::from_millis(300));
        let held = raw_registry_snapshot(&fixture.destination_registry);
        assert_eq!(held["control"]["destination_state"], "STAGED");
        first.kill().expect("kill first same-id child");
        let first_output = first.wait_with_output().expect("wait first same-id child");
        let second_output = second
            .wait_with_output()
            .expect("wait second same-id child");
        assert!(!first_output.status.success());
        let recovered = if second_output.status.success() {
            "second-child".to_owned()
        } else {
            publish_managed_destination_activation_verified(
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
                &activation_id,
                "probe-c01-same-id",
            )
            .expect("same-id parent recovery")
            .destination_state
            .to_owned()
        };
        let final_dirs = fs::read_dir(&fixture.target_parent)
            .expect("published parent")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("rw-published-")
            })
            .count();
        let final_operation = fixture
            .destination_registry
            .read_operation(&activation_id)
            .expect("C01 operation")
            .expect("C01 final");
        assert_eq!(final_dirs, 1);
        assert_eq!(
            final_operation.phase,
            TransferPhase::DestinationActivePaused
        );
        assert_eq!(
            fixture
                .destination_registry
                .read_control()
                .expect("C01 control")
                .revision,
            4
        );
        emit_supplemental_case(
            "C01",
            json!({"case_id":"C01","activation_operation_id":activation_id,"two_children":true}),
            json!({"first_child_gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY","same_pending":true}),
            json!({"one_final":true,"one_active_paused_operation":true,"revision_delta":1,"source_state":"SEALED"}),
            json!({"first_pid":first_pid,"second_pid":second_pid,"first_exit":first_output.status.code(),"second_exit":second_output.status.code(),"recovery_path":recovered,"final_dirs":final_dirs,"destination_revision":fixture.destination_registry.read_control().expect("C01 revision").revision}),
            json!({"held_registry":held,"final_registry":raw_registry_snapshot(&fixture.destination_registry),"first_stdout":String::from_utf8_lossy(&first_output.stdout),"first_stderr":String::from_utf8_lossy(&first_output.stderr),"second_stdout":String::from_utf8_lossy(&second_output.stdout),"second_stderr":String::from_utf8_lossy(&second_output.stderr)}),
            "PASS",
        );
    }

    #[test]
    fn c02_different_id_cannot_claim_second_final() {
        let fixture = fixture("c02-different-id");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "c02-different-id");
        let ready_a = fixture.root.join("c02-a-ready");
        let release_a = fixture.root.join("c02-a-release");
        let mut first = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-c02-different-id",
            "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
            &ready_a,
            &release_a,
        );
        let first_pid = first.id();
        wait_for_ready(&mut first, &ready_a);
        let competing_id = "activation-c02-other";
        let ready_b = fixture.root.join("c02-b-ready");
        let release_b = fixture.root.join("c02-b-release");
        let mut second = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            competing_id,
            "probe-c02-b",
            "NO_GATE",
            &ready_b,
            &release_b,
        );
        let competitor_pid = second.id();
        thread::sleep(Duration::from_millis(300));
        let held = raw_registry_snapshot(&fixture.destination_registry);
        first.kill().expect("kill C02 first child");
        let first_output = first.wait_with_output().expect("wait C02 first child");
        let second_output = second
            .wait_with_output()
            .expect("wait C02 competitor child");
        assert!(!first_output.status.success());
        assert!(
            !second_output.status.success(),
            "different id must be rejected"
        );
        let recovered = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-c02-different-id",
        )
        .expect("C02 recover original id");
        assert_eq!(recovered.destination_state, "ACTIVE_PAUSED");
        assert!(!published_dir_for(&target, competing_id).exists());
        assert_eq!(
            fixture
                .destination_registry
                .read_control()
                .expect("C02 revision")
                .revision,
            4
        );
        emit_supplemental_case(
            "C02",
            json!({"case_id":"C02","winner_activation_id":activation_id,"competing_activation_id":competing_id}),
            json!({"same_stage":true,"first_child_gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY"}),
            json!({"only_winner_final":true,"different_id_rejected":true,"source_state":"SEALED"}),
            json!({"first_pid":first_pid,"competitor_pid":competitor_pid,"first_exit":first_output.status.code(),"competitor_exit":second_output.status.code(),"competitor_final":published_dir_for(&target,competing_id).exists(),"winner_state":recovered.destination_state}),
            json!({"held_registry":held,"final_registry":raw_registry_snapshot(&fixture.destination_registry),"competitor_stdout":String::from_utf8_lossy(&second_output.stdout),"competitor_stderr":String::from_utf8_lossy(&second_output.stderr)}),
            "PASS",
        );
    }

    #[test]
    fn c03_reverse_key_construction_has_one_ordered_winner_without_deadlock() {
        let fixture = fixture("c03-reverse-key-order");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "c03-reverse-key-order");
        let ready = fixture.root.join("c03-ready");
        let release = fixture.root.join("c03-release");
        let mut publisher = spawn_publish_child_with_order(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-c03-reverse-key-order",
            "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
            &ready,
            &release,
            true,
        );
        let publisher_pid = publisher.id();
        wait_for_ready(&mut publisher, &ready);
        let held = raw_registry_snapshot(&fixture.destination_registry);
        assert_eq!(held["control"]["destination_state"], "STAGED");
        publisher.kill().expect("kill reverse-key publisher");
        let publisher_output = publisher
            .wait_with_output()
            .expect("wait reverse-key publisher");
        assert!(!publisher_output.status.success());
        let recovered = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-c03-reverse-key-order",
        )
        .expect("reverse-key recovery");
        assert_eq!(recovered.destination_state, "ACTIVE_PAUSED");
        assert_eq!(
            fixture
                .destination_registry
                .read_control()
                .expect("C03 revision")
                .revision,
            4
        );
        emit_supplemental_case(
            "C03",
            json!({"case_id":"C03","reverse_key_construction":true,"activation_operation_id":activation_id}),
            json!({"publisher_child_gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY","source_state":"SEALED"}),
            json!({"no_deadlock":true,"one_final":true,"source_not_unsealed":true}),
            json!({"publisher_pid":publisher_pid,"publisher_exit":publisher_output.status.code(),"recovery_state":recovered.destination_state}),
            json!({"held_registry":held,"final_registry":raw_registry_snapshot(&fixture.destination_registry),"publisher_stdout":String::from_utf8_lossy(&publisher_output.stdout),"publisher_stderr":String::from_utf8_lossy(&publisher_output.stderr)}),
            "PASS",
        );
    }

    #[test]
    fn c06_legal_source_read_competition_never_unseals_source() {
        let fixture = fixture("c06-source-read-competition");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "c06-source-read-competition");
        let ready = fixture.root.join("c06-ready");
        let release = fixture.root.join("c06-release");
        let mut publisher = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-c06-source-read-competition",
            "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
            &ready,
            &release,
        );
        let publisher_pid = publisher.id();
        wait_for_ready(&mut publisher, &ready);
        let source_result = fixture.root.join("c06-source-result.json");
        let mut reader = spawn_source_read_child(&fixture, &source_result);
        let reader_pid = reader.id();
        thread::sleep(Duration::from_millis(300));
        let held = raw_registry_snapshot(&fixture.source_registry);
        assert_eq!(held["control"]["authority_state"], "SEALED");
        publisher.kill().expect("kill C06 publisher");
        let publisher_output = publisher.wait_with_output().expect("wait C06 publisher");
        let reader_output = reader.wait_with_output().expect("wait C06 reader");
        assert!(!publisher_output.status.success());
        assert!(reader_output.status.success());
        let reader_value: Value =
            serde_json::from_slice(&fs::read(&source_result).expect("C06 source result"))
                .expect("C06 source result JSON");
        let recovered = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-c06-source-read-competition",
        )
        .expect("C06 recovery");
        assert_eq!(recovered.destination_state, "ACTIVE_PAUSED");
        assert_eq!(reader_value["Ok"]["state"], "Sealed");
        emit_supplemental_case(
            "C06",
            json!({"case_id":"C06","legal_source_read_child":true,"activation_operation_id":activation_id}),
            json!({"publisher_holds_pair_locks":true,"source_state":"SEALED"}),
            json!({"no_deadlock":true,"reader_observes_sealed":true,"source_not_unsealed":true}),
            json!({"publisher_pid":publisher_pid,"reader_pid":reader_pid,"publisher_exit":publisher_output.status.code(),"reader_exit":reader_output.status.code(),"reader":reader_value,"recovery_state":recovered.destination_state}),
            json!({"held_source_registry":held,"final_source_registry":raw_registry_snapshot(&fixture.source_registry),"final_destination_registry":raw_registry_snapshot(&fixture.destination_registry),"reader_stdout":String::from_utf8_lossy(&reader_output.stdout),"reader_stderr":String::from_utf8_lossy(&reader_output.stderr)}),
            "PASS",
        );
    }

    #[test]
    fn k08_new_process_opens_active_paused_final_without_receipt_response() {
        let fixture = fixture("k08-active-reopen");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "k08-active-reopen");
        let report = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-k08-active-reopen",
        )
        .expect("K08 initial publication");
        let final_world = report.world_db.clone();
        let result = fixture.root.join("k08-open-result.json");
        let mut child = spawn_open_paths_child(&fixture, &final_world, &result);
        let pid = child.id();
        let output = child.wait_with_output().expect("K08 child wait");
        assert!(output.status.success());
        let value: Value = serde_json::from_slice(&fs::read(&result).expect("K08 result"))
            .expect("K08 result JSON");
        assert_eq!(value["managed"]["Ok"], "PAUSED");
        assert_eq!(value["legacy"]["Err"], "AUTHORITY_REQUIRED");
        assert_eq!(
            fixture
                .source_registry
                .read_control()
                .expect("K08 source")
                .state,
            realworld::AuthorityState::Sealed
        );
        emit_supplemental_case(
            "K08",
            json!({"case_id":"K08","activation_operation_id":activation_id,"receipt_response_retained":false}),
            json!({"final_state":"ACTIVE_PAUSED","source_state":"SEALED"}),
            json!({"new_process_managed_open":"PAUSED","legacy_open":"AUTHORITY_REQUIRED","source_release":"unsupported"}),
            value.clone(),
            json!({"child_pid":pid,"child_exit":output.status.code(),"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"stdout":String::from_utf8_lossy(&output.stdout),"stderr":String::from_utf8_lossy(&output.stderr)}),
            "PASS",
        );
    }

    #[test]
    fn p04_published_before_final_registry_denies_managed_and_legacy_open() {
        let fixture = fixture("p04-write-right");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "p04-write-right");
        let ready = fixture.root.join("p04-ready");
        let release = fixture.root.join("p04-release");
        let mut publisher = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-p04-write-right",
            "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
            &ready,
            &release,
        );
        let publisher_pid = publisher.id();
        wait_for_ready(&mut publisher, &ready);
        let published_dir = published_dir_for(&target, &activation_id);
        let world_db = published_dir.join("world.sqlite");
        assert!(world_db.is_file(), "published world must exist at the cut");
        let stage_before = file_tree(&target);
        let before_registry = raw_registry_snapshot(&fixture.destination_registry);
        let open_result = fixture.root.join("p04-open-result.json");
        let mut opener = spawn_open_paths_child(&fixture, &world_db, &open_result);
        let opener_pid = opener.id();
        thread::sleep(Duration::from_millis(300));
        assert!(
            opener.try_wait().expect("open child status").is_none(),
            "independent open child must not turn a lock timeout into a false rejection"
        );
        let held_registry = raw_registry_snapshot(&fixture.destination_registry);
        assert_eq!(held_registry["control"]["authority_state"], "INACTIVE");
        assert_eq!(held_registry["control"]["destination_state"], "STAGED");
        assert_eq!(held_registry, before_registry);
        assert_eq!(file_tree(&target), stage_before);
        assert_eq!(
            fixture
                .source_registry
                .read_control()
                .expect("source at cut")
                .state,
            realworld::AuthorityState::Sealed
        );
        publisher.kill().expect("kill publication holder");
        let publisher_output = publisher.wait_with_output().expect("publisher wait");
        assert!(
            !publisher_output.status.success(),
            "cut child must be killed"
        );
        let opener_output = opener.wait_with_output().expect("open child wait");
        assert!(
            opener_output.status.success(),
            "open child must report results"
        );
        let opens: Value = serde_json::from_slice(&fs::read(&open_result).expect("open result"))
            .expect("open result JSON");
        let managed_code = opens["managed"].get("Err").and_then(Value::as_str);
        let legacy_code = opens["legacy"].get("Err").and_then(Value::as_str);
        assert!(
            managed_code.is_some(),
            "managed open must be rejected explicitly: {opens}"
        );
        assert!(
            legacy_code.is_some(),
            "legacy open must be rejected explicitly: {opens}"
        );
        assert_ne!(managed_code, Some("SQLITE_BUSY"));
        assert_ne!(legacy_code, Some("SQLITE_BUSY"));
        let recovered = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-p04-write-right",
        )
        .expect("recover after P04 cut");
        assert_eq!(recovered.destination_state, "ACTIVE_PAUSED");
        emit_supplemental_case(
            "P04/C05",
            json!({"case_id":"P04/C05","gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY","activation_operation_id":activation_id}),
            json!({"publisher_child_holds_pair_locks":true,"target_registry":"STAGED","source_state":"SEALED"}),
            json!({"managed_open":"explicit_rejection","legacy_open":"explicit_rejection","world_and_registry_unchanged_while_held":true,"final_not_claimed_until_registry_commit":true}),
            json!({"managed_error":managed_code,"legacy_error":legacy_code,"publisher_pid":publisher_pid,"opener_pid":opener_pid,"publisher_exit":publisher_output.status.code(),"recovery_state":recovered.destination_state}),
            json!({"before_registry":before_registry,"held_registry":held_registry,"stage_tree_sha256":file_tree_sha256(&target),"source_registry":raw_registry_snapshot(&fixture.source_registry),"destination_registry":raw_registry_snapshot(&fixture.destination_registry),"publisher_stdout":String::from_utf8_lossy(&publisher_output.stdout),"publisher_stderr":String::from_utf8_lossy(&publisher_output.stderr)}),
            "PASS",
        );
    }

    #[test]
    fn n10_orphan_attempt_sidecars_do_not_poison_a_fresh_retry() {
        let fixture = fixture("n10-orphan-sidecars");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "n10-orphan-sidecars");
        let ready = fixture.root.join("n10-ready");
        let release = fixture.root.join("n10-release");
        let mut child = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-n10-orphan-sidecars",
            "AFTER_WORLD_COMMIT_BEFORE_PUBLISH",
            &ready,
            &release,
        );
        wait_for_ready(&mut child, &ready);
        let child_pid = child.id();
        child.kill().expect("kill N10 publisher");
        let child_output = child.wait_with_output().expect("wait N10 publisher");
        assert!(!child_output.status.success());
        let orphan_paths = orphan_attempt_paths(&fixture.target_parent);
        assert_eq!(orphan_paths.len(), 1);
        let orphan = &orphan_paths[0];
        let orphan_before_pollution = file_tree_sha256(orphan);
        let orphan_world = orphan.join("world.sqlite");
        for suffix in ["-wal", "-shm", "-journal"] {
            fs::write(
                PathBuf::from(format!("{}{}", orphan_world.display(), suffix)),
                format!("N10 orphan pollution {suffix}").as_bytes(),
            )
            .expect("write N10 orphan sidecar");
        }
        let polluted_orphan_tree = file_tree_sha256(orphan);
        let stage_before = file_tree_sha256(&target);
        let registry_before = raw_registry_snapshot(&fixture.destination_registry);
        let report = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-n10-orphan-sidecars",
        )
        .expect("fresh retry after polluted orphan");
        assert_eq!(report.destination_state, "ACTIVE_PAUSED");
        assert_eq!(file_tree_sha256(&target), stage_before);
        assert_eq!(
            raw_registry_snapshot(&fixture.destination_registry)["control"]["revision"],
            "4"
        );
        assert!(report.published_dir.is_dir());
        no_sqlite_sidecars(&report.world_db);
        assert!(orphan.is_dir());
        assert_eq!(file_tree_sha256(orphan), polluted_orphan_tree);
        assert_ne!(polluted_orphan_tree, orphan_before_pollution);
        emit_supplemental_case(
            "N10",
            json!({"case_id":"N10","activation_operation_id":activation_id,"fault_gate":"AFTER_WORLD_COMMIT_BEFORE_PUBLISH"}),
            json!({"killed_child":true,"orphan_attempt_count":1,"orphan_sidecars":["-wal","-shm","-journal"]}),
            json!({"fresh_retry_succeeds":true,"orphan_preserved":true,"final_has_no_sidecars":true,"destination_state":"ACTIVE_PAUSED"}),
            json!({"child_pid":child_pid,"child_exit":child_output.status.code(),"recovery_state":report.destination_state,"final_world":report.world_db.display().to_string(),"orphan_preserved":orphan.is_dir(),"orphan_sidecars_preserved":polluted_orphan_tree.keys().filter(|name| name.contains("-wal") || name.contains("-shm") || name.contains("-journal")).cloned().collect::<Vec<_>>()}),
            json!({"pre_retry_registry":registry_before,"post_retry_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":stage_before,"orphan_before_pollution":orphan_before_pollution,"orphan_after_pollution":polluted_orphan_tree,"final_tree_sha256":file_tree_sha256(&report.published_dir)}),
            "PASS",
        );
    }

    #[test]
    fn n11_final_probe_tamper_keeps_registry_staged_and_rejects_recovery() {
        let fixture = fixture("n11-final-probe-tamper");
        let (grant, target, prepare_id, stage_id, activation_id) =
            stage_and_admit(&fixture, "n11-final-probe-tamper");
        let ready = fixture.root.join("n11-ready");
        let release = fixture.root.join("n11-release");
        let mut child = spawn_publish_child(
            &fixture,
            &target,
            &prepare_id,
            &stage_id,
            &activation_id,
            "probe-n11-final-probe-tamper",
            "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
            &ready,
            &release,
        );
        wait_for_ready(&mut child, &ready);
        let final_dir = published_dir_for(&target, &activation_id);
        let stage_before = file_tree_sha256(&target);
        let registry_before = raw_registry_snapshot(&fixture.destination_registry);
        fs::remove_file(final_dir.join("activation-probe.sqlite")).expect("delete final probe");
        let final_after_tamper = file_tree_sha256(&final_dir);
        let child_pid = child.id();
        child.kill().expect("kill N11 publisher");
        let child_output = child.wait_with_output().expect("wait N11 publisher");
        assert!(!child_output.status.success());
        let error = publish_managed_destination_activation_verified(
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
            &activation_id,
            "probe-n11-final-probe-tamper",
        )
        .expect_err("tampered final probe must reject recovery");
        assert!(!error.code().is_empty());
        assert_eq!(
            raw_registry_snapshot(&fixture.destination_registry),
            registry_before
        );
        assert_eq!(file_tree_sha256(&target), stage_before);
        assert_eq!(orphan_attempt_paths(&fixture.target_parent).len(), 0);
        assert!(final_dir.is_dir());
        assert!(!final_dir.join("activation-probe.sqlite").exists());
        assert_eq!(
            fixture
                .source_registry
                .read_control()
                .expect("N11 source")
                .state,
            realworld::AuthorityState::Sealed
        );
        emit_supplemental_case(
            "N11",
            json!({"case_id":"N11","activation_operation_id":activation_id,"tamper":"delete_final_activation_probe"}),
            json!({"gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY","registry_state":"STAGED","final_present":true}),
            json!({"recovery_rejected":true,"registry_remains_staged":true,"new_attempt":false,"source_state":"SEALED"}),
            json!({"child_pid":child_pid,"child_exit":child_output.status.code(),"error_code":error.code(),"final_present":final_dir.exists(),"probe_present":final_dir.join("activation-probe.sqlite").exists()}),
            json!({"pre_tamper_registry":registry_before,"post_rejection_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":stage_before,"final_tree_sha256":final_after_tamper,"child_stdout":String::from_utf8_lossy(&child_output.stdout),"child_stderr":String::from_utf8_lossy(&child_output.stderr)}),
            "PASS",
        );
    }

    #[test]
    fn n12_final_material_tamper_classes_are_rejected_without_promotion() {
        {
            let fixture = fixture("n12-world-control");
            let (grant, target, prepare_id, stage_id, activation_id) =
                stage_and_admit(&fixture, "n12-world-control");
            let ready = fixture.root.join("n12-world-ready");
            let release = fixture.root.join("n12-world-release");
            let mut child = spawn_publish_child(
                &fixture,
                &target,
                &prepare_id,
                &stage_id,
                &activation_id,
                "probe-n12-world-control",
                "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
                &ready,
                &release,
            );
            wait_for_ready(&mut child, &ready);
            let final_dir = published_dir_for(&target, &activation_id);
            let final_world = final_dir.join("world.sqlite");
            let stage_before = file_tree_sha256(&target);
            let registry_before = raw_registry_snapshot(&fixture.destination_registry);
            let connection = Connection::open(&final_world).expect("final world write");
            let raw: String = connection
                .query_row("SELECT json FROM control WHERE id=0", [], |row| row.get(0))
                .expect("final control JSON");
            let mut control: Value = serde_json::from_str(&raw).expect("final control value");
            control["run_state"] = json!("RUNNING");
            connection
                .execute(
                    "UPDATE control SET json=?1 WHERE id=0",
                    params![control.to_string()],
                )
                .expect("tamper final world control");
            drop(connection);
            let final_after_tamper = file_tree_sha256(&final_dir);
            let child_pid = child.id();
            child.kill().expect("kill N12 world child");
            let child_output = child.wait_with_output().expect("wait N12 world child");
            assert!(!child_output.status.success());
            let error = publish_managed_destination_activation_verified(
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
                &activation_id,
                "probe-n12-world-control",
            )
            .expect_err("world control tamper must reject recovery");
            assert!(!error.code().is_empty());
            assert_eq!(
                raw_registry_snapshot(&fixture.destination_registry),
                registry_before
            );
            assert_eq!(file_tree_sha256(&target), stage_before);
            assert_eq!(orphan_attempt_paths(&fixture.target_parent).len(), 0);
            emit_supplemental_case(
                "N12-world-control",
                json!({"case_id":"N12-world-control","tamper":"final_world.control.run_state"}),
                json!({"gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY","registry_state":"STAGED"}),
                json!({"recovery_rejected":true,"registry_remains_staged":true,"source_state":"SEALED"}),
                json!({"child_pid":child_pid,"child_exit":child_output.status.code(),"error_code":error.code()}),
                json!({"pre_tamper_registry":registry_before,"post_rejection_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":stage_before,"final_tree_sha256":final_after_tamper}),
                "PASS",
            );
        }
        {
            let fixture = fixture_with_external("n12-external", true);
            let (grant, target, prepare_id, stage_id, activation_id) =
                stage_and_admit(&fixture, "n12-external");
            let ready = fixture.root.join("n12-external-ready");
            let release = fixture.root.join("n12-external-release");
            let mut child = spawn_publish_child(
                &fixture,
                &target,
                &prepare_id,
                &stage_id,
                &activation_id,
                "probe-n12-external",
                "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
                &ready,
                &release,
            );
            wait_for_ready(&mut child, &ready);
            let final_dir = published_dir_for(&target, &activation_id);
            let external = final_dir.join("world.wp3c-registry.sqlite");
            let stage_before = file_tree_sha256(&target);
            let registry_before = raw_registry_snapshot(&fixture.destination_registry);
            let connection = Connection::open(&external).expect("final external write");
            let raw: String = connection
                .query_row(
                    "SELECT json FROM registry_branches WHERE branch_id='branch-baseline'",
                    [],
                    |row| row.get(0),
                )
                .expect("final external branch JSON");
            let mut branch: Value = serde_json::from_str(&raw).expect("final external branch");
            branch["status"] = json!("BROKEN");
            connection
                .execute(
                    "UPDATE registry_branches SET json=?1 WHERE branch_id='branch-baseline'",
                    params![branch.to_string()],
                )
                .expect("tamper final external branch");
            drop(connection);
            let final_after_tamper = file_tree_sha256(&final_dir);
            let child_pid = child.id();
            child.kill().expect("kill N12 external child");
            let child_output = child.wait_with_output().expect("wait N12 external child");
            assert!(!child_output.status.success());
            let error = publish_managed_destination_activation_verified(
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
                &activation_id,
                "probe-n12-external",
            )
            .expect_err("external registry tamper must reject recovery");
            assert!(!error.code().is_empty());
            assert_eq!(
                raw_registry_snapshot(&fixture.destination_registry),
                registry_before
            );
            assert_eq!(file_tree_sha256(&target), stage_before);
            assert_eq!(orphan_attempt_paths(&fixture.target_parent).len(), 0);
            emit_supplemental_case(
                "N12-external-registry",
                json!({"case_id":"N12-external-registry","tamper":"final_external_branch.status"}),
                json!({"gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY","registry_state":"STAGED"}),
                json!({"recovery_rejected":true,"registry_remains_staged":true,"source_state":"SEALED"}),
                json!({"child_pid":child_pid,"child_exit":child_output.status.code(),"error_code":error.code()}),
                json!({"pre_tamper_registry":registry_before,"post_rejection_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":stage_before,"final_tree_sha256":final_after_tamper}),
                "PASS",
            );
        }
        {
            let fixture = fixture("n12-probe-row");
            let (grant, target, prepare_id, stage_id, activation_id) =
                stage_and_admit(&fixture, "n12-probe-row");
            let ready = fixture.root.join("n12-probe-ready");
            let release = fixture.root.join("n12-probe-release");
            let mut child = spawn_publish_child(
                &fixture,
                &target,
                &prepare_id,
                &stage_id,
                &activation_id,
                "probe-n12-probe-row",
                "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY",
                &ready,
                &release,
            );
            wait_for_ready(&mut child, &ready);
            let final_dir = published_dir_for(&target, &activation_id);
            let probe = final_dir.join("activation-probe.sqlite");
            let stage_before = file_tree_sha256(&target);
            let registry_before = raw_registry_snapshot(&fixture.destination_registry);
            let connection = Connection::open(&probe).expect("final probe write");
            connection
                .execute("UPDATE probe_control SET status='BROKEN' WHERE id=0", [])
                .expect("tamper final probe row");
            drop(connection);
            let final_after_tamper = file_tree_sha256(&final_dir);
            let child_pid = child.id();
            child.kill().expect("kill N12 probe child");
            let child_output = child.wait_with_output().expect("wait N12 probe child");
            assert!(!child_output.status.success());
            let error = publish_managed_destination_activation_verified(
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
                &activation_id,
                "probe-n12-probe-row",
            )
            .expect_err("probe row tamper must reject recovery");
            assert!(!error.code().is_empty());
            assert_eq!(
                raw_registry_snapshot(&fixture.destination_registry),
                registry_before
            );
            assert_eq!(file_tree_sha256(&target), stage_before);
            assert_eq!(orphan_attempt_paths(&fixture.target_parent).len(), 0);
            emit_supplemental_case(
                "N12-probe-row",
                json!({"case_id":"N12-probe-row","tamper":"final_probe_control.status"}),
                json!({"gate":"AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY","registry_state":"STAGED"}),
                json!({"recovery_rejected":true,"registry_remains_staged":true,"source_state":"SEALED"}),
                json!({"child_pid":child_pid,"child_exit":child_output.status.code(),"error_code":error.code()}),
                json!({"pre_tamper_registry":registry_before,"post_rejection_registry":raw_registry_snapshot(&fixture.destination_registry),"stage_tree_sha256":stage_before,"final_tree_sha256":final_after_tamper}),
                "PASS",
            );
        }
    }

    #[test]
    fn p03_real_process_kill_fault_matrix_recovers_each_required_window() {
        for (index, gate) in REQUIRED_GATES.iter().enumerate() {
            let label = format!("k{:02}", index + 2);
            let fixture = fixture(&label);
            let (grant, target, prepare_id, stage_id, activation_id) =
                stage_and_admit(&fixture, &label);
            let probe_id = format!("probe-{label}");
            let stage_db_name = file_tree(&target)
                .keys()
                .find(|name| name.starts_with("world.stage."))
                .cloned()
                .expect("stage world database");
            let stage_control_before = raw_control(&target.join(&stage_db_name));
            let input_stage_tree = file_tree_sha256(&target);
            let oracle = fault_cut_oracle(gate);
            let input_oracle = json!({
                "case_id": gate,
                "activation_operation_id": activation_id,
                "source_authority_state": "SEALED",
                "source_destination_state": "EMPTY",
                "stage_control": stage_control_before,
                "stage_tree_sha256": input_stage_tree,
                "expected_post_kill": {
                    "destination_authority_state": oracle.expected_destination_authority_state,
                    "destination_state": oracle.expected_destination_state,
                    "destination_revision": oracle.expected_destination_revision,
                    "operation_phases": oracle.expected_operation_phases,
                    "final_present": oracle.expected_final_present,
                    "attempt_count": oracle.expected_attempt_count,
                    "attempt_files": oracle.expected_attempt_files,
                    "world_commit": oracle.expected_world_commit,
                },
            });
            let input_sha256 = sha256(&serde_json::to_vec(&input_oracle).expect("oracle bytes"));
            let ready = fixture.root.join(format!("{label}-ready"));
            let release = fixture.root.join(format!("{label}-release"));
            let mut child = spawn_publish_child(
                &fixture,
                &target,
                &prepare_id,
                &stage_id,
                &activation_id,
                &probe_id,
                gate,
                &ready,
                &release,
            );
            let pid = child.id();
            wait_for_ready(&mut child, &ready);
            let killed_at = Instant::now();
            child.kill().expect("kill activation child");
            let output = child
                .wait_with_output()
                .expect("wait killed activation child");
            eprintln!(
                "ACTIVATION_02_CRASH_EVIDENCE {}",
                serde_json::to_string(&json!({
                    "case_id": gate,
                    "pid": pid,
                    "ready": ready.display().to_string(),
                    "ready_contents": fs::read_to_string(&ready).expect("ready contents"),
                    "input_sha256": input_sha256,
                    "killed": true,
                    "wait_code": output.status.code(),
                    "kill_elapsed_ms": killed_at.elapsed().as_millis().to_string(),
                    "stdout": String::from_utf8_lossy(&output.stdout),
                    "stderr": String::from_utf8_lossy(&output.stderr),
                }))
                .expect("crash evidence JSON")
            );
            assert!(!output.status.success(), "fault child must be killed");

            let pre_recovery_source = fixture
                .source_registry
                .read_control()
                .expect("source control after child kill");
            let pre_recovery_destination = fixture
                .destination_registry
                .read_control()
                .expect("destination control after child kill");
            let pre_recovery_operation = fixture
                .destination_registry
                .read_operation(&activation_id)
                .expect("activation operation after child kill");
            let observed_source = raw_authority_snapshot(&fixture.source_registry, &activation_id);
            let observed_destination =
                raw_authority_snapshot(&fixture.destination_registry, &activation_id);
            assert_eq!(observed_source["control"]["authority_state"], "SEALED");
            assert_eq!(observed_source["control"]["destination_state"], "EMPTY");
            assert_eq!(
                observed_destination["control"]["authority_state"],
                oracle.expected_destination_authority_state
            );
            assert_eq!(
                observed_destination["control"]["destination_state"],
                oracle.expected_destination_state
            );
            assert_eq!(
                observed_destination["control"]["revision"],
                oracle.expected_destination_revision.to_string()
            );
            assert_eq!(
                observed_destination["operation_phases"],
                json!(oracle.expected_operation_phases)
            );
            let mut observed_operation_ids = observed_destination["all_operations"]
                .as_array()
                .expect("raw destination operation inventory")
                .iter()
                .map(|row| {
                    json!({
                        "operation_id": row["operation_id"],
                        "phase": row["phase"],
                    })
                })
                .collect::<Vec<_>>();
            observed_operation_ids.sort_by_key(Value::to_string);
            let mut expected_operation_ids = vec![
                json!({
                    "operation_id": "destination-offer-activation-p01",
                    "phase": "DESTINATION_OFFERED",
                }),
                json!({
                    "operation_id": stage_id,
                    "phase": "DESTINATION_STAGED",
                }),
                json!({
                    "operation_id": activation_id,
                    "phase": "ACTIVATION_PENDING",
                }),
            ];
            if oracle.expected_final_present
                && oracle.expected_destination_authority_state == "ACTIVE"
            {
                expected_operation_ids.push(json!({
                    "operation_id": activation_id,
                    "phase": "DESTINATION_ACTIVE_PAUSED",
                }));
            }
            expected_operation_ids.sort_by_key(Value::to_string);
            assert_eq!(observed_operation_ids, expected_operation_ids);
            assert_eq!(file_tree_sha256(&target), input_stage_tree);

            let orphan_paths = orphan_attempt_paths(&fixture.target_parent);
            assert_eq!(orphan_paths.len(), oracle.expected_attempt_count);
            let mut attempt_trees = Vec::new();
            for attempt in &orphan_paths {
                let attempt_tree = file_tree_sha256(attempt);
                let attempt_names = attempt_tree.keys().cloned().collect::<Vec<_>>();
                let expected_names = oracle
                    .expected_attempt_files
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>();
                assert_eq!(attempt_names, expected_names);
                let attempt_world = attempt.join("world.sqlite");
                if oracle.expected_world_commit {
                    assert_eq!(raw_control(&attempt_world)["run_state"], "PAUSED");
                    assert_eq!(raw_control(&attempt_world)["writer_state"], "ACTIVE");
                } else {
                    assert_eq!(raw_control(&attempt_world), stage_control_before);
                }
                attempt_trees.push(json!({
                    "path": attempt.display().to_string(),
                    "files_sha256": attempt_tree,
                }));
            }
            let expected_published_dir = published_dir_for(&target, &activation_id);
            assert_eq!(
                expected_published_dir.is_dir(),
                oracle.expected_final_present
            );
            let final_tree = if oracle.expected_final_present {
                let tree = file_tree_sha256(&expected_published_dir);
                let names = tree.keys().cloned().collect::<Vec<_>>();
                let mut expected_final_names = vec![
                    "activation-probe.sqlite".to_owned(),
                    "publication_manifest.json".to_owned(),
                    "world.sqlite".to_owned(),
                ];
                expected_final_names.sort();
                assert_eq!(names, expected_final_names);
                assert_eq!(
                    raw_control(&expected_published_dir.join("world.sqlite"))["run_state"],
                    "PAUSED"
                );
                assert_eq!(
                    raw_control(&expected_published_dir.join("world.sqlite"))["writer_state"],
                    "ACTIVE"
                );
                tree
            } else {
                BTreeMap::new()
            };
            eprintln!(
                "ACTIVATION_02_POST_KILL {}",
                serde_json::to_string(&json!({
                    "case_id": gate,
                    "input_sha256": input_sha256,
                    "oracle": input_oracle,
                    "source_state": format!("{:?}", pre_recovery_source.state),
                    "destination_state": format!("{:?}", pre_recovery_destination.destination_state),
                    "destination_revision": pre_recovery_destination.revision,
                    "activation_phase": pre_recovery_operation.as_ref().map(|op| format!("{:?}", op.phase)),
                    "raw_source_registry": observed_source,
                    "raw_destination_registry": observed_destination,
                    "orphan_attempts": orphan_attempts(&fixture.target_parent),
                    "attempt_trees": attempt_trees,
                    "published_dir": expected_published_dir.display().to_string(),
                    "published_tree_sha256": final_tree,
                    "stage_tree_sha256": input_stage_tree,
                }))
                .expect("post-kill evidence JSON")
            );

            let independent_recovery = matches!(
                *gate,
                "AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY"
                    | "AFTER_FINAL_REGISTRY_COMMIT_BEFORE_RESPONSE"
            );
            let (
                recovered_published_dir,
                recovered_world_db,
                recovered_destination_state,
                recovered_world_run_state,
                recovery_evidence,
            ) = if independent_recovery {
                let recovery_ready = fixture.root.join(format!("{label}-recovery-ready"));
                let recovery_release = fixture.root.join(format!("{label}-recovery-release"));
                let recovery = spawn_publish_child(
                    &fixture,
                    &target,
                    &prepare_id,
                    &stage_id,
                    &activation_id,
                    &probe_id,
                    "NO_GATE",
                    &recovery_ready,
                    &recovery_release,
                );
                let recovery_pid = recovery.id();
                let recovery_output = recovery
                    .wait_with_output()
                    .expect("wait independent recovery child");
                assert!(
                    recovery_output.status.success(),
                    "independent recovery child failed: stdout={} stderr={}",
                    String::from_utf8_lossy(&recovery_output.stdout),
                    String::from_utf8_lossy(&recovery_output.stderr)
                );
                let published_dir = published_dir_for(&target, &activation_id);
                let world_db = published_dir.join("world.sqlite");
                let world_run_state = raw_control(&world_db)["run_state"]
                    .as_str()
                    .expect("recovered world run state")
                    .to_owned();
                (
                    published_dir,
                    world_db,
                    "ACTIVE_PAUSED".to_owned(),
                    world_run_state,
                    json!({
                        "mode": "new_child",
                        "pid": recovery_pid,
                        "exit_code": recovery_output.status.code(),
                        "stdout": String::from_utf8_lossy(&recovery_output.stdout),
                        "stderr": String::from_utf8_lossy(&recovery_output.stderr),
                    }),
                )
            } else {
                let report = publish_managed_destination_activation_verified(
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
                    &activation_id,
                    &probe_id,
                )
                .expect("activation recovery after real process kill");
                (
                    report.published_dir,
                    report.world_db,
                    report.destination_state,
                    report.world_run_state,
                    json!({"mode":"parent_process","exit_code":null}),
                )
            };
            assert_eq!(recovered_destination_state, "ACTIVE_PAUSED");
            assert_eq!(recovered_world_run_state, "PAUSED");
            assert_eq!(
                fixture
                    .destination_registry
                    .read_operation(&activation_id)
                    .expect("recovered activation operation")
                    .expect("recovered final operation")
                    .phase,
                TransferPhase::DestinationActivePaused
            );
            assert!(recovered_published_dir.is_dir());
            eprintln!(
                "ACTIVATION_02_RECOVERY_EVIDENCE {}",
                serde_json::to_string(&json!({
                    "case_id": gate,
                    "published_dir": recovered_published_dir.display().to_string(),
                    "world_db": recovered_world_db.display().to_string(),
                    "source_state": format!("{:?}", fixture.source_registry.read_control().expect("source after recovery").state),
                    "destination_state": format!("{:?}", fixture.destination_registry.read_control().expect("destination after recovery").destination_state),
                    "final_operation": format!("{:?}", fixture.destination_registry.read_operation(&activation_id).expect("final operation lookup").expect("final operation").phase),
                    "attempts_after_recovery": orphan_attempts(&fixture.target_parent),
                    "world_file_family": ["world.sqlite", "world.sqlite-wal", "world.sqlite-shm", "world.sqlite-journal"],
                    "recovery": recovery_evidence,
                }))
                .expect("recovery evidence JSON")
            );
        }
    }
}
