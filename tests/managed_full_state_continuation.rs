//! WP5C-01 bounded rich-state continuation evidence.
//!
//! This file is intentionally the only WP5C source change.  It exercises the
//! existing public runtime and managed transfer APIs; it never writes
//! business state through SQL.

#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use realworld::bundle::{
    ExportOptions, export_managed_source, finalize_managed_source_seal,
    issue_managed_transfer_grant_verified,
};
use realworld::bundle_import::{
    admit_managed_destination_activation_verified, bind_managed_destination_stage_verified,
    prepare_managed_destination_verified, publish_managed_destination_activation_verified,
    release_managed_source_verified,
};
use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    ConfigPatch, DestinationBootstrap, DestinationOffer, MockEffect, MockScenario, MockTaskSpec,
    Runtime, TransferBinding, TransferEvidence, TransitionRequest,
};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct RichFixture {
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

impl Drop for RichFixture {
    fn drop(&mut self) {
        if std::env::var_os("WP5C_KEEP_FIXTURE").is_none() {
            let _ = fs::remove_dir_all(&self.root);
            let _ = fs::remove_dir_all(&self.target_parent);
        }
    }
}

fn unique_suffix() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos()
}

fn marker_task(
    task_id: &str,
    owner_id: &str,
    due_sim_time_ms: u64,
    text: &str,
    location_id: &str,
    decision_barrier_time_ms: Option<u64>,
) -> MockTaskSpec {
    MockTaskSpec {
        task_id: task_id.into(),
        owner_id: owner_id.into(),
        goal_id: None,
        due_sim_time_ms,
        decision_barrier_time_ms,
        dependency_ids: Vec::new(),
        global_unknown: false,
        entity_ids: vec![owner_id.into()],
        resource_ids: Vec::new(),
        location_ids: vec![location_id.into()],
        effect: MockEffect::Marker { text: text.into() },
    }
}

fn rich_fixture() -> RichFixture {
    let root = std::env::temp_dir().join(format!(
        "realworld-wp5c01-rich-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&root).expect("fixture root");
    let world = root.join("world.sqlite");
    let scenario = MockScenario {
        tasks: vec![
            marker_task(
                "trigger-memory",
                "npc-a",
                0,
                "wp5c-evidence-npc-a",
                "hall",
                None,
            ),
            marker_task(
                "pending-later",
                "npc-b",
                60_000,
                "wp5c-later-event",
                "reading_room",
                None,
            ),
        ],
        ..MockScenario::default()
    };
    let mut runtime = Runtime::create_administration_scenario(&world, 0, scenario)
        .expect("create WP3C rich fixture");
    let binding = runtime.run().expect("run rich fixture");
    for _ in 0..8 {
        let state = runtime
            .debug_state(&AuthContext::Administrator)
            .expect("rich state while settling trigger");
        if !state["scheduled_tasks"]
            .as_object()
            .expect("scheduled tasks object")
            .contains_key("trigger-memory")
        {
            break;
        }
        let outcome = runtime.tick(&binding).expect("settle trigger marker");
        assert_ne!(
            outcome.status, "paused",
            "trigger frontier paused: {outcome:?}"
        );
    }

    let before_config = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("rich state before config");
    let job_id = before_config["mind_obligations"]
        .as_object()
        .expect("mind obligations object")
        .iter()
        .find(|(_, job)| job["holder"] == "npc-a" && job["status"] == "pending")
        .map(|(id, _)| id.clone())
        .expect("trigger marker must create a pending mind obligation");

    let revision = runtime
        .save_configuration(
            &AuthContext::Administrator,
            0,
            ConfigPatch {
                changes: BTreeMap::from([(
                    String::from("narrative_style"),
                    String::from("wp5c-fixture"),
                )]),
            },
            "wp5c-config-r01",
        )
        .expect("save non-secret configuration revision");
    assert_eq!(revision.revision, 1);
    runtime
        .begin_mind(&AuthContext::Npc("npc-a".into()), &binding, &job_id)
        .expect("begin pending mind attempt");
    runtime.pause("user").expect("pause rich source");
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

    let authority_root = root.join("authority");
    let source_key =
        AuthorityKey::new("device-wp5c01-rich-source", world_id, branch_id).expect("source key");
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
            [&source_key.key_digest()],
        )
        .expect("authority marker");
    drop(connection);

    let destination_key = AuthorityKey::new(
        "device-wp5c01-rich-target",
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
    let source_sealing_operation_id = "source-sealing-wp5c-r01".to_owned();
    let offer = DestinationOffer::new(
        "transfer-wp5c-r01",
        source_key.device_instance_id(),
        "device-wp5c01-rich-target",
        "offer-wp5c-r01",
        source_key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("destination offer");
    destination_registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offer-wp5c-r01", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist destination offer");

    let source_control = source_registry.read_control().expect("source control");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        source_control.writer_generation,
        offer.target_generation,
    )
    .expect("transfer binding");
    let mut managed =
        Runtime::open_managed(&world, source_registry.clone()).expect("managed source");
    source_registry
        .transition_source_with_offer(
            &TransitionRequest::new_with_binding(
                source_sealing_operation_id.clone(),
                source_control.writer_generation,
                source_control.revision,
                binding,
                json!({"reason":"WP5C rich-state source seal"}),
            )
            .expect("source sealing request")
            .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
            .expect("source sealing evidence"),
        )
        .expect("source enters sealing");
    managed
        .seal_pause_managed(&source_sealing_operation_id)
        .expect("managed source pause");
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
    .expect("managed candidate export");
    let source_sealed_operation_id = "source-sealed-wp5c-r01".to_owned();
    finalize_managed_source_seal(
        &world,
        &candidate,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .expect("managed source seal finalization");

    let target_parent = std::env::temp_dir().join(format!(
        "realworld-wp5c01-target-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&target_parent).expect("target parent");
    RichFixture {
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

fn read_json_column(connection: &Connection, sql: &str) -> Value {
    let text: String = connection
        .query_row(sql, [], |row| row.get(0))
        .expect("JSON column");
    serde_json::from_str(&text).expect("valid persisted JSON")
}

fn read_mirror(connection: &Connection, table: &str) -> Vec<Value> {
    let sql = format!("SELECT id,json FROM {table} ORDER BY id");
    let mut statement = connection.prepare(&sql).expect("mirror query");
    statement
        .query_map([], |row| {
            let id: String = row.get(0)?;
            let text: String = row.get(1)?;
            let value: Value = serde_json::from_str(&text).map_err(|_| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "invalid persisted JSON",
                    )),
                )
            })?;
            Ok(json!({"id": id, "json": value}))
        })
        .expect("mirror rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("read mirror")
}

fn read_keyed_mirror(connection: &Connection, table: &str, key_column: &str) -> Vec<Value> {
    let sql = format!("SELECT {key_column},json FROM {table} ORDER BY {key_column}");
    let mut statement = connection.prepare(&sql).expect("keyed mirror query");
    statement
        .query_map([], |row| {
            let id: String = row.get(0)?;
            let text: String = row.get(1)?;
            let value: Value = serde_json::from_str(&text).map_err(|_| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "invalid keyed mirror JSON",
                    )),
                )
            })?;
            Ok(json!({"id": id, "json": value}))
        })
        .expect("keyed mirror rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("read keyed mirror")
}

