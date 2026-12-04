use realworld::bundle::{
    ExportOptions, export_managed_source, finalize_managed_source_seal,
    issue_managed_transfer_grant_verified,
};
use realworld::bundle_import::{
    admit_managed_destination_activation_verified, bind_managed_destination_stage_verified,
    prepare_managed_destination_verified, publish_managed_destination_activation_verified,
    release_managed_source_verified,
};
use realworld::{AuthorityKey, AuthorityRegistry, AuthorityState, DestinationState, Runtime};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

const HELP: &str = r#"RealWorld R1 managed transfer CLI

用法：
  r1_managed_transfer --help
  r1_managed_transfer transfer --source-db <EXISTING_DB> --source-authority-root <ROOT>
      --source-device-instance <ID> --destination-authority-root <ROOT>
      --destination-device-instance <ID> --world-id <ID> --branch-id <ID>
      --candidate-dir <NEW_DIRECTORY> --target-dir <NEW_DIRECTORY>
      --producer-revision <40_HEX_GIT_SHA>
      --source-sealing-operation-id <ID> --source-sealed-operation-id <ID>
      --prepare-operation-id <ID> --stage-operation-id <ID>
      --activation-operation-id <ID> --expected-probe-operation-id <ID>
      --release-operation-id <ID>
  r1_managed_transfer continue --target-db <EXISTING_DB> --authority-root <ROOT>
      --device-instance <ID> --world-id <ID> --branch-id <ID> [--max-ticks <1..32>]
  r1_managed_transfer status --world-db <EXISTING_DB> --authority-root <ROOT>
      --device-instance <ID> --world-id <ID> --branch-id <ID>

transfer is the only managed write path. It calls the existing trusted APIs in
source-seal, export, verified destination prepare/stage/admission/publish,
source release order. continue reopens the published target and accepts one
existing scheduled continuation through the runtime API. status is read-only.
All successful steps emit one JSON object; failures emit a typed error JSON on
stderr and return a non-zero exit code.
"#;

#[derive(Debug)]
struct CliError {
    code: String,
    stage: &'static str,
}

impl CliError {
    fn new(stage: &'static str, code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            stage,
        }
    }
}

type CliResult<T> = Result<T, CliError>;

fn main() {
    match run() {
        Ok(()) => {}
        Err(error) => {
            eprintln!("{}", json!({"code": error.code, "stage": error.stage}));
            std::process::exit(if error.code == "ARGUMENT_ERROR" { 2 } else { 1 });
        }
    }
}

