#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use realworld::{
    AUTHORITY_REGISTRY_VERSION, AuthContext, AuthorityBootstrap, AuthorityKey, AuthorityRegistry,
    ConfigPatch, DestinationBootstrap, DestinationOffer, MockEffect, MockScenario, MockTaskSpec,
    Runtime, TransferBinding, TransferEvidence, TransitionRequest,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct CliFixture {
    root: PathBuf,
    world: PathBuf,
    authority_root: PathBuf,
    target_parent: PathBuf,
    source_registry: AuthorityRegistry,
    source_device: String,
    destination_device: String,
    world_id: String,
    branch_id: String,
}

impl Drop for CliFixture {
    fn drop(&mut self) {
        if env::var_os("R1_E10_KEEP_FIXTURE").is_none() {
            let _ = fs::remove_dir_all(&self.root);
            let _ = fs::remove_dir_all(&self.target_parent);
        }
    }
}

fn unique_suffix() -> u128 {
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
) -> MockTaskSpec {
    MockTaskSpec {
        task_id: task_id.into(),
        owner_id: owner_id.into(),
        goal_id: None,
        due_sim_time_ms,
        decision_barrier_time_ms: None,
        dependency_ids: Vec::new(),
        global_unknown: false,
        entity_ids: vec![owner_id.into()],
        resource_ids: Vec::new(),
        location_ids: vec![location_id.into()],
        effect: MockEffect::Marker { text: text.into() },
    }
}

