use realworld::{
    AuthContext, EXPERIMENT_PROTOCOL_VERSION, ExecutionClockSample, ExternalBranchRegistry,
    HostContextPlan, JobCommand, ManualExecutionClock, MockCompletion, MockExecutionPolicy,
    MockRunSpec, MockScript, OpenRole, OpenRuntime, RunSnapshot, RunState, StopReason,
    StudyManifestV1, StudyTraceBundleV1, canonical_json, parse_json_strict, validate_study_plan,
    validate_trace_bundle,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const CLI_SCHEMA_ERROR: i32 = 2;
const CLI_BLOCKED: i32 = 3;

#[derive(Debug)]
struct CliFailure {
    code: &'static str,
    exit: i32,
}

impl CliFailure {
    fn command(code: &'static str) -> Self {
        Self { code, exit: 1 }
    }

    fn schema(code: &'static str) -> Self {
        Self {
            code,
            exit: CLI_SCHEMA_ERROR,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockCaseV1 {
    protocol_version: String,
    case_id: String,
    run_id: String,
    pack: realworld::WorldPackSnapshot,
    branch_id: String,
    jobs: Vec<MockSetupJob>,
    policy: MockExecutionPolicy,
    script: MockScript,
    expected: MockExpected,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockSetupJob {
    job_id_expected: String,
    role: OpenRole,
    actor_id: String,
    original_text: String,
    context_read_keys: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockExpected {
    terminal_run_state: String,
    accepted_event_count: u64,
    receipt_count: u64,
    outbox_count: u64,
    narration_count: u64,
    job_outcomes: BTreeMap<String, String>,
    stop_reason_or_none: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct CaseResult {
    protocol_version: String,
    case_id: String,
    passed: bool,
    actual: ActualCase,
    expected: ExpectedCaseOutput,
    mismatches: Vec<String>,
    target_db: String,
    registry_db: String,
    request_digest_set: Vec<String>,
    real_model_calls: u64,
    mock_invocations: u64,
    billing: String,
}

#[derive(Debug, Clone, Serialize)]
struct ActualCase {
    terminal_run_state: String,
    accepted_event_count: u64,
    receipt_count: u64,
    outbox_count: u64,
    narration_count: u64,
    job_outcomes: BTreeMap<String, String>,
    stop_reason_or_none: Option<String>,
    issued_calls: u64,
    reserved_tokens: u64,
    in_flight: u64,
    unknown_call_ids: Vec<String>,
    ledger_digest: String,
    projection_digest: String,
    replay_digest: String,
}

#[derive(Debug, Clone, Serialize)]
struct ExpectedCaseOutput {
    terminal_run_state: String,
    accepted_event_count: u64,
    receipt_count: u64,
    outbox_count: u64,
    narration_count: u64,
    job_outcomes: BTreeMap<String, String>,
    stop_reason_or_none: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct RunManifest {
    artifact_protocol: String,
    case_id: Option<String>,
    study_id: Option<String>,
    implementation: String,
    implementation_fingerprint: String,
    case_fixture_digest: Option<String>,
    execution_mode: String,
    real_model_calls: u64,
    mock_invocations: u64,
    unknown_usage_calls: Vec<String>,
    billing: String,
    live_execution: String,
    conclusion: String,
}

#[derive(Debug, Clone)]
struct ScheduledDelivery {
    at_ms: u64,
    order: u64,
    completion: MockCompletion,
}

fn main() {
    let exit = match run_cli() {
        Ok(exit) => exit,
        Err(error) => {
            eprintln!("{}", error.code);
            error.exit
        }
    };
    std::process::exit(exit);
}

fn run_cli() -> Result<i32, CliFailure> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        return Err(CliFailure::command("INVALID_SCHEMA"));
    };
    let flags = parse_flags(args)?;
    match command.as_str() {
        "run-mock" => {
            let case = flags
                .get("--case")
                .ok_or_else(|| CliFailure::command("INVALID_SCHEMA"))?;
            let output = flags
                .get("--output")
                .ok_or_else(|| CliFailure::command("INVALID_SCHEMA"))?;
            if flags.contains_key("--manifest") || flags.contains_key("--trace") {
                return Err(CliFailure::command("INVALID_SCHEMA"));
            }
            run_mock_command(case, output)
        }
        "validate-plan" => {
            let manifest = flags
                .get("--manifest")
                .ok_or_else(|| CliFailure::command("INVALID_SCHEMA"))?;
            let output = flags
                .get("--output")
                .ok_or_else(|| CliFailure::command("INVALID_SCHEMA"))?;
            if flags.contains_key("--case") {
                return Err(CliFailure::command("INVALID_SCHEMA"));
            }
            validate_plan_command(manifest, flags.get("--trace").map(String::as_str), output)
        }
        _ => Err(CliFailure::command("INVALID_SCHEMA")),
    }
}

fn parse_flags(args: impl Iterator<Item = String>) -> Result<BTreeMap<String, String>, CliFailure> {
    let values: Vec<String> = args.collect();
    let mut flags = BTreeMap::new();
    let mut index = 0;
    while index < values.len() {
        let name = &values[index];
        if !name.starts_with("--")
            || index + 1 >= values.len()
            || values[index + 1].starts_with("--")
        {
            return Err(CliFailure::command("INVALID_SCHEMA"));
        }
        if flags
            .insert(name.clone(), values[index + 1].clone())
            .is_some()
        {
            return Err(CliFailure::command("INVALID_SCHEMA"));
        }
        index += 2;
    }
    Ok(flags)
}

fn run_mock_command(case_path: &str, output_path: &str) -> Result<i32, CliFailure> {
    let (case, case_value) = read_json::<MockCaseV1>(Path::new(case_path))?;
    reject_forbidden_fixture_fields(&case_value)?;
    validate_case(&case)?;
    let output = prepare_empty_output(Path::new(output_path))?;
    let case_digest = digest_value(&case_value)?;
    let implementation = implementation_fingerprint();
    let result = execute_case(&case, &output)?;
    write_json(&output.join("case_result.json"), &result)?;
    write_json(
        &output.join("run_manifest.json"),
        &RunManifest {
            artifact_protocol: "wp4ab.evidence/1".into(),
            case_id: Some(case.case_id.clone()),
            study_id: None,
            implementation: implementation.clone(),
            implementation_fingerprint: implementation,
            case_fixture_digest: Some(case_digest),
            execution_mode: "mock".into(),
            real_model_calls: 0,
            mock_invocations: result.mock_invocations,
            unknown_usage_calls: result.actual.unknown_call_ids.clone(),
            billing: "mock_zero".into(),
            live_execution: "not_run".into(),
            conclusion: if result.passed {
                "MOCK_CASE_PASS".into()
            } else {
                "MOCK_CASE_FAIL".into()
            },
        },
    )?;
    println!(
        "case_id={} status={} target_db={} real_model_calls=0 mock_invocations={}",
        case.case_id,
        if result.passed { "pass" } else { "fail" },
        result.target_db,
        result.mock_invocations
    );
    Ok(if result.passed { 0 } else { 1 })
}

fn validate_plan_command(
    manifest_path: &str,
    trace_path: Option<&str>,
    output_path: &str,
) -> Result<i32, CliFailure> {
    let (manifest, _) = read_json::<StudyManifestV1>(Path::new(manifest_path))?;
    let bundle = trace_path
        .map(|path| read_json::<StudyTraceBundleV1>(Path::new(path)).map(|(value, _)| value))
        .transpose()?;
    let report = match bundle.as_ref() {
        Some(bundle) => validate_trace_bundle(&manifest, bundle),
        None => validate_study_plan(&manifest),
    }
    .map_err(|error| CliFailure::schema(error.code()))?;
    let output = prepare_empty_output(Path::new(output_path))?;
    write_json(&output.join("study_gate_report.json"), &report)?;
    write_json(
        &output.join("run_manifest.json"),
        &RunManifest {
            artifact_protocol: "wp4ab.evidence/1".into(),
            case_id: None,
            study_id: Some(report.study_id.clone()),
            implementation: manifest.implementation_sha.clone(),
            implementation_fingerprint: manifest.implementation_sha.clone(),
            case_fixture_digest: None,
            execution_mode: manifest.execution_mode.clone(),
            real_model_calls: 0,
            mock_invocations: 0,
            unknown_usage_calls: Vec::new(),
            billing: "mock_zero".into(),
            live_execution: "not_run".into(),
            conclusion: report.conclusion.clone(),
        },
    )?;
    println!(
        "study_id={} status={} run_allowed={} real_model_calls=0",
        report.study_id, report.conclusion, report.run_allowed
    );
    Ok(if report.run_allowed { 0 } else { CLI_BLOCKED })
}

fn execute_case(case: &MockCaseV1, output: &Path) -> Result<CaseResult, CliFailure> {
    let staged = output.join("staged.db");
    let target = output.join("target.db");
    let registry_path = output.join("registry.db");
    let operation_id = format!("op-{}", case.case_id);
    let session_id = format!("mock-session-{}", case.case_id);

    {
        let runtime =
            OpenRuntime::create_with_branch(&staged, case.pack.clone(), case.branch_id.clone())
                .map_err(|error| CliFailure::command(error.code()))?;
        drop(runtime);
    }

    let staged_digest = file_digest(&staged)?;
    let mut registry = ExternalBranchRegistry::open(&registry_path)
        .map_err(|error| CliFailure::command(error.code()))?;
    registry
        .begin(&operation_id, &staged, &target, &staged_digest)
        .and_then(|_| registry.stage(&operation_id))
        .and_then(|_| registry.verify(&operation_id))
        .and_then(|_| registry.publish(&operation_id))
        .and_then(|_| registry.grant_writer(&operation_id, &target, &case.pack.digest))
        .map_err(|error| CliFailure::command(error.code()))?;

    let mut runtime = OpenRuntime::open_with_registry(
        &target,
        case.pack.clone(),
        case.branch_id.clone(),
        &registry_path,
        &operation_id,
    )
    .map_err(|error| CliFailure::command(error.code()))?;
    runtime
        .enable_trusted_batch(&AuthContext::Administrator)
        .map_err(|error| CliFailure::command(error.code()))?;
    let (dispatch_set_id, job_ids) = {
        let draft = runtime
            .begin_dispatch_set(&AuthContext::Administrator, 0)
            .map_err(|error| CliFailure::command(error.code()))?;
        let mut job_ids = Vec::new();
        for setup in &case.jobs {
            let plan = HostContextPlan::for_read_keys(setup.context_read_keys.clone());
            let submission = match setup.role {
                OpenRole::ActorIntent if setup.actor_id == "player" => runtime
                    .submit_text_with_host_context(AuthContext::Player, &setup.original_text, plan),
                OpenRole::NpcSpeech if setup.actor_id != "player" && !setup.actor_id.is_empty() => {
                    runtime.submit_npc_speech_with_host_context(
                        AuthContext::Npc(setup.actor_id.clone()),
                        &setup.original_text,
                        plan,
                    )
                }
                _ => return Err(CliFailure::schema("INVALID_SCHEMA")),
            }
            .map_err(|error| CliFailure::command(error.code()))?;
            if submission.job_id != setup.job_id_expected {
                return Err(CliFailure::command("FIXTURE_JOB_ID_MISMATCH"));
            }
            runtime
                .register_dispatched_job(
                    &AuthContext::Administrator,
                    &draft.dispatch_set_id,
                    &submission.job_id,
                )
                .map_err(|error| CliFailure::command(error.code()))?;
            job_ids.push(submission.job_id);
        }
        runtime
            .seal_dispatch_set(&AuthContext::Administrator, &draft.dispatch_set_id)
            .map_err(|error| CliFailure::command(error.code()))?;
        (draft.dispatch_set_id, job_ids)
    };
    let mut host = runtime
        .attach_mock_execution(&AuthContext::Administrator, &session_id)
        .map_err(|error| CliFailure::command(error.code()))?;
    let spec = MockRunSpec {
        protocol_version: EXPERIMENT_PROTOCOL_VERSION.into(),
        run_id: case.run_id.clone(),
        dispatch_set_id,
        execution_mode: "mock".into(),
        commands: case
            .jobs
            .iter()
            .zip(job_ids.iter())
            .map(|(job, job_id)| JobCommand {
                job_id: job_id.clone(),
                original_text: job.original_text.clone(),
            })
            .collect(),
        policy: case.policy.clone(),
    };
    host.bind_run(
        &AuthContext::Administrator,
        spec,
        ExecutionClockSample {
            session_id: session_id.clone(),
            monotonic_ms: 0,
        },
    )
    .map_err(|error| CliFailure::command(error.code()))?;

    let mut adapter = realworld::ScriptedExecutionAdapter::new(case.script.clone())
        .map_err(|error| CliFailure::command(error.code()))?;
    let (snapshot, request_digest_set) =
        drive_mock_run(&mut host, &mut adapter, &session_id, &case.run_id)?;
    let evidence = host
        .evidence_snapshot(&AuthContext::ResearcherReadOnly, &case.run_id)
        .map_err(|error| CliFailure::command(error.code()))?;
    write_json(&output.join("execution_evidence.json"), &evidence)?;
    let actual = actual_case(&host, &snapshot)?;
    let expected = ExpectedCaseOutput {
        terminal_run_state: case.expected.terminal_run_state.clone(),
        accepted_event_count: case.expected.accepted_event_count,
        receipt_count: case.expected.receipt_count,
        outbox_count: case.expected.outbox_count,
        narration_count: case.expected.narration_count,
        job_outcomes: case.expected.job_outcomes.clone(),
        stop_reason_or_none: case.expected.stop_reason_or_none.clone(),
    };
    let mismatches = compare_expected(&actual, &expected);
    Ok(CaseResult {
        protocol_version: "wp4ab.case-result/1".into(),
        case_id: case.case_id.clone(),
        passed: mismatches.is_empty(),
        actual,
        expected,
        mismatches,
        target_db: target.to_string_lossy().into_owned(),
        registry_db: registry_path.to_string_lossy().into_owned(),
        request_digest_set,
        real_model_calls: 0,
        mock_invocations: adapter.invocations(),
        billing: "mock_zero".into(),
    })
}

fn drive_mock_run(
    host: &mut realworld::MockExecutionHost,
    adapter: &mut realworld::ScriptedExecutionAdapter,
    session_id: &str,
    run_id: &str,
) -> Result<(RunSnapshot, Vec<String>), CliFailure> {
    let mut clock = ManualExecutionClock::new(session_id.to_string())
        .map_err(|error| CliFailure::command(error.code()))?;
    let mut scheduled = Vec::new();
    let mut deadlines = BTreeMap::<String, u64>::new();
    let mut request_digests = BTreeSet::new();
    let mut order = 0u64;
    for _step in 0..512 {
        let now = clock.sample();
        let snapshot = host
            .read_run(&AuthContext::ResearcherReadOnly, run_id)
            .map_err(|error| CliFailure::command(error.code()))?;
        if snapshot.state.terminal() {
            return Ok((snapshot, request_digests.into_iter().collect()));
        }
        let calls = match host.next_calls(&AuthContext::Administrator, run_id, now.clone()) {
            Ok(calls) => calls,
            Err(error) if matches!(error.code(), "RUN_DEADLINE" | "LIMIT_REACHED") => {
                let snapshot = host
                    .read_run(&AuthContext::ResearcherReadOnly, run_id)
                    .map_err(|read_error| CliFailure::command(read_error.code()))?;
                return Ok((snapshot, request_digests.into_iter().collect()));
            }
            Err(error) => return Err(CliFailure::command(error.code())),
        };
        for call in calls {
            request_digests.insert(call.request_digest.clone());
            deadlines.insert(call.call_id.clone(), call.deadline_monotonic_ms);
            let deliveries = match adapter.invoke(&call) {
                Ok(deliveries) => deliveries,
                Err(error) if error.code() == "SCRIPT_MISSING" => {
                    let _ = host.stop_run(
                        &AuthContext::Administrator,
                        run_id,
                        StopReason::ScriptMissing,
                    );
                    return Err(CliFailure::command("SCRIPT_MISSING"));
                }
                Err(error) => return Err(CliFailure::command(error.code())),
            };
            host.note_mock_invocation();
            for delivery in deliveries {
                let at_ms = now
                    .monotonic_ms
                    .checked_add(delivery.deliver_at_monotonic_ms)
                    .ok_or_else(|| CliFailure::command("OVERFLOW"))?;
                scheduled.push(ScheduledDelivery {
                    at_ms,
                    order,
                    completion: delivery.completion,
                });
                order = order
                    .checked_add(1)
                    .ok_or_else(|| CliFailure::command("OVERFLOW"))?;
            }
        }

        scheduled.sort_by_key(|delivery| (delivery.at_ms, delivery.order));
        let next_delivery = scheduled.first().map(|delivery| delivery.at_ms);
        let next_deadline = deadlines.values().copied().min();
        let next_time = match (next_delivery, next_deadline) {
            (Some(delivery), Some(deadline)) => delivery.min(deadline),
            (Some(delivery), None) => delivery,
            (None, Some(deadline)) => deadline,
            (None, None) => {
                let _ = host.stop_run(&AuthContext::Administrator, run_id, StopReason::NoProgress);
                return Err(CliFailure::command("NO_PROGRESS"));
            }
        };
        let next_time = next_time.max(now.monotonic_ms);
        clock
            .advance_to(next_time)
            .map_err(|error| CliFailure::command(error.code()))?;
        let at = clock.sample();
        let _ = host
            .advance_deadlines(&AuthContext::Administrator, run_id, at.clone())
            .map_err(|error| CliFailure::command(error.code()))?;
        deadlines.retain(|_, deadline| *deadline > at.monotonic_ms);
        let mut due = Vec::new();
        while scheduled
            .first()
            .is_some_and(|delivery| delivery.at_ms <= at.monotonic_ms)
        {
            due.push(scheduled.remove(0));
        }
        for delivery in due {
            let call_id = delivery.completion.call_id.clone();
            deadlines.remove(&call_id);
            let _ = host
                .record_completion(&AuthContext::Administrator, delivery.completion, at.clone())
                .map_err(|error| CliFailure::command(error.code()))?;
        }
    }
    let _ = host.stop_run(&AuthContext::Administrator, run_id, StopReason::NoProgress);
    Err(CliFailure::command("NO_PROGRESS"))
}

fn actual_case(
    host: &realworld::MockExecutionHost,
    snapshot: &RunSnapshot,
) -> Result<ActualCase, CliFailure> {
    let mut job_outcomes = BTreeMap::new();
    for job in &snapshot.jobs {
        job_outcomes.insert(
            job.job_id.clone(),
            job.outcome.clone().unwrap_or_else(|| job.state.clone()),
        );
    }
    Ok(ActualCase {
        terminal_run_state: run_state_string(snapshot.state).into(),
        accepted_event_count: host
            .runtime()
            .events()
            .map_err(|error| CliFailure::command(error.code()))?
            .len() as u64,
        receipt_count: host
            .runtime()
            .receipt_count()
            .map_err(|error| CliFailure::command(error.code()))?,
        outbox_count: host
            .runtime()
            .outbox_count()
            .map_err(|error| CliFailure::command(error.code()))?,
        narration_count: host
            .runtime()
            .narration_count()
            .map_err(|error| CliFailure::command(error.code()))?,
        job_outcomes,
        stop_reason_or_none: snapshot.stop_reason.map(stop_reason_string),
        issued_calls: snapshot.issued_calls,
        reserved_tokens: snapshot.reserved_tokens,
        in_flight: snapshot.in_flight,
        unknown_call_ids: snapshot.unknown_call_ids.clone(),
        ledger_digest: snapshot.ledger_digest.clone(),
        projection_digest: snapshot.projection_digest.clone(),
        replay_digest: snapshot.replay_digest.clone(),
    })
}

fn compare_expected(actual: &ActualCase, expected: &ExpectedCaseOutput) -> Vec<String> {
    let mut mismatches = Vec::new();
    if actual.terminal_run_state != expected.terminal_run_state {
        mismatches.push("terminal_run_state".into());
    }
    if actual.accepted_event_count != expected.accepted_event_count {
        mismatches.push("accepted_event_count".into());
    }
    if actual.receipt_count != expected.receipt_count {
        mismatches.push("receipt_count".into());
    }
    if actual.outbox_count != expected.outbox_count {
        mismatches.push("outbox_count".into());
    }
    if actual.narration_count != expected.narration_count {
        mismatches.push("narration_count".into());
    }
    if actual.stop_reason_or_none != expected.stop_reason_or_none {
        mismatches.push("stop_reason_or_none".into());
    }
    if actual.job_outcomes != expected.job_outcomes {
        mismatches.push("job_outcomes".into());
    }
    mismatches
}

fn validate_case(case: &MockCaseV1) -> Result<(), CliFailure> {
    if case.protocol_version != EXPERIMENT_PROTOCOL_VERSION
        || case.case_id.is_empty()
        || case.run_id.is_empty()
        || case.branch_id.is_empty()
        || case.jobs.is_empty()
    {
        return Err(CliFailure::schema("INVALID_SCHEMA"));
    }
    case.pack
        .verify()
        .map_err(|error| CliFailure::schema(error.code()))?;
    case.policy
        .validate()
        .map_err(|error| CliFailure::schema(error.code()))?;
    case.script
        .validate()
        .map_err(|error| CliFailure::schema(error.code()))?;
    let mut ids = BTreeSet::new();
    for job in &case.jobs {
        if job.job_id_expected.is_empty()
            || !ids.insert(job.job_id_expected.clone())
            || job.original_text.is_empty()
            || job.context_read_keys.is_empty()
        {
            return Err(CliFailure::schema("INVALID_SCHEMA"));
        }
        match job.role {
            OpenRole::ActorIntent if job.actor_id == "player" => {}
            OpenRole::NpcSpeech if !job.actor_id.is_empty() && job.actor_id != "player" => {}
            _ => return Err(CliFailure::schema("INVALID_SCHEMA")),
        }
    }
    if case
        .expected
        .job_outcomes
        .keys()
        .any(|id| !ids.contains(id))
        || case.expected.job_outcomes.len() != ids.len()
    {
        return Err(CliFailure::schema("INVALID_SCHEMA"));
    }
    Ok(())
}

fn reject_forbidden_fixture_fields(value: &Value) -> Result<(), CliFailure> {
    const FORBIDDEN: [&str; 8] = [
        "provider_url",
        "api_key",
        "api_key_env",
        "endpoint",
        "network",
        "shell",
        "env_var",
        "secret_key",
    ];
    fn visit(value: &Value, forbidden: &[&str]) -> bool {
        match value {
            Value::Object(object) => object
                .iter()
                .any(|(key, child)| forbidden.contains(&key.as_str()) || visit(child, forbidden)),
            Value::Array(items) => items.iter().any(|item| visit(item, forbidden)),
            _ => false,
        }
    }
    if visit(value, &FORBIDDEN) {
        return Err(CliFailure::command("LIVE_PROVIDER_UNAVAILABLE"));
    }
    Ok(())
}

fn read_json<T>(path: &Path) -> Result<(T, Value), CliFailure>
where
    T: for<'de> Deserialize<'de>,
{
    let bytes = fs::read(path).map_err(|_| CliFailure::command("NOT_FOUND"))?;
    let value = parse_json_strict(&bytes).map_err(|error| CliFailure::schema(error.code()))?;
    let typed =
        serde_json::from_value(value.clone()).map_err(|_| CliFailure::schema("INVALID_SCHEMA"))?;
    Ok((typed, value))
}

fn prepare_empty_output(path: &Path) -> Result<PathBuf, CliFailure> {
    if path.exists() {
        if !path.is_dir() {
            return Err(CliFailure::command("OUTPUT_NOT_EMPTY"));
        }
        let mut entries = fs::read_dir(path).map_err(|_| CliFailure::command("STORAGE_ERROR"))?;
        if entries.next().is_some() {
            return Err(CliFailure::command("OUTPUT_NOT_EMPTY"));
        }
    } else {
        fs::create_dir_all(path).map_err(|_| CliFailure::command("STORAGE_ERROR"))?;
    }
    Ok(path.to_path_buf())
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CliFailure> {
    let value = serde_json::to_value(value).map_err(|_| CliFailure::command("SERIALIZE_ERROR"))?;
    let bytes = canonical_json(&value).map_err(|error| CliFailure::command(error.code()))?;
    fs::write(path, bytes).map_err(|_| CliFailure::command("STORAGE_ERROR"))
}

fn digest_value(value: &Value) -> Result<String, CliFailure> {
    let bytes = canonical_json(value).map_err(|error| CliFailure::command(error.code()))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

const IMPLEMENTATION_INPUTS: &[&[u8]] = &[
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/open/mod.rs")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/research/mod.rs")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/study/mod.rs")),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/bin/mock_experiment_cli.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/research/domain.rs"
    )),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/research/host.rs")),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/research/store.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/research/context.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/research/scheduler.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/open/storage/execution.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/open/runtime/execution.rs"
    )),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/model/http.rs")),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/study/runner/mod.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/study/runner/plan.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/study/analysis.rs"
    )),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/study/materials.rs"
    )),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/study/gate.rs")),
    include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/bin/research_experiment_cli.rs"
    )),
];

