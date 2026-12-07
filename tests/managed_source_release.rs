#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::{BoundedCommand, ManagedChild};

use realworld::bundle::{
    ExportOptions, export_managed_source, finalize_managed_source_seal,
    issue_managed_transfer_grant_verified,
};
use realworld::bundle_import::{
    ManagedSourceReleaseReport, ManagedTargetActivationReport,
    admit_managed_destination_activation_verified, bind_managed_destination_stage_verified,
    prepare_managed_destination_verified, publish_managed_destination_activation_verified,
    release_managed_source_verified,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    DestinationBootstrap, DestinationOffer, MockEffect, MockScenario, MockTaskSpec, Runtime,
    TransferEvidence, TransferPhase, TransitionRequest,
};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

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
        "realworld-wp5b4c2c4-release-{label}-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&root).expect("fixture root");
    let world = root.join("world.sqlite");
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
    let mut runtime = Runtime::create_administration_scenario(&world, 0, scenario).expect("world");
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

    let source_key = AuthorityKey::new("device-wp5b4c2c4-release-source", world_id, branch_id)
        .expect("source key");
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
        "device-wp5b4c2c4-release-target",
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
    let source_sealing_operation_id = "source-sealing-release-r01".to_owned();
    let offer = DestinationOffer::new(
        "transfer-release-r01",
        source_key.device_instance_id(),
        "device-wp5b4c2c4-release-target",
        "offer-release-r01",
        source_key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    destination_registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-release-r01", 1, 0, json!({}))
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
                json!({"reason":"source release r01"}),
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
    let source_sealed_operation_id = "source-sealed-release-r01".to_owned();
    finalize_managed_source_seal(
        &world,
        &candidate,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .expect("source seal");

    let target_parent = std::env::temp_dir().join(format!(
        "realworld-wp5b4c2c4-release-target-{label}-{}-{}",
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

fn stage_and_admit(
    fixture: &Fixture,
    label: &str,
) -> (realworld::TransferGrant, PathBuf, String, String, String) {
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

fn stage_and_publish(
    fixture: &Fixture,
    label: &str,
) -> (
    realworld::TransferGrant,
    PathBuf,
    String,
    String,
    String,
    ManagedTargetActivationReport,
) {
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(fixture, label);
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
        &format!("probe-{label}"),
    )
    .expect("publish activation");
    (grant, target, prepare_id, stage_id, activation_id, report)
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

fn published_dir_for(target: &Path, activation_operation_id: &str) -> PathBuf {
    let digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(activation_operation_id.as_bytes()))
    );
    target
        .parent()
        .expect("target parent")
        .join(format!("rw-published-{digest}"))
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

fn child_env_value(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing child env {name}"))
}

fn write_child_grant(fixture: &Fixture, grant: &realworld::TransferGrant) -> PathBuf {
    let path = fixture.root.join("child-grant.json");
    fs::write(&path, serde_json::to_vec(grant).expect("child grant JSON")).expect("child grant");
    path
}

fn spawn_release_child(
    fixture: &Fixture,
    grant_path: &Path,
    target: &Path,
    prepare_id: &str,
    stage_id: &str,
    activation_id: &str,
    probe_id: &str,
    release_id: &str,
    result_path: &Path,
    gate: Option<(&str, &Path, &Path)>,
) -> ManagedChild {
    let authority_root = fixture.source_registry.root().to_path_buf();
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .args(["--exact", "source_release_child", "--nocapture"])
        .env("SOURCE_RELEASE_CHILD", "1")
        .env("SOURCE_RELEASE_CHILD_GRANT", grant_path)
        .env("SOURCE_RELEASE_CHILD_SOURCE_DB", &fixture.world)
        .env("SOURCE_RELEASE_CHILD_CANDIDATE", &fixture.candidate)
        .env("SOURCE_RELEASE_CHILD_AUTHORITY_ROOT", &authority_root)
        .env("SOURCE_RELEASE_CHILD_TARGET", target)
        .env("SOURCE_RELEASE_CHILD_PREPARE", prepare_id)
        .env("SOURCE_RELEASE_CHILD_STAGE", stage_id)
        .env("SOURCE_RELEASE_CHILD_ACTIVATION", activation_id)
        .env("SOURCE_RELEASE_CHILD_PROBE", probe_id)
        .env("SOURCE_RELEASE_CHILD_RELEASE", release_id)
        .env(
            "SOURCE_RELEASE_CHILD_SEALING",
            &fixture.source_sealing_operation_id,
        )
        .env(
            "SOURCE_RELEASE_CHILD_SEALED",
            &fixture.source_sealed_operation_id,
        )
        .env("SOURCE_RELEASE_CHILD_RESULT", result_path)
        .env(
            "SOURCE_RELEASE_CHILD_SOURCE_INSTANCE",
            fixture.source_registry.key().device_instance_id(),
        )
        .env(
            "SOURCE_RELEASE_CHILD_TARGET_INSTANCE",
            fixture.destination_registry.key().device_instance_id(),
        )
        .env(
            "SOURCE_RELEASE_CHILD_WORLD",
            fixture.source_registry.key().world_id(),
        )
        .env(
            "SOURCE_RELEASE_CHILD_BRANCH",
            fixture.source_registry.key().branch_id(),
        );
    if let Some((selected, ready, release)) = gate {
        command
            .env("WP5B4C2C4_SOURCE_RELEASE_FAULT_GATE", selected)
            .env("WP5B4C2C4_SOURCE_RELEASE_FAULT_READY", ready)
            .env("WP5B4C2C4_SOURCE_RELEASE_FAULT_RELEASE", release);
    } else {
        command
            .env_remove("WP5B4C2C4_SOURCE_RELEASE_FAULT_GATE")
            .env_remove("WP5B4C2C4_SOURCE_RELEASE_FAULT_READY")
            .env_remove("WP5B4C2C4_SOURCE_RELEASE_FAULT_RELEASE");
    }
    command.spawn_bounded().expect("spawn source release child")
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn wait_for_file(path: &Path) {
    for _ in 0..500 {
        if path.is_file() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {}", path.display());
}

fn child_result(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("child result")).expect("child result JSON")
}

#[test]
fn r01_first_release_is_source_released_with_durable_activation_evidence() {
    let fixture = fixture("r01");
    let (grant, target, prepare_id, stage_id, activation_id, activation) =
        stage_and_publish(&fixture, "r01");
    let destination_before = raw_registry_snapshot(&fixture.destination_registry);
    let stage_before = file_tree(&target);
    let source_world_before = fs::read(&fixture.world).expect("source world before");
    let release_id = "release-r01";

    let report: ManagedSourceReleaseReport = release_managed_source_verified(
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
        "probe-r01",
        release_id,
    )
    .expect("source release");

    assert_eq!(report.release_operation_id, release_id);
    assert_eq!(report.transfer_id, grant.binding.transfer_id);
    assert_eq!(report.source_state, "RELEASED");
    assert_eq!(report.destination_state, "ACTIVE_PAUSED");
    assert_eq!(report.activation_receipt, activation.activation_receipt);
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source control")
            .state,
        realworld::AuthorityState::Released
    );
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("destination control")
            .destination_state,
        realworld::DestinationState::ActivePaused
    );
    assert_eq!(
        raw_registry_snapshot(&fixture.destination_registry),
        destination_before
    );
    assert_eq!(file_tree(&target), stage_before);
    assert_eq!(
        fs::read(&fixture.world).expect("source world after"),
        source_world_before
    );
    assert_eq!(
        fixture
            .source_registry
            .read_operation(release_id)
            .expect("release operation read")
            .expect("release operation")
            .phase,
        TransferPhase::SourceReleased
    );

    let connection = Connection::open_with_flags(
        fixture.source_registry.path(),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("source registry read");
    let raw_receipt: String = connection
        .query_row(
            "SELECT receipt_json FROM transfer_operations
             WHERE operation_id=?1 AND phase='SOURCE_RELEASED'",
            params![release_id],
            |row| row.get(0),
        )
        .expect("release receipt");
    let evidence: TransferEvidence = serde_json::from_str(&raw_receipt).expect("typed receipt");
    assert_eq!(
        evidence,
        TransferEvidence::Release(report.activation_receipt.clone())
    );

    let source_write = Runtime::open_managed(&fixture.world, fixture.source_registry.clone());
    let source_write_error = match source_write {
        Ok(_) => panic!("released source must not reopen for managed writes"),
        Err(error) => error,
    };
    assert_eq!(source_write_error.code(), "REGISTRY_STATE");
}

#[test]
fn r02_same_release_id_returns_the_durable_original_without_mutation() {
    let fixture = fixture("r02");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "r02");
    let first = release_managed_source_verified(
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
        "probe-r02",
        "release-r02",
    )
    .expect("first release");
    let source_before = raw_registry_snapshot(&fixture.source_registry);
    let destination_before = raw_registry_snapshot(&fixture.destination_registry);
    let stage_before = file_tree(&target);
    let retry = release_managed_source_verified(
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
        "probe-r02",
        "release-r02",
    )
    .expect("durable retry");
    assert_eq!(retry, first);
    assert_eq!(
        raw_registry_snapshot(&fixture.source_registry),
        source_before
    );
    assert_eq!(
        raw_registry_snapshot(&fixture.destination_registry),
        destination_before
    );
    assert_eq!(file_tree(&target), stage_before);
}

#[test]
fn r03_same_release_id_retry_does_not_revalidate_mutable_target_world() {
    let fixture = fixture("r03");
    let (grant, target, prepare_id, stage_id, activation_id, activation) =
        stage_and_publish(&fixture, "r03");
    let first = release_managed_source_verified(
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
        "probe-r03",
        "release-r03",
    )
    .expect("first release");
    let mut managed =
        Runtime::open_managed(&activation.world_db, fixture.destination_registry.clone())
            .expect("managed target reopen");
    let _ = managed.run().expect("target run");
    managed.pause("user").expect("target pause");
    drop(managed);
    let retry = release_managed_source_verified(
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
        "probe-r03",
        "release-r03",
    )
    .expect("mutable-world durable retry");
    assert_eq!(retry, first);
}

#[test]
fn r04_wrong_retry_inputs_are_idempotency_fail_closed() {
    let fixture = fixture("r04");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "r04");
    release_managed_source_verified(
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
        "probe-r04",
        "release-r04",
    )
    .expect("first release");
    let source_before = raw_registry_snapshot(&fixture.source_registry);
    let error = release_managed_source_verified(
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
        "probe-r04-tampered",
        "release-r04",
    )
    .expect_err("different persisted probe binding must fail");
    assert_eq!(error.code(), "ACTIVATION_RECOVERY_UNCERTAIN");
    assert_eq!(
        raw_registry_snapshot(&fixture.source_registry),
        source_before
    );
}

#[test]
fn r05_different_release_id_cannot_create_a_second_source_release() {
    let fixture = fixture("r05");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "r05");
    release_managed_source_verified(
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
        "probe-r05",
        "release-r05",
    )
    .expect("first release");
    let source_before = raw_registry_snapshot(&fixture.source_registry);
    let error = release_managed_source_verified(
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
        "probe-r05",
        "release-r05-second",
    )
    .expect_err("second release id must fail");
    assert_eq!(error.code(), "IDEMPOTENCY_MISMATCH");
    assert_eq!(
        raw_registry_snapshot(&fixture.source_registry),
        source_before
    );
}

#[test]
fn r06_first_release_rejects_a_mutated_target_artifact() {
    let fixture = fixture("r06");
    let (grant, target, prepare_id, stage_id, activation_id, activation) =
        stage_and_publish(&fixture, "r06");
    let mut managed =
        Runtime::open_managed(&activation.world_db, fixture.destination_registry.clone())
            .expect("managed target reopen");
    let _ = managed.run().expect("target run");
    managed.pause("user").expect("target pause");
    drop(managed);
    let error = release_managed_source_verified(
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
        "probe-r06",
        "release-r06",
    )
    .expect_err("mutable first-release target must fail closed");
    assert_eq!(error.code(), "SOURCE_RELEASE_REQUIRES_PRISTINE_TARGET");
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source control")
            .state,
        realworld::AuthorityState::Sealed
    );
}