fn cli_fixture() -> CliFixture {
    let root = env::temp_dir().join(format!("r1 e10 cli fixture {}", unique_suffix()));
    fs::create_dir_all(&root).expect("fixture root");
    let world = root.join("source world.sqlite");
    let scenario = MockScenario {
        tasks: vec![
            marker_task("trigger-memory", "npc-a", 0, "r1-e10-npc-a", "hall"),
            marker_task(
                "pending-later",
                "npc-b",
                60_000,
                "r1-e10-later",
                "reading_room",
            ),
        ],
        ..MockScenario::default()
    };
    let mut runtime =
        Runtime::create_administration_scenario(&world, 0, scenario).expect("create rich fixture");
    let binding = runtime.run().expect("run rich fixture");
    for _ in 0..8 {
        let state = runtime
            .debug_state(&AuthContext::Administrator)
            .expect("fixture state");
        if !state["scheduled_tasks"]
            .as_object()
            .expect("scheduled tasks")
            .contains_key("trigger-memory")
        {
            break;
        }
        let outcome = runtime.tick(&binding).expect("settle fixture trigger");
        assert_ne!(
            outcome.status, "paused",
            "fixture trigger paused: {outcome:?}"
        );
    }
    let state = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("fixture state after trigger");
    let job_id = state["mind_obligations"]
        .as_object()
        .expect("mind obligations")
        .iter()
        .find(|(_, job)| job["holder"] == "npc-a" && job["status"] == "pending")
        .map(|(id, _)| id.clone())
        .expect("pending mind obligation");
    let revision = runtime
        .save_configuration(
            &AuthContext::Administrator,
            0,
            ConfigPatch {
                changes: BTreeMap::from([("narrative_style".into(), "r1-e10-fixture".into())]),
            },
            "r1-e10-config-001",
        )
        .expect("fixture config revision");
    assert_eq!(revision.revision, 1);
    runtime
        .begin_mind(&AuthContext::Npc("npc-a".into()), &binding, &job_id)
        .expect("fixture pending mind attempt");
    runtime.pause("user").expect("pause fixture");
    let identity = runtime
        .debug_state(&AuthContext::Administrator)
        .expect("fixture identity")["world_identity"]
        .clone();
    let world_id = identity["world_id"].as_str().expect("world id").to_owned();
    let branch_id = identity["branch_id"]
        .as_str()
        .expect("branch id")
        .to_owned();
    drop(runtime);

    let authority_root = root.join("authority root");
    let source_device = "r1-e10-source".to_owned();
    let destination_device = "r1-e10-target".to_owned();
    let source_key = AuthorityKey::new(&source_device, &world_id, &branch_id).expect("source key");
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

    let destination_key =
        AuthorityKey::new(&destination_device, &world_id, &branch_id).expect("destination key");
    let destination_registry = AuthorityRegistry::initialize_destination(
        &authority_root,
        destination_key,
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let offer = DestinationOffer::new(
        "r1-e10-transfer",
        source_device.clone(),
        destination_device.clone(),
        "r1-e10-offer",
        branch_id.clone(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    destination_registry
        .create_destination_offer(
            &TransitionRequest::new("r1-e10-offer-operation", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist offer");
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
    source_registry
        .transition_source_with_offer(
            &TransitionRequest::new_with_binding(
                "r1-e10-source-sealing".to_owned(),
                source_control.writer_generation,
                source_control.revision,
                binding,
                json!({"reason":"r1 E10 CLI black-box fixture"}),
            )
            .expect("source sealing request")
            .with_evidence(TransferEvidence::DestinationOffer(offer))
            .expect("source sealing evidence"),
        )
        .expect("source enters sealing");
    let target_parent = env::temp_dir().join(format!("r1 e10 target parent {}", unique_suffix()));
    fs::create_dir_all(&target_parent).expect("target parent");
    CliFixture {
        root,
        world,
        authority_root,
        target_parent,
        source_registry,
        source_device,
        destination_device,
        world_id,
        branch_id,
    }
}

fn read_json_column(connection: &Connection, sql: &str) -> Value {
    let text: String = connection
        .query_row(sql, [], |row| row.get(0))
        .expect("JSON column");
    serde_json::from_str(&text).expect("valid JSON column")
}

fn read_mirror(connection: &Connection, table: &str) -> Vec<Value> {
    let sql = format!("SELECT id,json FROM {table} ORDER BY id");
    connection
        .prepare(&sql)
        .expect("mirror query")
        .query_map([], |row| {
            let id: String = row.get(0)?;
            let text: String = row.get(1)?;
            let value: Value = serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            Ok(json!({"id": id, "json": value}))
        })
        .expect("mirror rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("mirror values")
}

fn read_events(connection: &Connection) -> Vec<Value> {
    connection
        .prepare(
            "SELECT seq,event_id,sim_time_ms,prev_hash,post_hash,json
             FROM events ORDER BY length(seq),seq",
        )
        .expect("events query")
        .query_map([], |row| {
            let text: String = row.get(5)?;
            let event: Value = serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            Ok(json!({
                "seq": row.get::<_, String>(0)?,
                "event_id": row.get::<_, String>(1)?,
                "sim_time_ms": row.get::<_, String>(2)?,
                "prev_hash": row.get::<_, String>(3)?,
                "post_hash": row.get::<_, String>(4)?,
                "json": event,
            }))
        })
        .expect("event rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("event values")
}

fn raw_snapshot(path: &Path) -> Value {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("read-only snapshot connection");
    connection
        .execute_batch("PRAGMA query_only = ON;")
        .expect("query-only connection");
    let control = read_json_column(&connection, "SELECT json FROM control WHERE id=0");
    let genesis = read_json_column(&connection, "SELECT json FROM genesis WHERE id=0");
    let projection = read_json_column(&connection, "SELECT json FROM projection WHERE id=0");
    let config_revision =
        read_json_column(&connection, "SELECT json FROM config_revisions WHERE id=0");
    let events = read_events(&connection);
    let receipts = read_mirror(&connection, "receipts");
    let tasks = read_mirror(&connection, "tasks");
    let mind_jobs = read_mirror(&connection, "mind_jobs");
    let idempotency = read_mirror(&connection, "idempotency");
    let outbox = read_mirror(&connection, "outbox");
    let config_commands = read_mirror(&connection, "config_commands");
    let counts = json!({
        "events": events.len(),
        "receipts": receipts.len(),
        "tasks": tasks.len(),
        "mind_jobs": mind_jobs.len(),
        "idempotency": idempotency.len(),
        "outbox": outbox.len(),
        "head_seq": control["head_seq"].clone(),
    });
    json!({
        "control": control,
        "genesis": genesis,
        "projection": projection,
        "config_revision": config_revision,
        "events": events,
        "receipts": receipts,
        "tasks": tasks,
        "mind_jobs": mind_jobs,
        "idempotency": idempotency,
        "outbox": outbox,
        "config_commands": config_commands,
        "counts": counts,
    })
}

fn business_snapshot(snapshot: &Value) -> Value {
    let mut object = snapshot.as_object().expect("snapshot object").clone();
    object.remove("control");
    Value::Object(object)
}

fn sha256_json(value: &Value) -> String {
    format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(
            serde_json::to_vec(value).expect("snapshot JSON")
        ))
    )
}

fn write_evidence(name: &str, bytes: &[u8]) {
    let Some(root) = env::var_os("R1_E10_EVIDENCE_DIR") else {
        return;
    };
    let root = PathBuf::from(root);
    fs::create_dir_all(&root).expect("evidence root");
    fs::write(root.join(name), bytes).expect("evidence file");
}

fn write_json_evidence(name: &str, value: &Value) {
    write_evidence(
        name,
        &serde_json::to_vec_pretty(value).expect("evidence JSON"),
    );
}

struct ProcessResult {
    exit_code: i32,
    stdout: String,
    stderr: String,
}

fn run_cli(exe: &Path, label: &str, args: &[String]) -> ProcessResult {
    let exe_dir = exe.parent().expect("external executable parent");
    let mut command = Command::new(exe);
    command.args(args).current_dir(exe_dir).env_clear();
    command.env("PATH", exe_dir);
    if let Some(value) = env::var_os("SystemRoot") {
        command.env("SystemRoot", value);
    }
    if let Some(value) = env::var_os("TEMP") {
        command.env("TEMP", value);
    }
    if let Some(value) = env::var_os("TMP") {
        command.env("TMP", value);
    }
    let output = command.output_bounded().expect("spawn external CLI");
    let result = ProcessResult {
        exit_code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    write_evidence(
        &format!("E10_CLI_{label}_STDOUT.log"),
        result.stdout.as_bytes(),
    );
    write_evidence(
        &format!("E10_CLI_{label}_STDERR.log"),
        result.stderr.as_bytes(),
    );
    write_json_evidence(
        &format!("E10_CLI_{label}_ARGS.json"),
        &json!({"args": args, "exit_code": result.exit_code}),
    );
    result
}

fn last_json(stdout: &str) -> Value {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .last()
        .expect("JSON stdout line")
}

fn path_arg(path: &Path) -> String {
    path.to_str().expect("UTF-8 fixture path").to_owned()
}

fn transfer_args(fixture: &CliFixture, candidate: &Path, target: &Path) -> Vec<String> {
    vec![
        "transfer".into(),
        "--source-db".into(),
        path_arg(&fixture.world),
        "--source-authority-root".into(),
        path_arg(&fixture.authority_root),
        "--source-device-instance".into(),
        fixture.source_device.clone(),
        "--destination-authority-root".into(),
        path_arg(&fixture.authority_root),
        "--destination-device-instance".into(),
        fixture.destination_device.clone(),
        "--world-id".into(),
        fixture.world_id.clone(),
        "--branch-id".into(),
        fixture.branch_id.clone(),
        "--candidate-dir".into(),
        path_arg(candidate),
        "--target-dir".into(),
        path_arg(target),
        "--producer-revision".into(),
        "0123456789abcdef0123456789abcdef01234567".into(),
        "--source-sealing-operation-id".into(),
        "r1-e10-source-sealing".into(),
        "--source-sealed-operation-id".into(),
        "r1-e10-source-sealed".into(),
        "--prepare-operation-id".into(),
        "r1-e10-prepare".into(),
        "--stage-operation-id".into(),
        "r1-e10-stage".into(),
        "--activation-operation-id".into(),
        "r1-e10-activation".into(),
        "--expected-probe-operation-id".into(),
        "r1-e10-probe".into(),
        "--release-operation-id".into(),
        "r1-e10-release".into(),
    ]
}

fn replace_flag(args: &mut [String], flag: &str, value: String) {
    let index = args
        .iter()
        .position(|arg| arg == flag)
        .expect("flag in args");
    args[index + 1] = value;
}

fn executable(root: &Path) -> PathBuf {
    let built = env::var_os("CARGO_BIN_EXE_managed-transfer")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("debug")
                .join("managed-transfer.exe")
        });
    assert!(built.is_file(), "built CLI missing: {}", built.display());
    let external_dir = root.join("external CLI process");
    fs::create_dir_all(&external_dir).expect("external CLI directory");
    let external = external_dir.join("managed-transfer.exe");
    fs::copy(&built, &external).expect("copy executable outside project");
    external
}

fn process_record(label: &str, process: &ProcessResult) -> Value {
    json!({
        "label": label,
        "exit_code": process.exit_code,
        "stdout": process.stdout,
        "stderr": process.stderr,
    })
}

#[test]
fn not_yet_enrolled_world_does_not_report_managed_status() {
    let root = env::temp_dir().join(format!("rw-pending-enrollment-{}", unique_suffix()));
    fs::create_dir(&root).unwrap();
    let world = root.join("world.sqlite");
    let runtime = Runtime::create(&world, 19).unwrap();
    let identity =
        runtime.debug_state(&AuthContext::Administrator).unwrap()["world_identity"].clone();
    let key = AuthorityKey::new(
        "pending-enrollment",
        identity["world_id"].as_str().unwrap(),
        identity["branch_id"].as_str().unwrap(),
    )
    .unwrap();
    drop(runtime);
    let registry_root = root.join("registry");
    // The registry knows the correct world, but that world has not been enrolled.
    let registry = AuthorityRegistry::initialize_new_world(
        &registry_root,
        key.clone(),
        AuthorityBootstrap::default(),
    )
    .unwrap();
    let world_before = fs::read(&world).unwrap();
    let registry_before = fs::read(registry.path()).unwrap();
    let error = Runtime::read_managed_transfer_status(&world, &registry_root, &key).unwrap_err();
    assert_eq!(error.code(), "AUTHORITY_REQUIRED");
    assert_eq!(fs::read(&world).unwrap(), world_before);
    assert_eq!(fs::read(registry.path()).unwrap(), registry_before);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_transfer_cli_external_black_box() {
    let fixture = cli_fixture();
    let exe = executable(&fixture.root);
    let mut process_records = Vec::new();

    let help = run_cli(&exe, "HELP", &["--help".into()]);
    assert_eq!(help.exit_code, 0, "help stderr={}", help.stderr);
    assert!(help.stdout.contains("transfer --source-db"));
    assert!(help.stderr.is_empty());
    process_records.push(process_record("HELP", &help));

    let source_before_status = fs::read(&fixture.world).expect("source bytes before status");
    let registry_before_status =
        fs::read(fixture.source_registry.path()).expect("registry before status");
    let status_args = vec![
        "status".into(),
        "--world-db".into(),
        path_arg(&fixture.world),
        "--authority-root".into(),
        path_arg(&fixture.authority_root),
        "--device-instance".into(),
        fixture.source_device.clone(),
        "--world-id".into(),
        fixture.world_id.clone(),
        "--branch-id".into(),
        fixture.branch_id.clone(),
    ];
    let status = run_cli(&exe, "STATUS_PRE", &status_args);
    assert_eq!(status.exit_code, 0, "status stderr={}", status.stderr);
    let snapshot = last_json(&status.stdout);
    assert_eq!(snapshot["read_only"], true);
    assert_eq!(snapshot["code"], "R1_MANAGED_STATUS_OK");
    assert_eq!(
        snapshot["authority_key_digest"],
        fixture.source_registry.key_digest()
    );
    assert!(snapshot["world"]["run_epoch"].as_str().is_some());
    assert_eq!(snapshot["registry"]["writer_generation"], 1);
    assert_eq!(
        fs::read(&fixture.world).expect("source after status"),
        source_before_status
    );
    assert_eq!(
        fs::read(fixture.source_registry.path()).expect("registry after status"),
        registry_before_status
    );
    process_records.push(process_record("STATUS_PRE", &status));

    let negative_candidate = fixture.root.join("negative candidate");
    let negative_target = fixture.target_parent.join("negative target");
    let mut negative_args = transfer_args(&fixture, &negative_candidate, &negative_target);
    replace_flag(
        &mut negative_args,
        "--destination-device-instance",
        fixture.source_device.clone(),
    );
    let negative = run_cli(&exe, "NEGATIVE_SAME_KEY", &negative_args);
    assert_ne!(negative.exit_code, 0);
    let negative_error = last_json(&negative.stderr);
    assert_eq!(negative_error["code"], "UNSUPPORTED_AUTHORITY_SCOPE");
    assert!(!negative_candidate.exists());
    assert!(!negative_target.exists());
    process_records.push(process_record("NEGATIVE_SAME_KEY", &negative));

    let candidate = fixture.root.join("managed candidate");
    let target = fixture.target_parent.join("managed target");
    let transfer_args = transfer_args(&fixture, &candidate, &target);
    let source_before = raw_snapshot(&fixture.world);
    assert!(source_before["counts"]["events"].as_u64().unwrap_or(0) > 0);
    assert!(source_before["counts"]["tasks"].as_u64().unwrap_or(0) > 0);
    assert!(source_before["counts"]["mind_jobs"].as_u64().unwrap_or(0) > 0);
    assert!(
        !source_before["config_commands"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    write_json_evidence("E10_SOURCE_PRE_TRANSFER.json", &source_before);

    let transfer = run_cli(&exe, "TRANSFER", &transfer_args);
    assert_eq!(transfer.exit_code, 0, "transfer stderr={}", transfer.stderr);
    let transfer_final = last_json(&transfer.stdout);
    assert_eq!(transfer_final["code"], "R1_MANAGED_TRANSFER_OK");
    assert_eq!(transfer_final["source_state"], "RELEASED");
    assert_eq!(transfer_final["destination_state"], "ACTIVE_PAUSED");
    let target_db = PathBuf::from(
        transfer_final["world_db"]
            .as_str()
            .expect("target world db path"),
    );
    assert!(target_db.is_file());
    process_records.push(process_record("TRANSFER", &transfer));

    let target_after_transfer = raw_snapshot(&target_db);
    let source_after_transfer = raw_snapshot(&fixture.world);
    assert_eq!(
        business_snapshot(&source_before),
        business_snapshot(&target_after_transfer),
        "independent raw SQLite business oracle source -> target"
    );
    assert!(
        target_after_transfer["counts"]["events"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(
        target_after_transfer["counts"]["mind_jobs"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(
        target_after_transfer["counts"]["tasks"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(
        !target_after_transfer["config_commands"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    write_json_evidence("E10_TARGET_POST_TRANSFER.json", &target_after_transfer);
    write_json_evidence("E10_SOURCE_POST_TRANSFER.json", &source_after_transfer);

    let status_target_args = vec![
        "status".into(),
        "--world-db".into(),
        path_arg(&target_db),
        "--authority-root".into(),
        path_arg(&fixture.authority_root),
        "--device-instance".into(),
        fixture.destination_device.clone(),
        "--world-id".into(),
        fixture.world_id.clone(),
        "--branch-id".into(),
        fixture.branch_id.clone(),
    ];
    let target_bytes_before_status = fs::read(&target_db).expect("target before status");
    let status_target = run_cli(&exe, "STATUS_TARGET", &status_target_args);
    assert_eq!(
        status_target.exit_code, 0,
        "target status stderr={}",
        status_target.stderr
    );
    assert_eq!(last_json(&status_target.stdout)["read_only"], true);
    assert_eq!(
        fs::read(&target_db).expect("target after status"),
        target_bytes_before_status
    );
    process_records.push(process_record("STATUS_TARGET", &status_target));

    let continue_args = vec![
        "continue".into(),
        "--target-db".into(),
        path_arg(&target_db),
        "--authority-root".into(),
        path_arg(&fixture.authority_root),
        "--device-instance".into(),
        fixture.destination_device.clone(),
        "--world-id".into(),
        fixture.world_id.clone(),
        "--branch-id".into(),
        fixture.branch_id.clone(),
        "--max-ticks".into(),
        "6".into(),
    ];
    let target_before_continue = raw_snapshot(&target_db);
    let source_bytes_before_continue = fs::read(&fixture.world).expect("source before continue");
    let continuation = run_cli(&exe, "CONTINUE", &continue_args);
    assert_eq!(
        continuation.exit_code, 0,
        "continue stderr={}",
        continuation.stderr
    );
    let continuation_final = last_json(&continuation.stdout);
    assert_eq!(continuation_final["code"], "R1_MANAGED_CONTINUE_OK");
    assert_eq!(continuation_final["accepted"]["status"], "progressed");
    process_records.push(process_record("CONTINUE", &continuation));

    let target_after_continue = raw_snapshot(&target_db);
    let source_after_continue = raw_snapshot(&fixture.world);
    let before_events = target_before_continue["counts"]["events"].as_u64().unwrap();
    let after_events = target_after_continue["counts"]["events"].as_u64().unwrap();
    assert_eq!(
        after_events,
        before_events + 1,
        "second PID must add one event"
    );
    assert_eq!(
        source_after_continue["counts"]["head_seq"], source_after_transfer["counts"]["head_seq"],
        "source head must not change during target continuation"
    );
    assert_eq!(
        fs::read(&fixture.world).expect("source after continue"),
        source_bytes_before_continue,
        "target continuation must not write source world"
    );
    write_json_evidence("E10_TARGET_PRE_CONTINUE.json", &target_before_continue);
    write_json_evidence("E10_TARGET_POST_CONTINUE.json", &target_after_continue);
    write_json_evidence("E10_SOURCE_POST_CONTINUE.json", &source_after_continue);
    write_json_evidence(
        "E10_RAW_SQLITE_COMPARISON.json",
        &json!({
            "oracle": "independent_readonly_sqlite_snapshot",
            "business_copy": "PASS",
            "source_pre_transfer_sha256": sha256_json(&source_before),
            "target_post_transfer_sha256": sha256_json(&target_after_transfer),
            "target_pre_continue_event_head": target_before_continue["counts"]["head_seq"],
            "target_post_continue_event_head": target_after_continue["counts"]["head_seq"],
            "target_event_delta": after_events - before_events,
            "source_head_unchanged_during_continue": true,
            "source_bytes_unchanged_during_continue": true,
        }),
    );
    write_json_evidence(
        "E10_CLI_PROCESS_RESULTS.json",
        &json!({"commands": process_records, "external_executable": exe}),
    );
}
