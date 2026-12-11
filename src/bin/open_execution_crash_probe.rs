use realworld::{
    AuthContext, EXPERIMENT_PROTOCOL_VERSION, ExecutionClockSample, ExecutionFaultPoint,
    ExternalBranchRegistry, HostContextPlan, JobCommand, MockCompletion, MockCompletionOutcome,
    MockExecutionPolicy, MockRunSpec, OpenChange, OpenFaultPoint, OpenObject, OpenObjectKind,
    OpenProposal, OpenRuntime, StopReason, WorldPackSnapshot, WorldRule,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const CRASH_EXIT: i32 = 97;

fn main() {
    let result = match env::args().nth(1).as_deref() {
        Some("crash") => crash_command(),
        Some("inspect") => inspect_command(),
        _ => Err("INVALID_SCHEMA"),
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(code) => {
            eprintln!("{code}");
            std::process::exit(1);
        }
    }
}

fn crash_command() -> Result<i32, &'static str> {
    let flags = flags()?;
    let fault = flags.get("--fault").ok_or("INVALID_SCHEMA")?.as_str();
    let output = PathBuf::from(flags.get("--output").ok_or("INVALID_SCHEMA")?);
    if output.exists() {
        if !output.is_dir()
            || fs::read_dir(&output)
                .map_err(|_| "STORAGE_ERROR")?
                .next()
                .is_some()
        {
            return Err("OUTPUT_NOT_EMPTY");
        }
    } else {
        fs::create_dir_all(&output).map_err(|_| "STORAGE_ERROR")?;
    }
    let (mut host, run_id, session_id) = prepare(&output, MockExecutionPolicy::default())?;
    match fault {
        "after-call" => {
            host.set_execution_fault(Some(ExecutionFaultPoint::AfterCallIssueCommit));
            let result = host.next_calls(
                &AuthContext::Administrator,
                &run_id,
                ExecutionClockSample {
                    session_id,
                    monotonic_ms: 1,
                },
            );
            if result.is_err() {
                println!("fault=after-call exit={CRASH_EXIT}");
                std::process::exit(CRASH_EXIT);
            }
        }
        "after-response" | "after-admission" => {
            let calls = host
                .next_calls(
                    &AuthContext::Administrator,
                    &run_id,
                    ExecutionClockSample {
                        session_id: session_id.clone(),
                        monotonic_ms: 1,
                    },
                )
                .map_err(|_| "EXECUTION_FAILED")?;
            let call = calls.into_iter().next().ok_or("EXECUTION_FAILED")?;
            if fault == "after-response" {
                host.set_execution_fault(Some(ExecutionFaultPoint::AfterResponseCommit));
            } else {
                host.set_admission_fault(Some(OpenFaultPoint::AfterTrustedCommitBeforeFinalize));
            }
            let result = host.record_completion(
                &AuthContext::Administrator,
                completion(&call),
                ExecutionClockSample {
                    session_id,
                    monotonic_ms: 2,
                },
            );
            if result.is_err() {
                println!("fault={fault} exit={CRASH_EXIT}");
                std::process::exit(CRASH_EXIT);
            }
        }
        "after-stop" => {
            host.set_execution_fault(Some(
                ExecutionFaultPoint::AfterStopFenceBeforeDispatchCleanup,
            ));
            let result =
                host.stop_run(&AuthContext::Administrator, &run_id, StopReason::ManualStop);
            if result.is_err() {
                println!("fault=after-stop exit={CRASH_EXIT}");
                std::process::exit(CRASH_EXIT);
            }
        }
        _ => return Err("INVALID_SCHEMA"),
    }
    Err("FAULT_NOT_REACHED")
}

fn inspect_command() -> Result<i32, &'static str> {
    let flags = flags()?;
    let output = PathBuf::from(flags.get("--output").ok_or("INVALID_SCHEMA")?);
    let pack = pack();
    let registry_path = output.join("registry.db");
    let target = output.join("target.db");
    let runtime = OpenRuntime::open_with_registry(
        &target,
        pack,
        "branch-probe",
        &registry_path,
        "probe-operation",
    )
    .map_err(|error| error.code())?;
    let host = runtime
        .attach_mock_execution(&AuthContext::Administrator, "probe-reopen")
        .map_err(|error| error.code())?;
    let snapshot = host
        .read_run(&AuthContext::ResearcherReadOnly, "probe-run")
        .map_err(|error| error.code())?;
    let evidence = host
        .evidence_snapshot(&AuthContext::ResearcherReadOnly, "probe-run")
        .map_err(|error| error.code())?;
    println!(
        "{}",
        serde_json::to_string(&json!({
            "run_id": snapshot.run_id,
            "state": run_state(snapshot.state),
            "stop_reason": snapshot.stop_reason.map(stop_reason),
            "issued_calls": snapshot.issued_calls,
            "reserved_tokens": snapshot.reserved_tokens,
            "in_flight": snapshot.in_flight,
            "unknown_call_ids": snapshot.unknown_call_ids.len(),
            "real_model_calls": 0,
            "billing": "mock_zero",
            "evidence": evidence
        }))
        .map_err(|_| "SERIALIZE_ERROR")?
    );
    Ok(0)
}