#[test]
fn n01_staged_or_pending_destination_without_durable_final_is_rejected() {
    let fixture = fixture("n01");
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "n01");
    let error = release_managed_source_verified(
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
        "probe-n01",
        "release-n01",
    )
    .expect_err("missing target must fail before release");
    assert_eq!(error.code(), "REGISTRY_STATE");
}

#[test]
fn n02_caller_constructed_receipt_cannot_authorize_legacy_source_release() {
    let fixture = fixture("n02");
    let control = fixture
        .source_registry
        .read_control()
        .expect("source control");
    let fake_receipt = realworld::ActivationReceipt::new(
        fixture.offer.transfer_id.clone(),
        "activation-n02",
        fixture.offer.source_instance_id.clone(),
        fixture.offer.destination_instance_id.clone(),
        fixture.offer.branch_id.clone(),
        fixture.offer.offer_nonce.clone(),
        control.writer_generation,
        fixture.offer.target_generation,
        1,
        "probe-n02",
        format!("sha256:{}", "0".repeat(64)),
        format!("sha256:{}", "1".repeat(64)),
        format!("sha256:{}", "2".repeat(64)),
    )
    .expect("fake receipt shape");
    let binding = realworld::TransferBinding::new(
        fixture.offer.transfer_id.clone(),
        fixture.offer.source_instance_id.clone(),
        fixture.offer.destination_instance_id.clone(),
        fixture.offer.branch_id.clone(),
        fixture.offer.offer_nonce.clone(),
        control.writer_generation,
        fixture.offer.target_generation,
    )
    .expect("binding");
    let request = TransitionRequest::new_with_binding(
        "legacy-release-n02",
        control.writer_generation,
        control.revision,
        binding,
        json!({"legacy":true}),
    )
    .expect("legacy request");
    let error = fixture
        .source_registry
        .release_source(&request, fake_receipt)
        .expect_err("legacy public release remains sealed");
    assert_eq!(error.code(), "AUTHORITY_OPERATION_UNSUPPORTED");
}