fn read_events(connection: &Connection) -> Vec<Value> {
    let mut statement = connection
        .prepare(
            "SELECT seq,event_id,sim_time_ms,prev_hash,post_hash,json
             FROM events ORDER BY length(seq),seq",
        )
        .expect("event query");
    statement
        .query_map([], |row| {
            let seq: String = row.get(0)?;
            let event_id: String = row.get(1)?;
            let sim_time_ms: String = row.get(2)?;
            let prev_hash: String = row.get(3)?;
            let post_hash: String = row.get(4)?;
            let text: String = row.get(5)?;
            let event: Value = serde_json::from_str(&text).map_err(|_| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "invalid event JSON",
                    )),
                )
            })?;
            Ok(json!({
                "seq": seq,
                "event_id": event_id,
                "sim_time_ms": sim_time_ms,
                "prev_hash": prev_hash,
                "post_hash": post_hash,
                "json": event,
            }))
        })
        .expect("event rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("read events")
}

fn raw_source_snapshot(path: &Path) -> Value {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("read-only source connection");
    connection
        .execute_batch("PRAGMA query_only = ON;")
        .expect("query-only source connection");
    let control = read_json_column(&connection, "SELECT json FROM control WHERE id = 0");
    let genesis = read_json_column(&connection, "SELECT json FROM genesis WHERE id = 0");
    let projection = read_json_column(&connection, "SELECT json FROM projection WHERE id = 0");
    let config = read_json_column(
        &connection,
        "SELECT json FROM config_revisions WHERE id = 0",
    );
    let events = read_events(&connection);
    let receipts = read_mirror(&connection, "receipts");
    let tasks = read_mirror(&connection, "tasks");
    let mind_jobs = read_mirror(&connection, "mind_jobs");
    let idempotency = read_mirror(&connection, "idempotency");
    let outbox = read_mirror(&connection, "outbox");
    let cancelled_tasks = read_mirror(&connection, "cancelled_tasks");
    let action_workflows = read_mirror(&connection, "action_workflows");
    let frontier_groups = read_mirror(&connection, "frontier_groups");
    let action_candidates = read_mirror(&connection, "action_candidates");
    let actor_fairness = read_mirror(&connection, "actor_fairness");
    let config_commands = read_mirror(&connection, "config_commands");
    let admin_drafts = read_mirror(&connection, "admin_drafts");
    let admin_audits = read_mirror(&connection, "admin_audits");
    let checkpoints = read_mirror(&connection, "checkpoints");
    let branch_registry = read_keyed_mirror(&connection, "branch_registry", "branch_id");
    let branch_operations = read_mirror(&connection, "branch_operations");
    let branch_provenance = read_mirror(&connection, "branch_provenance");
    let event_count = events.len();
    let receipt_count = receipts.len();
    let task_count = tasks.len();
    let mind_job_count = mind_jobs.len();
    let idempotency_count = idempotency.len();
    let outbox_count = outbox.len();
    let head_seq_text = control["head_seq"]
        .as_str()
        .expect("head_seq decimal string");
    let head_seq = head_seq_text.parse::<u64>().expect("head_seq integer");
    json!({
        "control": control,
        "genesis": genesis,
        "projection": projection,
        "config_revision": config,
        "events": events,
        "receipts": receipts,
        "tasks": tasks,
        "mind_jobs": mind_jobs,
        "idempotency": idempotency,
        "outbox": outbox,
        "cancelled_tasks": cancelled_tasks,
        "action_workflows": action_workflows,
        "frontier_groups": frontier_groups,
        "action_candidates": action_candidates,
        "actor_fairness": actor_fairness,
        "config_commands": config_commands,
        "admin_drafts": admin_drafts,
        "admin_audits": admin_audits,
        "checkpoints": checkpoints,
        "branch_registry": branch_registry,
        "branch_operations": branch_operations,
        "branch_provenance": branch_provenance,
        "counts": {
            "head_seq": head_seq,
            "events": event_count,
            "receipts": receipt_count,
            "tasks": task_count,
            "mind_jobs": mind_job_count,
            "idempotency": idempotency_count,
            "outbox": outbox_count,
        },
    })
}