fn implementation_fingerprint() -> String {
    let mut digest = Sha256::new();
    digest.update(b"realworld-wp4ab-r3-implementation-fingerprint/1");
    for bytes in IMPLEMENTATION_INPUTS {
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    format!("sha256:{:x}", base16ct::HexDisplay(&digest.finalize()))
}

fn file_digest(path: &Path) -> Result<String, CliFailure> {
    let bytes = fs::read(path).map_err(|_| CliFailure::command("NOT_FOUND"))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn run_state_string(state: RunState) -> &'static str {
    match state {
        RunState::Bound => "bound",
        RunState::Running => "running",
        RunState::Completed => "completed",
        RunState::Stopped => "stopped",
        RunState::PausedRecovery => "paused_recovery",
    }
}

fn stop_reason_string(reason: StopReason) -> String {
    match reason {
        StopReason::ManualStop => "manual_stop",
        StopReason::LimitReached => "limit_reached",
        StopReason::RunDeadline => "run_deadline",
        StopReason::ClockRegression => "clock_regression",
        StopReason::TransportExhausted => "transport_exhausted",
        StopReason::InvalidBinding => "invalid_binding",
        StopReason::UnauthorizedSource => "unauthorized_source",
        StopReason::GlobalUnknown => "global_unknown",
        StopReason::SemanticRejudgeRequiresNewContext => "semantic_rejudge_requires_new_context",
        StopReason::UsageReservationExceeded => "usage_reservation_exceeded",
        StopReason::StorageIntegrity => "storage_integrity",
        StopReason::Recovery => "recovery",
        StopReason::NoProgress => "no_progress",
        StopReason::ScriptMissing => "script_missing",
    }
    .into()
}