fn run() -> CliResult<()> {
    let args = env::args_os()
        .skip(1)
        .map(|value| {
            value
                .into_string()
                .map_err(|_| CliError::new("args", "ARGUMENT_ERROR"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if args.len() == 1 && args[0] == "--help" {
        print!("{HELP}");
        return Ok(());
    }
    let Some(command) = args.first().map(String::as_str) else {
        return Err(CliError::new("args", "ARGUMENT_ERROR"));
    };
    let command_args = &args[1..];
    if command_args.len() == 1 && command_args[0] == "--help" {
        print!("{HELP}");
        return Ok(());
    }
    match command {
        "transfer" => run_transfer(command_args),
        "continue" => run_continue(command_args),
        "status" => run_status(command_args),
        _ => Err(CliError::new("args", "ARGUMENT_ERROR")),
    }
}

fn parse_flags(args: &[String], allowed: &[&str]) -> CliResult<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        if !allowed.contains(&flag) || index + 1 >= args.len() || args[index + 1].is_empty() {
            return Err(CliError::new("args", "ARGUMENT_ERROR"));
        }
        if values
            .insert(flag.to_owned(), args[index + 1].clone())
            .is_some()
        {
            return Err(CliError::new("args", "ARGUMENT_ERROR"));
        }
        index += 2;
    }
    Ok(values)
}

fn required(values: &BTreeMap<String, String>, flag: &'static str) -> CliResult<String> {
    values
        .get(flag)
        .cloned()
        .ok_or_else(|| CliError::new("args", "ARGUMENT_ERROR"))
}

fn optional(values: &BTreeMap<String, String>, flag: &str) -> Option<String> {
    values.get(flag).cloned()
}

fn path_flag(values: &BTreeMap<String, String>, flag: &'static str) -> CliResult<PathBuf> {
    Ok(PathBuf::from(required(values, flag)?))
}

fn valid_operation_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn validate_id(values: &BTreeMap<String, String>, flag: &'static str) -> CliResult<String> {
    let value = required(values, flag)?;
    if !valid_operation_id(&value) {
        return Err(CliError::new("args", "INVALID_SCHEMA"));
    }
    Ok(value)
}

fn existing_directory(path: &Path, stage: &'static str) -> CliResult<PathBuf> {
    if !path.is_dir() {
        return Err(CliError::new(stage, "AUTHORITY_MISSING"));
    }
    fs::canonicalize(path).map_err(|_| CliError::new(stage, "UNSUPPORTED_AUTHORITY_SCOPE"))
}

fn existing_file(path: &Path, stage: &'static str) -> CliResult<PathBuf> {
    if !path.is_file() {
        return Err(CliError::new(stage, "STORAGE_ERROR"));
    }
    fs::canonicalize(path).map_err(|_| CliError::new(stage, "STORAGE_ERROR"))
}

fn new_directory_path(path: &Path, stage: &'static str) -> CliResult<PathBuf> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(CliError::new(stage, "UNSAFE_PATH"));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| CliError::new(stage, "UNSAFE_PATH"))?;
    let name = path
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| CliError::new(stage, "UNSAFE_PATH"))?;
    let parent =
        fs::canonicalize(parent).map_err(|_| CliError::new(stage, "OUTPUT_WRITE_FAILED"))?;
    let normalized = parent.join(name);
    if normalized.exists() {
        return Err(CliError::new(stage, "OUTPUT_ALREADY_EXISTS"));
    }
    Ok(normalized)
}

fn authority_key(
    values: &BTreeMap<String, String>,
    device_flag: &'static str,
    world_id: &str,
    branch_id: &str,
) -> CliResult<AuthorityKey> {
    AuthorityKey::new(required(values, device_flag)?, world_id, branch_id)
        .map_err(|error| CliError::new("authority_preflight", error.code()))
}

fn emit(value: Value) {
    println!("{value}");
}

fn run_transfer(args: &[String]) -> CliResult<()> {
    let values = parse_flags(
        args,
        &[
            "--source-db",
            "--source-authority-root",
            "--source-device-instance",
            "--destination-authority-root",
            "--destination-device-instance",
            "--world-id",
            "--branch-id",
            "--candidate-dir",
            "--target-dir",
            "--producer-revision",
            "--source-sealing-operation-id",
            "--source-sealed-operation-id",
            "--prepare-operation-id",
            "--stage-operation-id",
            "--activation-operation-id",
            "--expected-probe-operation-id",
            "--release-operation-id",
        ],
    )?;
    let world_id = required(&values, "--world-id")?;
    let branch_id = required(&values, "--branch-id")?;
    if !valid_operation_id(&world_id) || !valid_operation_id(&branch_id) {
        return Err(CliError::new("args", "INVALID_SCHEMA"));
    }
    let source_key = authority_key(&values, "--source-device-instance", &world_id, &branch_id)?;
    let destination_key = authority_key(
        &values,
        "--destination-device-instance",
        &world_id,
        &branch_id,
    )?;
    if source_key == destination_key {
        return Err(CliError::new(
            "authority_preflight",
            "UNSUPPORTED_AUTHORITY_SCOPE",
        ));
    }
    let source_root = existing_directory(
        &path_flag(&values, "--source-authority-root")?,
        "source_registry",
    )?;
    let destination_root = existing_directory(
        &path_flag(&values, "--destination-authority-root")?,
        "destination_registry",
    )?;
    if source_root != destination_root {
        return Err(CliError::new(
            "authority_preflight",
            "UNSUPPORTED_AUTHORITY_SCOPE",
        ));
    }
    let source_db = existing_file(&path_flag(&values, "--source-db")?, "source_preflight")?;
    let candidate_dir = new_directory_path(
        &path_flag(&values, "--candidate-dir")?,
        "candidate_preflight",
    )?;
    let target_dir = new_directory_path(&path_flag(&values, "--target-dir")?, "target_preflight")?;
    if candidate_dir == target_dir || candidate_dir == source_db || target_dir == source_db {
        return Err(CliError::new("path_preflight", "UNSAFE_PATH"));
    }
    let producer_revision = required(&values, "--producer-revision")?;
    if producer_revision.len() != 40
        || !producer_revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(CliError::new("args", "ARGUMENT_ERROR"));
    }
    let source_sealing_operation_id = validate_id(&values, "--source-sealing-operation-id")?;
    let source_sealed_operation_id = validate_id(&values, "--source-sealed-operation-id")?;
    let prepare_operation_id = validate_id(&values, "--prepare-operation-id")?;
    let stage_operation_id = validate_id(&values, "--stage-operation-id")?;
    let activation_operation_id = validate_id(&values, "--activation-operation-id")?;
    let expected_probe_operation_id = validate_id(&values, "--expected-probe-operation-id")?;
    let release_operation_id = validate_id(&values, "--release-operation-id")?;
    let source_registry = AuthorityRegistry::open_existing(&source_root, source_key.clone())
        .map_err(|error| CliError::new("source_registry", error.code()))?;
    let destination_registry =
        AuthorityRegistry::open_existing(&destination_root, destination_key.clone())
            .map_err(|error| CliError::new("destination_registry", error.code()))?;
    let source_control = source_registry
        .read_control()
        .map_err(|error| CliError::new("source_preflight", error.code()))?;
    let destination_control = destination_registry
        .read_control()
        .map_err(|error| CliError::new("destination_preflight", error.code()))?;
    let offer = destination_control
        .destination_offer
        .clone()
        .ok_or_else(|| CliError::new("destination_preflight", "REGISTRY_STATE"))?;
    if offer.source_instance_id != source_key.device_instance_id()
        || offer.destination_instance_id != destination_key.device_instance_id()
        || offer.branch_id != branch_id
    {
        return Err(CliError::new("destination_preflight", "TRANSFER_MISMATCH"));
    }
    emit(json!({
        "step": "preflight",
        "status": "READY",
        "source_authority_key_digest": source_registry.key_digest(),
        "destination_authority_key_digest": destination_registry.key_digest(),
        "source_state": format!("{:?}", source_control.state),
        "destination_state": format!("{:?}", destination_control.destination_state),
        "world_id": world_id,
        "branch_id": branch_id,
    }));

    let pause = Runtime::recover_source_seal_pause(
        &source_db,
        source_registry.clone(),
        &source_sealing_operation_id,
    )
    .map_err(|error| CliError::new("source_seal_pause", error.code()))?;
    emit(json!({
        "step": "source_seal_pause",
        "code": "SOURCE_SEAL_PAUSED",
        "operation_id": source_sealing_operation_id,
        "run_epoch": pause.run_epoch,
        "event_head": pause.head_seq,
    }));

    let export = export_managed_source(
        ExportOptions {
            source_db: source_db.clone(),
            output_dir: candidate_dir.clone(),
            profile: "WORLD_DATA".into(),
            producer_revision: producer_revision.to_ascii_lowercase(),
        },
        &source_registry,
        &source_sealing_operation_id,
    )
    .map_err(|error| CliError::new("managed_export", error.code()))?;
    emit(json!({
        "step": "export",
        "code": "BUNDLE_EXPORT_OK",
        "snapshot_id": export.snapshot_id,
        "root_digest": export.root_digest,
        "section_count": export.section_count,
        "object_count": export.object_count,
        "publication_durability": export.publication_durability,
    }));

    let sealed = finalize_managed_source_seal(
        &source_db,
        &candidate_dir,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
    )
    .map_err(|error| CliError::new("source_seal_finalize", error.code()))?;
    emit(json!({
        "step": "source_sealed",
        "code": "SOURCE_SEALED",
        "operation_id": sealed.operation_id,
        "phase": format!("{:?}", sealed.phase),
        "revision": sealed.revision,
    }));

    let grant = issue_managed_transfer_grant_verified(
        &source_db,
        &candidate_dir,
        &source_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
        offer,
    )
    .map_err(|error| CliError::new("transfer_grant", error.code()))?;
    emit(json!({
        "step": "transfer_grant",
        "code": "TRANSFER_GRANT_VERIFIED",
        "transfer_id": grant.binding.transfer_id,
        "bundle_digest": grant.source_seal_receipt.bundle_digest,
    }));

    let prepared = prepare_managed_destination_verified(
        &source_db,
        &candidate_dir,
        &source_registry,
        &destination_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target_dir,
    )
    .map_err(|error| CliError::new("destination_prepare", error.code()))?;
    emit(json!({
        "step": "destination_prepare",
        "code": "DESTINATION_PREPARED",
        "operation_id": prepared.prepare_operation_id,
        "transfer_id": prepared.transfer_id,
        "bundle_digest": prepared.bundle_digest,
        "authority_stage_transition": prepared.authority_stage_transition,
    }));

    let staged = bind_managed_destination_stage_verified(
        &source_db,
        &candidate_dir,
        &source_registry,
        &destination_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target_dir,
        &stage_operation_id,
    )
    .map_err(|error| CliError::new("destination_stage", error.code()))?;
    emit(json!({
        "step": "destination_stage",
        "code": "DESTINATION_STAGED",
        "operation_id": staged.stage_operation_id,
        "destination_revision": staged.destination_revision,
        "stage_tree_sha256": staged.stage_tree_sha256,
        "destination_state": staged.destination_stage,
        "writer_ownership": staged.writer_ownership,
    }));

    let admitted = admit_managed_destination_activation_verified(
        &source_db,
        &candidate_dir,
        &source_registry,
        &destination_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target_dir,
        &stage_operation_id,
        &activation_operation_id,
        &expected_probe_operation_id,
    )
    .map_err(|error| CliError::new("destination_admission", error.code()))?;
    emit(json!({
        "step": "destination_admission",
        "code": "DESTINATION_ACTIVATION_ADMITTED",
        "operation_id": admitted.activation_operation_id,
        "pending_revision": admitted.pending_revision,
        "destination_state": admitted.destination_state,
        "writer_ownership": admitted.writer_ownership,
    }));

    let published = publish_managed_destination_activation_verified(
        &source_db,
        &candidate_dir,
        &source_registry,
        &destination_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target_dir,
        &stage_operation_id,
        &activation_operation_id,
        &expected_probe_operation_id,
    )
    .map_err(|error| CliError::new("destination_publish", error.code()))?;
    emit(json!({
        "step": "destination_publish",
        "code": "DESTINATION_ACTIVE_PAUSED",
        "operation_id": published.activation_operation_id,
        "published_dir": published.published_dir.display().to_string(),
        "world_db": published.world_db.display().to_string(),
        "destination_revision": published.destination_revision,
        "destination_state": published.destination_state,
        "world_run_state": published.world_run_state,
        "writer_ownership": published.writer_ownership,
    }));

    let released = release_managed_source_verified(
        &source_db,
        &candidate_dir,
        &source_registry,
        &destination_registry,
        &source_sealing_operation_id,
        &source_sealed_operation_id,
        &grant,
        &prepare_operation_id,
        &target_dir,
        &stage_operation_id,
        &activation_operation_id,
        &expected_probe_operation_id,
        &release_operation_id,
    )
    .map_err(|error| CliError::new("source_release", error.code()))?;
    emit(json!({
        "step": "source_release",
        "code": "SOURCE_RELEASED",
        "operation_id": released.release_operation_id,
        "source_state": released.source_state,
        "destination_state": released.destination_state,
    }));
    emit(json!({
        "code": "R1_MANAGED_TRANSFER_OK",
        "source_state": released.source_state,
        "destination_state": released.destination_state,
        "transfer_id": released.transfer_id,
        "world_db": published.world_db.display().to_string(),
        "source_authority_key_digest": source_registry.key_digest(),
        "destination_authority_key_digest": destination_registry.key_digest(),
    }));
    Ok(())
}