#[test]
fn n03_destination_final_receipt_tamper_is_fail_closed() {
    let fixture = fixture("n03");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "n03");
    let connection = Connection::open(fixture.destination_registry.path()).expect("destination");
    connection
        .execute(
            "UPDATE transfer_operations SET receipt_json=?1
             WHERE operation_id=?2 AND phase='DESTINATION_ACTIVE_PAUSED'",
            params!["{\"tampered\":true}", activation_id],
        )
        .expect("tamper receipt");
    let error = release_managed_source_verified(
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
        "release-n03",
    )
    .expect_err("tampered final receipt");
    assert_eq!(error.code(), "CORRUPT_STATE");
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source control")
            .state,
        realworld::AuthorityState::Sealed
    );
}

#[test]
fn n04_wrong_authority_scope_and_parent_alias_are_rejected() {
    let fixture = fixture("n04");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "n04");
    let same_registry_error = release_managed_source_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.source_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_id,
        &target,
        &stage_id,
        &activation_id,
        "probe-n04",
        "release-n04",
    )
    .expect_err("same authority must fail");
    assert_eq!(same_registry_error.code(), "UNSUPPORTED_AUTHORITY_SCOPE");
    let parent = target.parent().expect("target parent");
    let parent_alias = parent
        .join("..")
        .join(parent.file_name().expect("parent name"))
        .join(target.file_name().expect("target name"));
    let alias_error = release_managed_source_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        &prepare_id,
        &parent_alias,
        &stage_id,
        &activation_id,
        "probe-n04",
        "release-n04-alias",
    )
    .expect_err("parent alias must fail");
    assert_eq!(alias_error.code(), "STAGED_PROOF_INVALID");
}