fn file_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(root)
        .expect("tree")
        .map(|entry| {
            let entry = entry.expect("tree entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, fs::read(entry.path()).expect("tree file"))
        })
        .collect()
}

fn file_tree_sha256(root: &Path) -> BTreeMap<String, String> {
    file_tree(root)
        .into_iter()
        .map(|(name, bytes)| {
            (
                name,
                format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
            )
        })
        .collect()
}

/// The staged world database is named `world.stage.<16 hex>.sqlite`
/// (`stage_db_filename` in `src/migration/import/mod.rs`). The external authority
/// branch materializes beside it as
/// `world.stage.<16 hex>.wp3c-registry.sqlite`
/// (`external_registry_path` in `src/legacy/storage.rs`), which also satisfies
/// `starts_with("world.stage.")` and `ends_with(".sqlite")`. Picking by
/// `read_dir` order opened the registry on the Ubuntu runner, where reading `control` failed.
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

fn stage_world_path(target: &Path) -> PathBuf {
    let mut candidates = fs::read_dir(target)
        .expect("stage directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_stage_world_db_name)
        })
        .collect::<Vec<_>>();
    match candidates.len() {
        0 => panic!("stage directory holds no world.stage.<hex>.sqlite"),
        1 => candidates.pop().expect("single stage world database"),
        _ => panic!(
            "stage directory must hold exactly one world.stage.<hex>.sqlite, found {}",
            candidates.len()
        ),
    }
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
        .expect("raw operation rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("raw operation inventory");
    json!({"control": control, "operations": operations})
}

fn stage_and_admit(
    fixture: &RichFixture,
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
    .expect("transfer grant");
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
    .expect("destination prepare");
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
    .expect("destination stage binding");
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
    .expect("destination activation admission");
    (grant, target, prepare_id, stage_id, activation_id)
}

fn personality_proposal(input: &realworld::MindInput, proposal_id: &str, text: &str) -> Vec<u8> {
    let receipt_id = input
        .receipts
        .last()
        .expect("mind input receipt")
        .receipt_id
        .clone();
    serde_json::to_vec(&json!({
        "schema_version": "r1.protocol/0.1",
        "proposal_id": proposal_id,
        "job_id": input.job_id,
        "changes": [{
            "layer": "personality",
            "before_version": input.layer_versions["personality"],
            "after_content": {
                "record_id": input.record_ids["personality"],
                "text": text,
                "confidence_bps": null,
                "related_entity_ids": [],
                "supersedes": [],
                "source_mode": "not_applicable"
            },
            "evidence_receipts": [receipt_id],
            "interpretation": "I updated my view from permitted evidence.",
            "reason": "The experience gives me a reason to revise.",
            "expected_behavior_domain": "future information checks"
        }],
        "unchanged_reason": null
    }))
    .expect("mind proposal JSON")
}

fn assert_f01_counts(snapshot: &Value) {
    let projection = &snapshot["projection"];
    let control = &snapshot["control"];
    let actors = projection["physical_state"]["actors"]
        .as_object()
        .expect("actors object");
    let npcs = projection["principals"]
        .as_object()
        .expect("principals object")
        .values()
        .filter(|principal| principal["kind"] == "npc")
        .count();
    let locations = projection["physical_state"]["locations"]
        .as_object()
        .expect("locations object");
    let pending_minds = projection["mind_obligations"]
        .as_object()
        .expect("mind obligations object")
        .values()
        .filter(|job| job["status"] == "pending")
        .count();
    let pending_tasks = projection["scheduled_tasks"]
        .as_object()
        .expect("scheduled tasks object")
        .values()
        .filter(|task| task["status"] == "pending")
        .count();
    let attempts = control["mind_attempts"]
        .as_object()
        .expect("mind attempts object");
    let revision = snapshot["config_revision"]["revision"]
        .as_u64()
        .expect("config revision integer");
    assert_eq!(actors.len(), 6);
    assert_eq!(npcs, 5);
    assert_eq!(locations.len(), 3);
    assert!(snapshot["counts"]["events"].as_u64().expect("event count") > 0);
    assert!(snapshot["counts"]["head_seq"].as_u64().expect("head seq") > 0);
    assert!(pending_minds > 0);
    assert!(pending_tasks > 0);
    assert!(!attempts.is_empty());
    assert!(revision > 0);
    assert!(
        !snapshot["receipts"]
            .as_array()
            .expect("receipts")
            .is_empty()
    );
    assert!(
        !snapshot["mind_jobs"]
            .as_array()
            .expect("mind jobs")
            .is_empty()
    );
    assert!(
        !snapshot["idempotency"]
            .as_array()
            .expect("idempotency")
            .is_empty()
    );
    assert!(!snapshot["outbox"].as_array().expect("outbox").is_empty());
}