fn prepare(
    output: &Path,
    policy: MockExecutionPolicy,
) -> Result<(realworld::MockExecutionHost, String, String), &'static str> {
    let staged = output.join("staged.db");
    let target = output.join("target.db");
    let registry_path = output.join("registry.db");
    let pack = pack();
    {
        let runtime = OpenRuntime::create_with_branch(&staged, pack.clone(), "branch-probe")
            .map_err(|error| error.code())?;
        drop(runtime);
    }
    let staged_digest = file_digest(&staged)?;
    let mut registry =
        ExternalBranchRegistry::open(&registry_path).map_err(|error| error.code())?;
    registry
        .begin("probe-operation", &staged, &target, &staged_digest)
        .and_then(|_| registry.stage("probe-operation"))
        .and_then(|_| registry.verify("probe-operation"))
        .and_then(|_| registry.publish("probe-operation"))
        .and_then(|_| registry.grant_writer("probe-operation", &target, &pack.digest))
        .map_err(|error| error.code())?;
    let mut runtime = OpenRuntime::open_with_registry(
        &target,
        pack.clone(),
        "branch-probe",
        &registry_path,
        "probe-operation",
    )
    .map_err(|error| error.code())?;
    runtime
        .enable_trusted_batch(&AuthContext::Administrator)
        .map_err(|error| error.code())?;
    let draft = runtime
        .begin_dispatch_set(&AuthContext::Administrator, 0)
        .map_err(|error| error.code())?;
    let job = runtime
        .submit_text_with_host_context(
            AuthContext::Player,
            "probe",
            HostContextPlan::for_read_keys([
                format!("world-pack:{}", pack.digest),
                "source:world-rule:mirror".to_string(),
            ]),
        )
        .map_err(|error| error.code())?;
    runtime
        .register_dispatched_job(
            &AuthContext::Administrator,
            &draft.dispatch_set_id,
            &job.job_id,
        )
        .map_err(|error| error.code())?;
    runtime
        .seal_dispatch_set(&AuthContext::Administrator, &draft.dispatch_set_id)
        .map_err(|error| error.code())?;
    let mut host = runtime
        .attach_mock_execution(&AuthContext::Administrator, "probe-session")
        .map_err(|error| error.code())?;
    host.bind_run(
        &AuthContext::Administrator,
        MockRunSpec {
            protocol_version: EXPERIMENT_PROTOCOL_VERSION.into(),
            run_id: "probe-run".into(),
            dispatch_set_id: draft.dispatch_set_id,
            execution_mode: "mock".into(),
            commands: vec![JobCommand {
                job_id: job.job_id,
                original_text: "probe".into(),
            }],
            policy,
        },
        ExecutionClockSample {
            session_id: "probe-session".into(),
            monotonic_ms: 0,
        },
    )
    .map_err(|error| error.code())?;
    Ok((host, "probe-run".into(), "probe-session".into()))
}

fn completion(call: &realworld::MockCallRequest) -> MockCompletion {
    MockCompletion {
        call_id: call.call_id.clone(),
        request_digest: call.request_digest.clone(),
        outcome: MockCompletionOutcome::Response {
            raw_bytes: proposal(&call.job_id),
        },
        usage: realworld::MockUsage {
            input_tokens: None,
            output_tokens: None,
            reasoning_tokens: None,
        },
    }
}

fn proposal(job_id: &str) -> Vec<u8> {
    let proposal = OpenProposal {
        schema_version: "r1.open/1.0".into(),
        job_ref: job_id.into(),
        candidate_id: format!("candidate-{job_id}"),
        candidate_kind: realworld::OpenCandidateKind::SemanticOutcome,
        disposition: realworld::OpenDisposition::Propose,
        reasoning_summary: "mock crash probe".into(),
        evidence_refs: vec!["world-rule:mirror".into()],
        unknowns: Vec::new(),
        changes: vec![OpenChange::FactAssert {
            op_key: format!("fact-{job_id}"),
            source_refs: vec!["world-rule:mirror".into()],
            subject_ref: "player".into(),
            predicate: "holds".into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: "value".into(),
            },
            qualifiers: std::collections::BTreeMap::new(),
        }],
        safe_question: None,
        reason_code: None,
    };
    serde_json::to_vec(&proposal).expect("proposal")
}

fn pack() -> WorldPackSnapshot {
    WorldPackSnapshot::new(
        "world-probe",
        "1",
        vec![WorldRule::public("world-rule:mirror", "public")],
    )
    .expect("pack")
}

fn flags() -> Result<std::collections::BTreeMap<String, String>, &'static str> {
    let args: Vec<String> = env::args().skip(2).collect();
    if !args.len().is_multiple_of(2) {
        return Err("INVALID_SCHEMA");
    }
    let mut flags = std::collections::BTreeMap::new();
    for pair in args.chunks(2) {
        if !pair[0].starts_with("--") || flags.insert(pair[0].clone(), pair[1].clone()).is_some() {
            return Err("INVALID_SCHEMA");
        }
    }
    Ok(flags)
}

fn file_digest(path: &Path) -> Result<String, &'static str> {
    let bytes = fs::read(path).map_err(|_| "NOT_FOUND")?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn run_state(state: realworld::RunState) -> &'static str {
    match state {
        realworld::RunState::Bound => "bound",
        realworld::RunState::Running => "running",
        realworld::RunState::Completed => "completed",
        realworld::RunState::Stopped => "stopped",
        realworld::RunState::PausedRecovery => "paused_recovery",
    }
}

fn stop_reason(reason: realworld::StopReason) -> &'static str {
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
}

#[cfg(test)]
#[path = "open_execution_crash_probe/deadline_tests.rs"]
mod deadline_tests;