fn run_continue(args: &[String]) -> CliResult<()> {
    let values = parse_flags(
        args,
        &[
            "--target-db",
            "--authority-root",
            "--device-instance",
            "--world-id",
            "--branch-id",
            "--max-ticks",
        ],
    )?;
    let target_db = existing_file(&path_flag(&values, "--target-db")?, "continue_preflight")?;
    let authority_root = existing_directory(
        &path_flag(&values, "--authority-root")?,
        "continue_registry",
    )?;
    let world_id = required(&values, "--world-id")?;
    let branch_id = required(&values, "--branch-id")?;
    let key = authority_key(&values, "--device-instance", &world_id, &branch_id)?;
    let max_ticks = optional(&values, "--max-ticks")
        .map(|value| {
            value
                .parse::<u32>()
                .map_err(|_| CliError::new("args", "ARGUMENT_ERROR"))
        })
        .transpose()?
        .unwrap_or(6);
    if !(1..=32).contains(&max_ticks) {
        return Err(CliError::new("args", "ARGUMENT_ERROR"));
    }
    let registry = AuthorityRegistry::open_existing(&authority_root, key)
        .map_err(|error| CliError::new("continue_registry", error.code()))?;
    let control = registry
        .read_control()
        .map_err(|error| CliError::new("continue_preflight", error.code()))?;
    if control.state != AuthorityState::Active
        || control.destination_state != DestinationState::ActivePaused
    {
        return Err(CliError::new("continue_preflight", "REGISTRY_STATE"));
    }
    let mut runtime = Runtime::open_managed(&target_db, registry)
        .map_err(|error| CliError::new("target_reopen", error.code()))?;
    let opened = runtime
        .status()
        .map_err(|error| CliError::new("target_status", error.code()))?;
    let binding = runtime
        .run()
        .map_err(|error| CliError::new("target_run", error.code()))?;
    let mut outcomes = Vec::new();
    let mut accepted = None;
    for tick_index in 0..max_ticks {
        let outcome = runtime
            .tick(&binding)
            .map_err(|error| CliError::new("target_continue", error.code()))?;
        outcomes.push(json!({
            "tick": tick_index + 1,
            "status": outcome.status,
            "reason_code": outcome.reason_code,
            "event_id": outcome.event_id,
            "task_id": outcome.task_id,
        }));
        if outcome.status == "progressed" {
            accepted = Some(outcome);
            break;
        }
    }
    let Some(accepted) = accepted else {
        let _ = runtime.pause("error");
        return Err(CliError::new("target_continue", "CONTINUATION_NO_PROGRESS"));
    };
    let paused = runtime
        .pause("user")
        .map_err(|error| CliError::new("target_pause", error.code()))?;
    let after = runtime
        .status()
        .map_err(|error| CliError::new("target_status", error.code()))?;
    emit(json!({
        "code": "R1_MANAGED_CONTINUE_OK",
        "opened": {
            "run_epoch": opened.run_epoch,
            "event_head": opened.head_seq,
            "run_state": opened.run_state,
        },
        "accepted": {
            "status": accepted.status,
            "event_id": accepted.event_id,
            "task_id": accepted.task_id,
        },
        "ticks": outcomes,
        "paused": {
            "run_epoch": paused.run_epoch,
            "event_head": paused.head_seq,
            "run_state": after.run_state,
        },
    }));
    Ok(())
}