#[test]
fn f01_rich_precondition_is_real_and_readable() {
    let fixture = rich_fixture();
    let snapshot = raw_source_snapshot(&fixture.world);
    let projection = &snapshot["projection"];
    let control = &snapshot["control"];
    let config = &snapshot["config_revision"];

    let actors = projection["physical_state"]["actors"]
        .as_object()
        .expect("actors object");
    let npcs = projection["principals"]
        .as_object()
        .expect("principals object")
        .values()
        .filter(|principal| principal["kind"] == "npc")
        .count();
    let locations = projection["physical_state"]["locations"]
        .as_object()
        .expect("locations object");
    let pending_minds = projection["mind_obligations"]
        .as_object()
        .expect("mind obligations object")
        .values()
        .filter(|job| job["status"] == "pending")
        .count();
    let pending_tasks = projection["scheduled_tasks"]
        .as_object()
        .expect("scheduled tasks object")
        .values()
        .filter(|task| task["status"] == "pending")
        .count();
    let attempts = control["mind_attempts"]
        .as_object()
        .expect("mind attempts object");
    let revision = config["revision"]
        .as_u64()
        .expect("config revision integer");

    assert_eq!(actors.len(), 6, "5 NPCs plus player");
    assert_eq!(npcs, 5, "rich fixture NPC count");
    assert_eq!(locations.len(), 3, "rich fixture location count");
    assert!(snapshot["counts"]["events"].as_u64().expect("event count") > 0);
    assert!(snapshot["counts"]["head_seq"].as_u64().expect("head count") > 0);
    assert!(pending_minds > 0, "F01 requires a pending mind obligation");
    assert!(pending_tasks > 0, "F01 requires a pending scheduled task");
    assert!(!attempts.is_empty(), "F01 requires a mind attempt");
    assert!(revision > 0, "F01 requires a config revision");
    assert!(
        !snapshot["receipts"]
            .as_array()
            .expect("receipts array")
            .is_empty()
    );
    assert!(
        !snapshot["mind_jobs"]
            .as_array()
            .expect("mind jobs array")
            .is_empty()
    );
    assert!(
        !snapshot["idempotency"]
            .as_array()
            .expect("idempotency array")
            .is_empty()
    );
    assert!(
        !snapshot["outbox"]
            .as_array()
            .expect("outbox array")
            .is_empty()
    );

    println!(
        "F01_RICH_PRECONDITION {}",
        serde_json::to_string_pretty(&json!({
            "world": projection["world_identity"],
            "counts": snapshot["counts"],
            "pending_minds": pending_minds,
            "pending_tasks": pending_tasks,
            "mind_attempts": attempts.len(),
            "config_revision": revision,
        }))
        .expect("F01 evidence JSON")
    );
}

fn write_json_file(root: &Path, name: &str, value: &Value) {
    fs::write(
        root.join(name),
        serde_json::to_vec_pretty(value).expect("evidence JSON"),
    )
    .expect("evidence file");
}

fn business_snapshot(snapshot: &Value) -> Value {
    let mut object = snapshot.as_object().expect("snapshot object").clone();
    for key in [
        "control",
        "branch_registry",
        "branch_operations",
        "branch_provenance",
    ] {
        object.remove(key);
    }
    Value::Object(object)
}

fn assert_business_copy(expected: &Value, actual: &Value, label: &str) {
    assert_eq!(
        business_snapshot(expected),
        business_snapshot(actual),
        "business-state copy mismatch: {label}"
    );
}

fn managed_open_error(path: &Path, registry: AuthorityRegistry) -> String {
    match Runtime::open_managed(path, registry) {
        Ok(_) => panic!("managed open unexpectedly succeeded for {}", path.display()),
        Err(error) => error.code().to_owned(),
    }
}

fn pending_job_id(path: &Path, holder: &str) -> String {
    let snapshot = raw_source_snapshot(path);
    snapshot["projection"]["mind_obligations"]
        .as_object()
        .expect("mind obligations")
        .iter()
        .find(|(_, job)| job["holder"] == holder && job["status"] == "pending")
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| panic!("pending mind job for {holder}"))
}

fn tamper_event_post_hash(path: &Path) {
    let connection = Connection::open(path).expect("tamper event copy");
    connection
        .execute(
            "UPDATE events SET post_hash='wp5c-tampered-post-hash'
             WHERE seq=(SELECT seq FROM events ORDER BY length(seq),seq LIMIT 1)",
            [],
        )
        .expect("tamper event hash");
}

fn tamper_mind_job_receipt(path: &Path, holder: &str) {
    let connection = Connection::open(path).expect("tamper mind copy");
    let mut statement = connection
        .prepare("SELECT id,json FROM mind_jobs ORDER BY id")
        .expect("mind job query");
    let rows = statement
        .query_map([], |row| {
            let id: String = row.get(0)?;
            let text: String = row.get(1)?;
            Ok((id, text))
        })
        .expect("mind job rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("mind job inventory");
    let (id, text) = rows
        .into_iter()
        .find(|(_, text)| {
            serde_json::from_str::<Value>(text)
                .ok()
                .is_some_and(|job| job["holder"] == holder && job["status"] == "pending")
        })
        .unwrap_or_else(|| panic!("pending mind job copy for {holder}"));
    let mut job: Value = serde_json::from_str(&text).expect("mind job JSON");
    job["trigger_receipts"] = json!(["wp5c-missing-receipt"]);
    connection
        .execute(
            "UPDATE mind_jobs SET json=?1 WHERE id=?2",
            params![serde_json::to_string(&job).expect("tampered job JSON"), id],
        )
        .expect("tamper mind job receipt");
}

fn child_env_value(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing child env {name}"))
}

fn child_reopen_result(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("child result file")).expect("child result JSON")
}