#[test]
fn n05_non_sealed_source_state_is_rejected_fail_closed() {
    let fixture = fixture("n05");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "n05");
    let connection = Connection::open(fixture.source_registry.path()).expect("source");
    connection
        .execute(
            "UPDATE writer_control SET source_state='ACTIVE' WHERE id=0",
            [],
        )
        .expect("tamper source state");
    drop(connection);
    let error = release_managed_source_verified(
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
        "probe-n05",
        "release-n05",
    )
    .expect_err("non-sealed source must fail closed");
    assert_eq!(error.code(), "CORRUPT_STATE");
}

#[test]
fn n06_stage_file_family_tamper_is_rejected_before_source_commit() {
    let fixture = fixture("n06");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "n06");
    let stage_db = stage_world_path(&target);
    let mut bytes = fs::read(&stage_db).expect("stage bytes");
    bytes.push(0);
    fs::write(&stage_db, bytes).expect("tamper stage bytes");
    let error = release_managed_source_verified(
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
        "probe-n06",
        "release-n06",
    )
    .expect_err("tampered stage must fail");
    assert_eq!(error.code(), "STAGED_PROOF_INVALID");
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("source control")
            .state,
        realworld::AuthorityState::Sealed
    );
}

#[test]
fn n07_published_manifest_tamper_requires_pristine_target() {
    let fixture = fixture("n07");
    let (grant, target, prepare_id, stage_id, activation_id, activation) =
        stage_and_publish(&fixture, "n07");
    fs::write(
        activation.published_dir.join("publication_manifest.json"),
        b"{}",
    )
    .expect("tamper manifest");
    let error = release_managed_source_verified(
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
        "probe-n07",
        "release-n07",
    )
    .expect_err("tampered manifest must fail");
    assert_eq!(error.code(), "SOURCE_RELEASE_REQUIRES_PRISTINE_TARGET");
}