fn read_json_row(path: &Path, table: &'static str) -> CliResult<Value> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| CliError::new("status", "STORAGE_ERROR"))?;
    let sql = match table {
        "control" => "SELECT json FROM control WHERE id=0",
        "writer_control" => "SELECT json FROM writer_control WHERE id=0",
        _ => return Err(CliError::new("status", "INVALID_SCHEMA")),
    };
    let text: String = connection
        .query_row(sql, [], |row| row.get(0))
        .map_err(|_| CliError::new("status", "CORRUPT_STATE"))?;
    serde_json::from_str(&text).map_err(|_| CliError::new("status", "CORRUPT_STATE"))
}

fn read_latest_operation(path: &Path) -> CliResult<Option<Value>> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| CliError::new("status", "STORAGE_ERROR"))?;
    let row: Option<(String, String, String)> = connection
        .query_row(
            "SELECT operation_id,phase,revision FROM transfer_operations ORDER BY rowid DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|_| CliError::new("status", "CORRUPT_STATE"))?;
    Ok(row.map(|(operation_id, phase, revision)| {
        json!({"operation_id": operation_id, "phase": phase, "revision": revision})
    }))
}

fn run_status(args: &[String]) -> CliResult<()> {
    let values = parse_flags(
        args,
        &[
            "--world-db",
            "--authority-root",
            "--device-instance",
            "--world-id",
            "--branch-id",
        ],
    )?;
    let world_db = existing_file(&path_flag(&values, "--world-db")?, "status")?;
    let authority_root = existing_directory(&path_flag(&values, "--authority-root")?, "status")?;
    let world_id = required(&values, "--world-id")?;
    let branch_id = required(&values, "--branch-id")?;
    let key = authority_key(&values, "--device-instance", &world_id, &branch_id)?;
    let registry_path = authority_root.join(format!("{}.sqlite", key.key_digest()));
    if !registry_path.is_file() {
        return Err(CliError::new("status", "AUTHORITY_MISSING"));
    }
    let registry_control = read_json_row(&registry_path, "writer_control")?;
    let world_control = read_json_row(&world_db, "control")?;
    let last_operation = read_latest_operation(&registry_path)?;
    emit(json!({
        "code": "R1_MANAGED_STATUS_OK",
        "read_only": true,
        "authority_key_digest": key.key_digest(),
        "registry": registry_control,
        "world": {
            "run_epoch": world_control.get("run_epoch"),
            "head_seq": world_control.get("head_seq"),
            "sim_time_ms": world_control.get("sim_time_ms"),
            "run_state": world_control.get("run_state"),
            "writer_state": world_control.get("writer_state"),
        },
        "last_operation": last_operation,
    }));
    Ok(())
}