#[test]
fn managed_child_reopen_and_continue() {
    if std::env::var_os("WP5C_CHILD_REOPEN").is_none() {
        return;
    }

    let authority_root = child_env_value("WP5C_CHILD_AUTHORITY_ROOT");
    let destination_key = AuthorityKey::new(
        child_env_value("WP5C_CHILD_DESTINATION_INSTANCE"),
        child_env_value("WP5C_CHILD_WORLD"),
        child_env_value("WP5C_CHILD_BRANCH"),
    )
    .expect("child destination key");
    let destination_registry = AuthorityRegistry::open_existing(&authority_root, destination_key)
        .expect("child destination registry");
    let world = PathBuf::from(child_env_value("WP5C_CHILD_WORLD_DB"));
    let mut runtime =
        Runtime::open_managed(&world, destination_registry).expect("child managed reopen");
    let before = runtime.status().expect("child reopened status");
    assert_eq!(before.run_state, "PAUSED");
    let binding = runtime.run().expect("child run");
    let job_id = pending_job_id(&world, "npc-a");
    let input = runtime
        .begin_mind(&AuthContext::Npc("npc-a".into()), &binding, &job_id)
        .expect("child begin pending mind");
    let proposal = personality_proposal(&input, "wp5c-child-mind", "wp5c child continuation");
    let ack = runtime
        .submit_mind(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            &input.attempt_id,
            &proposal,
        )
        .expect("child mind continuation");
    let replay = runtime
        .submit_mind(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            &input.attempt_id,
            &proposal,
        )
        .expect("child idempotent mind retry");
    assert!(replay.idempotent_replay);
    let before_negative_head = runtime.status().expect("head before N04").head_seq;
    let different_proposal =
        personality_proposal(&input, "wp5c-child-mind-different", "wp5c changed payload");
    let mismatch = runtime
        .submit_mind(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            &input.attempt_id,
            &different_proposal,
        )
        .expect_err("N04 different proposal with accepted attempt id must fail");
    assert_eq!(mismatch.code(), "IDEMPOTENCY_MISMATCH");
    assert_eq!(
        runtime.status().expect("head after N04").head_seq,
        before_negative_head
    );
    let pause = runtime.pause("user").expect("child pause");
    let stale = runtime
        .submit_mind(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            &input.attempt_id,
            &proposal,
        )
        .expect_err("N04 old run epoch must not write");
    assert_eq!(stale.code(), "STALE_EPOCH");
    assert_eq!(
        runtime.status().expect("head after stale epoch").head_seq,
        before_negative_head
    );
    let after = runtime.status().expect("child final status");
    let result = json!({
        "pid": std::process::id(),
        "before": {
            "run_state": before.run_state,
            "run_epoch": before.run_epoch,
            "head_seq": before.head_seq,
        },
        "binding": {
            "run_epoch": binding.run_epoch,
            "writer_generation": binding.writer_generation,
        },
        "ack": {
            "event_id": ack.event_id,
            "event_seq": ack.event_seq,
            "idempotent_replay": ack.idempotent_replay,
        },
        "replay": {
            "event_id": replay.event_id,
            "event_seq": replay.event_seq,
            "idempotent_replay": replay.idempotent_replay,
        },
        "pause": {
            "run_epoch": pause.run_epoch,
            "head_seq": pause.head_seq,
        },
        "after": {
            "run_state": after.run_state,
            "run_epoch": after.run_epoch,
            "head_seq": after.head_seq,
        },
    });
    fs::write(
        child_env_value("WP5C_CHILD_RESULT"),
        serde_json::to_vec_pretty(&result).expect("child result bytes"),
    )
    .expect("child result");
    println!(
        "WP5C_CHILD_REOPEN {}",
        serde_json::to_string(&result).expect("child evidence")
    );
}