#[test]
fn n08_wrong_activation_or_probe_id_is_rejected_without_source_revision_change() {
    let fixture = fixture("n08");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "n08");
    let before = raw_registry_snapshot(&fixture.source_registry);
    let error = release_managed_source_verified(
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
        "activation-n08-wrong",
        "probe-n08",
        "release-n08",
    )
    .expect_err("wrong activation id");
    assert_eq!(error.code(), "ACTIVATION_RECOVERY_UNCERTAIN");
    assert_eq!(raw_registry_snapshot(&fixture.source_registry), before);
    assert_ne!(activation_id, "activation-n08-wrong");
}

#[test]
fn n10_legacy_source_open_remains_denied_before_and_after_release() {
    let fixture = fixture("n10");
    let before = Runtime::open(&fixture.world).expect_err("legacy source open before release");
    assert_eq!(before.code(), "AUTHORITY_REQUIRED");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "n10");
    release_managed_source_verified(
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
        "probe-n10",
        "release-n10",
    )
    .expect("release");
    let after = Runtime::open_managed(&fixture.world, fixture.source_registry.clone())
        .expect_err("managed source remains denied after release");
    assert_eq!(after.code(), "REGISTRY_STATE");
}

#[test]
fn n09_same_release_id_different_request_is_rejected_without_second_owner() {
    let fixture = fixture("n09");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "n09");
    release_managed_source_verified(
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
        "release-n09",
    )
    .expect("first release");
    let before = raw_registry_snapshot(&fixture.source_registry);
    let error = release_managed_source_verified(
        &fixture.world,
        &fixture.candidate,
        &fixture.source_registry,
        &fixture.destination_registry,
        &fixture.source_sealing_operation_id,
        &fixture.source_sealed_operation_id,
        &grant,
        "prepare-n09-different",
        &target,
        &stage_id,
        &activation_id,
        "probe-n09",
        "release-n09",
    )
    .expect_err("same id different request");
    assert_eq!(error.code(), "ACTIVATION_RECOVERY_UNCERTAIN");
    assert_eq!(raw_registry_snapshot(&fixture.source_registry), before);
}

#[test]
fn source_release_child() {
    if std::env::var("SOURCE_RELEASE_CHILD").ok().as_deref() != Some("1") {
        return;
    }
    let grant: realworld::TransferGrant = serde_json::from_slice(
        &fs::read(child_env_value("SOURCE_RELEASE_CHILD_GRANT")).expect("child grant"),
    )
    .expect("child grant parse");
    let authority_root = child_env_value("SOURCE_RELEASE_CHILD_AUTHORITY_ROOT");
    let world = child_env_value("SOURCE_RELEASE_CHILD_WORLD");
    let branch = child_env_value("SOURCE_RELEASE_CHILD_BRANCH");
    let source_key = AuthorityKey::new(
        child_env_value("SOURCE_RELEASE_CHILD_SOURCE_INSTANCE"),
        world.clone(),
        branch.clone(),
    )
    .expect("child source key");
    let destination_key = AuthorityKey::new(
        child_env_value("SOURCE_RELEASE_CHILD_TARGET_INSTANCE"),
        world,
        branch,
    )
    .expect("child destination key");
    let source_registry = AuthorityRegistry::open_existing(&authority_root, source_key)
        .expect("child source registry");
    let destination_registry = AuthorityRegistry::open_existing(&authority_root, destination_key)
        .expect("child destination registry");
    let result = release_managed_source_verified(
        child_env_value("SOURCE_RELEASE_CHILD_SOURCE_DB"),
        child_env_value("SOURCE_RELEASE_CHILD_CANDIDATE"),
        &source_registry,
        &destination_registry,
        &child_env_value("SOURCE_RELEASE_CHILD_SEALING"),
        &child_env_value("SOURCE_RELEASE_CHILD_SEALED"),
        &grant,
        &child_env_value("SOURCE_RELEASE_CHILD_PREPARE"),
        child_env_value("SOURCE_RELEASE_CHILD_TARGET"),
        &child_env_value("SOURCE_RELEASE_CHILD_STAGE"),
        &child_env_value("SOURCE_RELEASE_CHILD_ACTIVATION"),
        &child_env_value("SOURCE_RELEASE_CHILD_PROBE"),
        &child_env_value("SOURCE_RELEASE_CHILD_RELEASE"),
    );
    let value = match result {
        Ok(report) => json!({"ok":true,"source_revision":report.source_revision}),
        Err(error) => json!({"ok":false,"code":error.code()}),
    };
    fs::write(
        child_env_value("SOURCE_RELEASE_CHILD_RESULT"),
        serde_json::to_vec(&value).expect("child result bytes"),
    )
    .expect("child result write");
}

#[test]
fn c01_same_release_id_competing_processes_linearize_once() {
    let fixture = fixture("c01");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "c01");
    let grant_path = write_child_grant(&fixture, &grant);
    let result_one = fixture.root.join("c01-child-one.json");
    let result_two = fixture.root.join("c01-child-two.json");
    let mut child_one = spawn_release_child(
        &fixture,
        &grant_path,
        &target,
        &prepare_id,
        &stage_id,
        &activation_id,
        "probe-c01",
        "release-c01",
        &result_one,
        None,
    );
    let mut child_two = spawn_release_child(
        &fixture,
        &grant_path,
        &target,
        &prepare_id,
        &stage_id,
        &activation_id,
        "probe-c01",
        "release-c01",
        &result_two,
        None,
    );
    let status_one = child_one.wait().expect("child one wait");
    let status_two = child_two.wait().expect("child two wait");
    assert!(status_one.success());
    assert!(status_two.success());
    let one = child_result(&result_one);
    let two = child_result(&result_two);
    eprintln!(
        "SOURCE_RELEASE_CONCURRENCY {}",
        serde_json::to_string(&json!({
            "case_id":"C01",
            "child_one_exit":status_one.code(),
            "child_two_exit":status_two.code(),
            "child_one":one,
            "child_two":two,
        }))
        .expect("C01 evidence")
    );
    assert!(one["ok"].as_bool().unwrap_or(false));
    assert!(two["ok"].as_bool().unwrap_or(false));
    let source = raw_registry_snapshot(&fixture.source_registry);
    let source_release_count = source["operations"]
        .as_array()
        .expect("source operations")
        .iter()
        .filter(|operation| operation["phase"] == "SOURCE_RELEASED")
        .count();
    assert_eq!(source_release_count, 1);
}