#[test]
fn managed_full_state_continuation() {
    let fixture = rich_fixture();
    println!("WP5C_FIXTURE_ROOT {}", fixture.root.display());

    let f01 = raw_source_snapshot(&fixture.world);
    assert_f01_counts(&f01);
    write_json_file(&fixture.root, "F01_PRECONDITION_RAW.json", &f01);

    let source_before_copy = raw_source_snapshot(&fixture.world);
    let source_bytes_before = fs::read(&fixture.world).expect("source bytes before copy");
    let source_registry_before = raw_registry_snapshot(&fixture.source_registry);
    let destination_registry_before = raw_registry_snapshot(&fixture.destination_registry);
    let (grant, target, prepare_id, stage_id, activation_id) = stage_and_admit(&fixture, "full");
    let stage_tree_before = file_tree_sha256(&target);
    let stage_db = stage_world_path(&target);
    let stage_snapshot = raw_source_snapshot(&stage_db);
    write_json_file(&fixture.root, "F02_STAGE_SNAPSHOT.json", &stage_snapshot);
    assert_business_copy(&source_before_copy, &stage_snapshot, "source -> stage");

    let activation = publish_managed_destination_activation_verified(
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
        "probe-full",
    )
    .expect("publish full-state activation");
    assert_eq!(activation.destination_state, "ACTIVE_PAUSED");
    assert_eq!(activation.world_run_state, "PAUSED");
    assert_eq!(activation.writer_ownership, "TARGET_ONLY");
    assert_eq!(activation.source_state, "SEALED");
    assert_eq!(file_tree_sha256(&target), stage_tree_before);
    assert_eq!(
        activation.world_db,
        activation.published_dir.join("world.sqlite")
    );

    let final_snapshot = raw_source_snapshot(&activation.world_db);
    write_json_file(&fixture.root, "F02_FINAL_SNAPSHOT.json", &final_snapshot);
    assert_business_copy(&source_before_copy, &final_snapshot, "source -> final");
    assert_business_copy(&stage_snapshot, &final_snapshot, "stage -> final");
    assert_eq!(
        source_before_copy["config_commands"], stage_snapshot["config_commands"],
        "F02: original command-id must survive import, not become digest"
    );
    assert_eq!(
        source_before_copy["config_commands"], final_snapshot["config_commands"],
        "F02: final command-id must match the source"
    );
    assert_eq!(
        source_before_copy["control"]["mind_attempts"],
        stage_snapshot["control"]["mind_attempts"]
    );
    assert_eq!(
        stage_snapshot["control"]["mind_attempts"],
        final_snapshot["control"]["mind_attempts"]
    );
    for field in [
        "head_seq",
        "sim_time_ms",
        "next_mind_attempt_seq",
        "mind_rejection_counts",
        "attempts",
        "last_pause_reason",
        "writer_generation",
    ] {
        assert_eq!(
            source_before_copy["control"][field],
            stage_snapshot["control"][field]
        );
        assert_eq!(
            stage_snapshot["control"][field],
            final_snapshot["control"][field]
        );
    }
    let source_epoch: u64 = source_before_copy["control"]["run_epoch"]
        .as_str()
        .expect("source epoch string")
        .parse()
        .expect("source epoch u64");
    let stage_epoch: u64 = stage_snapshot["control"]["run_epoch"]
        .as_str()
        .expect("stage epoch string")
        .parse()
        .expect("stage epoch u64");
    let final_epoch: u64 = final_snapshot["control"]["run_epoch"]
        .as_str()
        .expect("final epoch string")
        .parse()
        .expect("final epoch u64");
    assert_eq!(
        source_epoch, stage_epoch,
        "stage must not advance source epoch"
    );
    assert_eq!(
        final_epoch,
        stage_epoch + 1,
        "activation must advance epoch once"
    );
    assert_eq!(source_before_copy["control"]["writer_state"], "ACTIVE");
    assert_eq!(stage_snapshot["control"]["run_state"], "PAUSED");
    assert_eq!(final_snapshot["control"]["run_state"], "PAUSED");
    let source_branch = &source_before_copy["branch_registry"][0]["json"];
    let stage_branch = &stage_snapshot["branch_registry"][0]["json"];
    let final_branch = &final_snapshot["branch_registry"][0]["json"];
    for field in [
        "world_id",
        "branch_id",
        "parent_branch_id",
        "checkpoint_id",
        "operation_id",
        "provenance_digest",
        "writer_generation",
    ] {
        assert_eq!(
            source_branch[field], stage_branch[field],
            "branch source/stage {field}"
        );
        assert_eq!(
            stage_branch[field], final_branch[field],
            "branch stage/final {field}"
        );
    }
    assert_eq!(source_branch["status"], "PUBLISHED");
    assert_eq!(stage_branch["status"], "STAGED");
    assert_eq!(final_branch["status"], "PUBLISHED");
    assert_eq!(source_branch["run_epoch"], stage_branch["run_epoch"]);
    assert_eq!(
        final_branch["run_epoch"],
        final_snapshot["control"]["run_epoch"]
            .as_str()
            .expect("final epoch string")
            .parse::<u64>()
            .expect("final epoch u64")
    );
    assert_eq!(stage_snapshot["control"]["writer_state"], "REVOKED");
    assert_eq!(final_snapshot["control"]["writer_state"], "ACTIVE");
    for table in ["branch_operations", "branch_provenance"] {
        assert_eq!(source_before_copy[table], stage_snapshot[table]);
        assert_eq!(stage_snapshot[table], final_snapshot[table]);
    }
    write_json_file(
        &fixture.root,
        "F02_FILE_TREES.json",
        &json!({
            "stage_tree_before": stage_tree_before,
            "stage_tree_after": file_tree_sha256(&target),
            "published_tree": file_tree_sha256(&activation.published_dir),
        }),
    );

    let sealed_source_error = managed_open_error(&fixture.world, fixture.source_registry.clone());
    assert_eq!(sealed_source_error, "REGISTRY_STATE");
    assert_eq!(
        fs::read(&fixture.world).expect("source bytes sealed"),
        source_bytes_before
    );

    let release = release_managed_source_verified(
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
        "probe-full",
        "release-full",
    )
    .expect("full-state source release");
    assert_eq!(release.source_state, "RELEASED");
    assert_eq!(release.destination_state, "ACTIVE_PAUSED");
    assert_eq!(
        fixture
            .source_registry
            .read_control()
            .expect("released source control")
            .state,
        realworld::AuthorityState::Released
    );
    assert_eq!(
        fixture
            .destination_registry
            .read_control()
            .expect("active destination control")
            .destination_state,
        realworld::DestinationState::ActivePaused
    );
    assert_eq!(
        fs::read(&fixture.world).expect("source bytes after release"),
        source_bytes_before
    );
    write_json_file(
        &fixture.root,
        "F03_RELEASE.json",
        &json!({
            "report": {
                "release_operation_id": release.release_operation_id,
                "source_revision": release.source_revision,
                "source_state": release.source_state,
                "destination_state": release.destination_state,
            },
            "source_registry": raw_registry_snapshot(&fixture.source_registry),
            "destination_registry": raw_registry_snapshot(&fixture.destination_registry),
        }),
    );

    let released_source_error = managed_open_error(&fixture.world, fixture.source_registry.clone());
    assert_eq!(released_source_error, "REGISTRY_STATE");
    // N04: a migrated administrative command must retain its *original* id, not its digest.
    // Replay returns the original revision even when the requested base revision is stale.
    let before_config_retry = raw_source_snapshot(&activation.world_db);
    {
        let mut resumed =
            Runtime::open_managed(&activation.world_db, fixture.destination_registry.clone())
                .expect("target managed config check");
        let same_patch = ConfigPatch {
            changes: BTreeMap::from([(
                String::from("narrative_style"),
                String::from("wp5c-fixture"),
            )]),
        };
        let replay = resumed
            .save_configuration(
                &AuthContext::Administrator,
                0,
                same_patch,
                "wp5c-config-r01",
            )
            .expect("N04 original config-command idempotent replay");
        assert_eq!(replay.revision, 1);
        let different_patch = ConfigPatch {
            changes: BTreeMap::from([(
                String::from("narrative_style"),
                String::from("wp5c-fixture-different"),
            )]),
        };
        let mismatch = resumed
            .save_configuration(
                &AuthContext::Administrator,
                0,
                different_patch,
                "wp5c-config-r01",
            )
            .expect_err("N04 same command id with changed payload must reject");
        assert_eq!(mismatch.code(), "IDEMPOTENCY_MISMATCH");
    }
    // A managed reopen deliberately increments run_epoch. It is *not* a read-only
    // operation, so normalize only that independently verified epoch transition.
    // Every other persisted field, including original config_command IDs and
    // revision history, must stay structurally identical after JSON parsing.
    let after_config_retry = raw_source_snapshot(&activation.world_db);
    let epoch_before: u64 = before_config_retry["control"]["run_epoch"]
        .as_str()
        .expect("N04 pre-reopen run_epoch string")
        .parse()
        .expect("N04 valid pre-reopen epoch");
    let epoch_after: u64 = after_config_retry["control"]["run_epoch"]
        .as_str()
        .expect("N04 post-reopen run_epoch string")
        .parse()
        .expect("N04 valid post-reopen epoch");
    assert_eq!(
        epoch_after,
        epoch_before
            .checked_add(1)
            .expect("N04 epoch increment overflow"),
        "N04 managed reopen must increment run_epoch exactly once"
    );
    let mut expected_after_config_retry = before_config_retry;
    expected_after_config_retry["control"]["run_epoch"] = json!(epoch_after.to_string());
    assert_eq!(
        after_config_retry, expected_after_config_retry,
        "N04 replay/conflict must preserve every other persisted field"
    );
    let target_before_restart = raw_source_snapshot(&activation.world_db);
    write_json_file(
        &fixture.root,
        "F04_TARGET_BEFORE_RESTART.json",
        &target_before_restart,
    );

    let child_result_path = fixture.root.join("F05_CHILD_REOPEN_RESULT.json");
    let authority_root = fixture.destination_registry.root().to_path_buf();
    let child = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "managed_child_reopen_and_continue",
            "--nocapture",
        ])
        .env("WP5C_CHILD_REOPEN", "1")
        .env("WP5C_CHILD_AUTHORITY_ROOT", &authority_root)
        .env(
            "WP5C_CHILD_DESTINATION_INSTANCE",
            fixture.destination_registry.key().device_instance_id(),
        )
        .env(
            "WP5C_CHILD_WORLD",
            fixture.destination_registry.key().world_id(),
        )
        .env(
            "WP5C_CHILD_BRANCH",
            fixture.destination_registry.key().branch_id(),
        )
        .env("WP5C_CHILD_WORLD_DB", &activation.world_db)
        .env("WP5C_CHILD_RESULT", &child_result_path)
        .spawn_bounded()
        .expect("spawn continuation child");
    let child_pid = child.id();
    let child_output = child.wait_with_output().expect("wait continuation child");
    fs::write(
        fixture.root.join("F05_CHILD_STDOUT.log"),
        &child_output.stdout,
    )
    .expect("child stdout evidence");
    fs::write(
        fixture.root.join("F05_CHILD_STDERR.log"),
        &child_output.stderr,
    )
    .expect("child stderr evidence");
    assert!(
        child_output.status.success(),
        "child restart failed: status={:?}, stderr={}",
        child_output.status.code(),
        String::from_utf8_lossy(&child_output.stderr)
    );
    let child_result = child_reopen_result(&child_result_path);
    assert_eq!(child_result["replay"]["idempotent_replay"], true);
    assert_eq!(child_result["after"]["run_state"], "PAUSED");
    write_json_file(
        &fixture.root,
        "F05_PROCESS_REOPEN.json",
        &json!({
            "pid": child_pid,
            "exit_code": child_output.status.code(),
            "result": child_result,
        }),
    );

    let target_after_child = raw_source_snapshot(&activation.world_db);
    write_json_file(
        &fixture.root,
        "F05_TARGET_AFTER_CHILD.json",
        &target_after_child,
    );
    assert_eq!(
        target_after_child["genesis"], target_before_restart["genesis"],
        "restart changed genesis"
    );
    assert_eq!(
        target_after_child["config_revision"], target_before_restart["config_revision"],
        "restart changed config revision"
    );
    let before_events = target_before_restart["events"]
        .as_array()
        .expect("before events");
    let after_child_events = target_after_child["events"]
        .as_array()
        .expect("child events");
    assert!(after_child_events.len() > before_events.len());
    assert_eq!(&after_child_events[..before_events.len()], before_events);

    let mut target_runtime =
        Runtime::open_managed(&activation.world_db, fixture.destination_registry.clone())
            .expect("target reopen after child");
    let target_binding = target_runtime.run().expect("target run after child");
    let mut continuation_outcome = None;
    for _ in 0..6 {
        let state = target_runtime
            .debug_state(&AuthContext::Administrator)
            .expect("target continuation state");
        if !state["scheduled_tasks"]
            .as_object()
            .expect("target scheduled tasks")
            .contains_key("pending-later")
        {
            break;
        }
        let outcome = target_runtime
            .tick(&target_binding)
            .expect("target continuation tick");
        assert_ne!(
            outcome.status, "paused",
            "target continuation paused: {outcome:?}"
        );
        continuation_outcome = Some(outcome);
    }
    assert!(
        continuation_outcome.is_some(),
        "target continuation must process pending-later"
    );
    target_runtime
        .pause("user")
        .expect("target continuation pause");
    drop(target_runtime);
    let target_after_continue = raw_source_snapshot(&activation.world_db);
    write_json_file(
        &fixture.root,
        "F04_TARGET_AFTER_CONTINUE.json",
        &target_after_continue,
    );
    let after_continue_events = target_after_continue["events"]
        .as_array()
        .expect("continuation events");
    assert!(after_continue_events.len() > after_child_events.len());
    assert_eq!(&after_continue_events[..before_events.len()], before_events);
    assert_eq!(
        target_after_continue["genesis"], target_before_restart["genesis"],
        "continuation changed genesis"
    );
    assert_eq!(
        target_after_continue["config_revision"], target_before_restart["config_revision"],
        "continuation changed config revision"
    );
    assert!(
        !target_after_continue["projection"]["scheduled_tasks"]
            .as_object()
            .expect("continuation scheduled tasks")
            .contains_key("pending-later")
    );
    assert!(pending_job_id(&activation.world_db, "npc-b").starts_with("mind-"));

    let source_after_release = raw_registry_snapshot(&fixture.source_registry);
    let destination_after_release = raw_registry_snapshot(&fixture.destination_registry);
    let release_retry = release_managed_source_verified(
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
        "probe-full",
        "release-full",
    )
    .expect("same release retry");
    assert_eq!(release_retry, release);
    assert_eq!(
        raw_registry_snapshot(&fixture.source_registry),
        source_after_release
    );
    assert_eq!(
        raw_registry_snapshot(&fixture.destination_registry),
        destination_after_release
    );

    let wrong_release = release_managed_source_verified(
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
        "probe-full",
        "release-full-second",
    )
    .expect_err("different release id must fail closed");
    assert_eq!(wrong_release.code(), "IDEMPOTENCY_MISMATCH");
    let wrong_probe = release_managed_source_verified(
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
        "probe-full-tampered",
        "release-full",
    )
    .expect_err("wrong probe retry must fail closed");
    assert_eq!(wrong_probe.code(), "ACTIVATION_RECOVERY_UNCERTAIN");
    assert_eq!(
        raw_registry_snapshot(&fixture.source_registry),
        source_after_release
    );
    assert_eq!(
        raw_registry_snapshot(&fixture.destination_registry),
        destination_after_release
    );
    write_json_file(
        &fixture.root,
        "F06_RELEASE_RETRY.json",
        &json!({
            "same_release_id": {
                "release_operation_id": release_retry.release_operation_id,
                "transfer_id": release_retry.transfer_id,
                "source_revision": release_retry.source_revision,
                "source_state": release_retry.source_state,
                "destination_state": release_retry.destination_state,
            },
            "different_release_id_error": wrong_release.code(),
            "wrong_probe_error": wrong_probe.code(),
        }),
    );

    let tampered_event = fixture.root.join("N02_TAMPERED_EVENT.sqlite");
    fs::copy(&activation.world_db, &tampered_event).expect("copy event tamper");
    tamper_event_post_hash(&tampered_event);
    let tampered_event_before = fs::read(&tampered_event).expect("tampered event bytes");
    let n02_error = managed_open_error(&tampered_event, fixture.destination_registry.clone());
    assert_eq!(n02_error, "CORRUPT_STATE");
    assert_eq!(
        fs::read(&tampered_event).expect("tampered event after"),
        tampered_event_before
    );

    let tampered_mind = fixture.root.join("N03_TAMPERED_MIND.sqlite");
    fs::copy(&activation.world_db, &tampered_mind).expect("copy mind tamper");
    tamper_mind_job_receipt(&tampered_mind, "npc-b");
    let tampered_mind_before = fs::read(&tampered_mind).expect("tampered mind bytes");
    let n03_error = managed_open_error(&tampered_mind, fixture.destination_registry.clone());
    assert_eq!(n03_error, "CORRUPT_STATE");
    assert_eq!(
        fs::read(&tampered_mind).expect("tampered mind after"),
        tampered_mind_before
    );
    assert_eq!(
        raw_registry_snapshot(&fixture.source_registry),
        source_after_release
    );
    assert_eq!(
        raw_registry_snapshot(&fixture.destination_registry),
        destination_after_release
    );
    write_json_file(
        &fixture.root,
        "N01_N02_N03_K01_RESULTS.json",
        &json!({
            "N01_sealed_source_open": sealed_source_error,
            "N01_released_source_open": released_source_error,
            "N02_event_tamper_open": n02_error,
            "N03_mind_tamper_open": n03_error,
            "K01_child_pid": child_pid,
            "K01_child_exit_code": child_output.status.code(),
        }),
    );
    write_json_file(
        &fixture.root,
        "REGISTRY_SNAPSHOTS.json",
        &json!({
            "source_before": source_registry_before,
            "destination_before": destination_registry_before,
            "source_after_release": source_after_release,
            "destination_after_release": destination_after_release,
        }),
    );
    println!(
        "WP5C_FULL_STATE_CONTINUATION {}",
        serde_json::to_string(&json!({
            "fixture_root": fixture.root,
            "source_events": source_before_copy["counts"]["events"],
            "target_events_after_restart": target_after_child["counts"]["events"],
            "target_events_after_continue": target_after_continue["counts"]["events"],
            "child_pid": child_pid,
            "n02": n02_error,
            "n03": n03_error,
        }))
        .expect("full evidence JSON")
    );
}