#[test]
fn c02_different_release_ids_have_one_source_owner() {
    let fixture = fixture("c02");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "c02");
    let grant_path = write_child_grant(&fixture, &grant);
    let result_one = fixture.root.join("c02-child-one.json");
    let result_two = fixture.root.join("c02-child-two.json");
    let mut child_one = spawn_release_child(
        &fixture,
        &grant_path,
        &target,
        &prepare_id,
        &stage_id,
        &activation_id,
        "probe-c02",
        "release-c02-one",
        &result_one,
        None,
    );
    let mut child_two = spawn_release_child(
        &fixture,
        &grant_path,
        &target,
        &prepare_id,
        &stage_id,
        &activation_id,
        "probe-c02",
        "release-c02-two",
        &result_two,
        None,
    );
    let status_one = child_one.wait().expect("child one wait");
    let status_two = child_two.wait().expect("child two wait");
    assert!(status_one.success());
    assert!(status_two.success());
    let one = child_result(&result_one);
    let two = child_result(&result_two);
    eprintln!(
        "SOURCE_RELEASE_CONCURRENCY {}",
        serde_json::to_string(&json!({
            "case_id":"C02",
            "child_one_exit":status_one.code(),
            "child_two_exit":status_two.code(),
            "child_one":one,
            "child_two":two,
        }))
        .expect("C02 evidence")
    );
    let successes = [one.clone(), two.clone()]
        .into_iter()
        .filter(|result| result["ok"].as_bool().unwrap_or(false))
        .count();
    assert_eq!(successes, 1);
    let loser = if one["ok"].as_bool().unwrap_or(false) {
        two
    } else {
        one
    };
    assert_eq!(loser["code"], "IDEMPOTENCY_MISMATCH");
    let source = raw_registry_snapshot(&fixture.source_registry);
    assert_eq!(
        source["operations"]
            .as_array()
            .expect("source operations")
            .iter()
            .filter(|operation| operation["phase"] == "SOURCE_RELEASED")
            .count(),
        1
    );
}

#[test]
fn c03_source_writer_stays_denied_while_destination_managed_writer_remains_independent() {
    let fixture = fixture("c03");
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, "c03");
    let source_before = Runtime::open_managed(&fixture.world, fixture.source_registry.clone())
        .expect_err("sealed source writer");
    assert_eq!(source_before.code(), "REGISTRY_STATE");
    let _activation = release_managed_source_verified(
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
        "probe-c03",
        "release-c03",
    )
    .expect("release");
    let destination_writer = Runtime::open_managed(
        published_dir_for(&target, &activation_id).join("world.sqlite"),
        fixture.destination_registry.clone(),
    )
    .expect("destination writer remains independent");
    drop(destination_writer);
    let source_after = Runtime::open_managed(&fixture.world, fixture.source_registry.clone())
        .expect_err("released source writer");
    assert_eq!(source_after.code(), "REGISTRY_STATE");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn retry_after_kill(
    fixture: &Fixture,
    grant: &realworld::TransferGrant,
    target: &Path,
    prepare_id: &str,
    stage_id: &str,
    activation_id: &str,
    probe_id: &str,
    release_id: &str,
) -> ManagedSourceReleaseReport {
    let mut last_code = None;
    for _ in 0..80 {
        match release_managed_source_verified(
            &fixture.world,
            &fixture.candidate,
            &fixture.source_registry,
            &fixture.destination_registry,
            &fixture.source_sealing_operation_id,
            &fixture.source_sealed_operation_id,
            grant,
            prepare_id,
            target,
            stage_id,
            activation_id,
            probe_id,
            release_id,
        ) {
            Ok(report) => return report,
            Err(error) if error.code() == "REGISTRY_BUSY" || error.code() == "SQLITE_BUSY" => {
                last_code = Some(error.code());
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("unexpected retry error {}", error.code()),
        }
    }
    panic!("retry after kill timed out: {last_code:?}");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn run_killed_gate(case_id: &str, gate: &str) {
    let fixture = fixture(case_id);
    let (grant, target, prepare_id, stage_id, activation_id, _) =
        stage_and_publish(&fixture, case_id);
    let grant_path = write_child_grant(&fixture, &grant);
    let ready = fixture.root.join("fault-ready");
    let release_marker = fixture.root.join("fault-release");
    let result = fixture.root.join("fault-result.json");
    let mut child = spawn_release_child(
        &fixture,
        &grant_path,
        &target,
        &prepare_id,
        &stage_id,
        &activation_id,
        &format!("probe-{case_id}"),
        &format!("release-{case_id}"),
        &result,
        Some((gate, &ready, &release_marker)),
    );
    wait_for_file(&ready);
    child.kill().expect("kill fault child");
    let _ = child.wait().expect("fault child wait");
    if case_id == "k05" {
        assert_eq!(
            fixture
                .source_registry
                .read_control()
                .expect("source control")
                .state,
            realworld::AuthorityState::Released
        );
        assert_eq!(
            raw_registry_snapshot(&fixture.source_registry)["operations"]
                .as_array()
                .expect("source operations")
                .iter()
                .filter(|operation| operation["phase"] == "SOURCE_RELEASED")
                .count(),
            1
        );
    } else {
        assert_eq!(
            fixture
                .source_registry
                .read_control()
                .expect("source control")
                .state,
            realworld::AuthorityState::Sealed
        );
        assert_eq!(
            raw_registry_snapshot(&fixture.source_registry)["operations"]
                .as_array()
                .expect("source operations")
                .iter()
                .filter(|operation| operation["phase"] == "SOURCE_RELEASED")
                .count(),
            0
        );
    }
    let state_before_retry = format!(
        "{:?}",
        fixture
            .source_registry
            .read_control()
            .expect("source control")
            .state
    );
    let report = retry_after_kill(
        &fixture,
        &grant,
        &target,
        &prepare_id,
        &stage_id,
        &activation_id,
        &format!("probe-{case_id}"),
        &format!("release-{case_id}"),
    );
    eprintln!(
        "SOURCE_RELEASE_KILL {}",
        serde_json::to_string(&json!({
            "case_id":case_id,
            "gate":gate,
            "child_pid":child.id(),
            "ready_file":ready,
            "release_marker":release_marker,
            "child_killed":true,
            "state_before_retry":state_before_retry,
            "state_after_retry":format!("{:?}", fixture.source_registry.read_control().expect("source control").state),
            "retry_source_state":report.source_state,
            "retry_destination_state":report.destination_state,
        }))
        .expect("kill evidence")
    );
    assert_eq!(report.destination_state, "ACTIVE_PAUSED");
    assert_eq!(report.source_state, "RELEASED");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn k01_sigkill_before_pair_locks_is_recoverable() {
    run_killed_gate("k01", "BEFORE_PAIR_LOCKS");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn k02_sigkill_after_pair_locks_before_proof_is_recoverable() {
    run_killed_gate("k02", "AFTER_PAIR_LOCKS_BEFORE_PROOF");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn k03_sigkill_after_target_proof_before_source_release_is_recoverable() {
    run_killed_gate("k03", "AFTER_TARGET_PROOF_BEFORE_SOURCE_RELEASE");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn k04_sigkill_after_source_release_insert_before_commit_is_recoverable() {
    run_killed_gate("k04", "AFTER_SOURCE_RELEASE_INSERT_BEFORE_COMMIT");
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
#[test]
fn k05_sigkill_after_source_commit_before_response_is_durable() {
    run_killed_gate("k05", "AFTER_SOURCE_COMMIT_BEFORE_RESPONSE");
}
