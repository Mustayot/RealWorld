use realworld::provider_fake::{FakeHttpResponse, FakeHttpServer};
use realworld::provider_http::HttpModelTransport;
use realworld::{
    Action, ActionIntent, ActionStep, ApprovalLimits, CancellationToken, LiveApproval,
    ModelRequest, ModelTransport, OpenRuntime, OpenSubmissionStatus, ProviderCommitFault,
    ProviderInvocationContext, ProviderPermit, ProviderProfile, ResearchCommitRequest,
    ResearchHost, ResearchRole, RoleOutput, WorldPackSnapshot, WorldRule,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::ManagedChild;
use std::time::{SystemTime, UNIX_EPOCH};

const BRANCH_ID: &str = "cut5-cross-store-branch";
const MATERIAL_DIGEST: &str =
    "sha256:411f96e67f81e9b88812c4a32c8361947411d5e268044a582188dba76998f1cf";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CrashHandoff {
    pack: WorldPackSnapshot,
    ticket: realworld::ProviderCommitTicket,
    outcome: CrashOutcome,
    research: ResearchCommitRequest,
}

#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct CrashOutcome {
    call_id: String,
    job_id: String,
    principal: String,
    request_digest: String,
    context_digest: String,
    output: RoleOutput,
    response_digest: String,
    output_digest: String,
    run_epoch: String,
    writer_generation: String,
}

impl CrashOutcome {
    fn from_outcome(outcome: &realworld::RoleOutcome) -> Self {
        Self {
            call_id: outcome.call_id.clone(),
            job_id: outcome.job_id.clone(),
            principal: outcome.principal.clone(),
            request_digest: outcome.request_digest.clone(),
            context_digest: outcome.context_digest.clone(),
            output: outcome.output.clone(),
            response_digest: outcome.response_digest.clone(),
            output_digest: outcome.output_digest.clone(),
            run_epoch: outcome.run_epoch.clone(),
            writer_generation: outcome.writer_generation.clone(),
        }
    }

    fn into_outcome(self) -> realworld::RoleOutcome {
        realworld::RoleOutcome {
            call_id: self.call_id,
            job_id: self.job_id,
            role: ResearchRole::ActorIntent,
            principal: self.principal,
            request_digest: self.request_digest,
            context_digest: self.context_digest,
            output: self.output,
            response_digest: self.response_digest,
            output_digest: self.output_digest,
            run_epoch: self.run_epoch,
            writer_generation: self.writer_generation,
        }
    }
}

fn pack() -> WorldPackSnapshot {
    WorldPackSnapshot::new(
        "cut5-cross-store-world",
        "1",
        vec![WorldRule::public(
            "law:cross-store",
            "synthetic cross-store law",
        )],
    )
    .expect("pack")
}

fn child_run() {
    let research_path = PathBuf::from(std::env::var_os("RW_CUT5_RESEARCH_DB").unwrap());
    let open_path = PathBuf::from(std::env::var_os("RW_CUT5_OPEN_DB").unwrap());
    let handoff_path = PathBuf::from(std::env::var_os("RW_CUT5_HANDOFF").unwrap());
    let provider_ledger_path = PathBuf::from(std::env::var_os("RW_CUT5_PROVIDER_LEDGER").unwrap());
    let world_pack = pack();
    let research_pack = realworld::ResearchWorldPack::from_pack(
        world_pack.clone(),
        ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
        ["room-a", "room-b", "room-c"],
    );
    let intent = ActionIntent::with_id(
        "cross-store-provider-intent",
        vec![ActionStep {
            step_id: "cross-store-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1_000),
        }],
    )
    .expect("intent");
    let output = RoleOutput {
        version: "r1.research/2.0".into(),
        job_id: "cross-store-provider-job".into(),
        kind: "act".into(),
        text: serde_json::to_string(&intent).expect("serialize intent"),
        requested_listener_ids: Vec::new(),
    };
    let response_body = serde_json::to_vec(&json!({
        "id": "cross-store-provider-response",
        "model": "fake-model",
        "choices": [{
            "message": {"role": "assistant", "content": serde_json::to_string(&output).unwrap()},
            "finish_reason": "stop"
        }]
    }))
    .expect("serialize response");
    let server = FakeHttpServer::start_with_test_nonce(
        FakeHttpResponse {
            status: 200,
            content_type: "application/json".into(),
            body: response_body,
            delay_ms: 0,
        },
        "cut5-cross-store",
    );
    let profile = ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "cut5-cross-store-loopback".into(),
        endpoint_url: server.url(),
        allowed_model_ids: vec!["fake-model".into()],
        requested_model: "fake-model".into(),
        credential_env_name: "CUT5_UNUSED_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("cut5-cross-store".into()),
    };
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        BRANCH_ID,
        "cut5-cross-store-session-1",
    )
    .expect("research host");
    let pending = host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            "cross-store-provider-job",
            "npc-a",
            MATERIAL_DIGEST,
        )
        .expect("prepare call");
    let request = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        &profile.requested_model,
        &pending.request_bytes,
    )
    .expect("model request");
    let approval = LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: "cut5-cross-store-approval".into(),
        stage: "A3".into(),
        implementation_manifest_digest: "sha256:implementation".into(),
        study_manifest_digest: "sha256:study".into(),
        provider_profile_digest: profile.digest().expect("profile digest"),
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![MATERIAL_DIGEST.into()],
        limits: ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 128,
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "cut5-cross-store-user".into(),
        review_attestation_refs: vec!["cut5-cross-store-review".into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &["cut5-cross-store-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &pending.job_id,
        &request.request_digest,
    )
    .expect("provider permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("provider context");
    let reservation = host
        .reserve_provider_send(&pending.call_id, &request.request_digest)
        .expect("send reservation");
    let provider_result = HttpModelTransport::new(profile)
        .invoke(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
        )
        .expect("loopback provider result");
    fs::write(
        &provider_ledger_path,
        serde_json::to_vec_pretty(&json!({
            "transport": "loopback_fake_http",
            "request_count": server.request_count(),
            "request_digest": request.request_digest,
            "response_digest": provider_result.raw_body_digest,
        }))
        .expect("serialize provider ledger"),
    )
    .expect("write provider ledger");
    let outcome = host
        .accept_provider_result(&pending.call_id, &pending.request_digest, provider_result)
        .expect("accept provider result");
    let ticket = host
        .prepare_provider_commit(&outcome)
        .expect("provider commit ticket");
    let research = ResearchCommitRequest {
        record_id: "cross-store-research-record".into(),
        scheduler_key: "cross-store-research-scheduler".into(),
        actor_id: "npc-a".into(),
        mind_update: None,
    };
    fs::write(
        &handoff_path,
        serde_json::to_vec_pretty(&json!({
            "pack": world_pack,
            "ticket": ticket,
            "outcome": CrashOutcome::from_outcome(&outcome),
            "research": research,
        }))
        .expect("serialize handoff"),
    )
    .expect("write handoff");

    let mut runtime =
        OpenRuntime::create_with_branch(&open_path, world_pack, BRANCH_ID).expect("open runtime");
    runtime.set_provider_commit_fault(Some(
        ProviderCommitFault::AbortAfterOpenCommitBeforeResearchFinalize,
    ));
    runtime
        .commit_provider_role_outcome(
            &mut host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: "cross-store-research-record".into(),
                scheduler_key: "cross-store-research-scheduler".into(),
                actor_id: "npc-a".into(),
                mind_update: None,
            },
        )
        .expect("commit must hit the abort hook");
    panic!("CROSS_STORE_CRASH_HOOK_DID_NOT_ABORT");
}

fn write_evidence(name: &str, bytes: &[u8]) {
    let Ok(root) = std::env::var("G123_EVIDENCE_OUTPUT_ROOT") else {
        return;
    };
    fs::create_dir_all(&root).unwrap();
    fs::write(Path::new(&root).join(name), bytes).unwrap();
}

#[test]
fn cross_store_crash_recovery_reconciles_one_event_and_one_ticket() {
    if std::env::var_os("RW_CUT5_CHILD").is_some() {
        child_run();
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "realworld-g1-cross-store-recovery-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let research_path = root.join("research.sqlite");
    let open_path = root.join("open.sqlite");
    let handoff_path = root.join("handoff.json");
    let provider_ledger_path = root.join("provider-ledger.json");
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "cross_store_crash_recovery_reconciles_one_event_and_one_ticket",
            "--nocapture",
        ])
        .env("RW_CUT5_CHILD", "1")
        .env("RW_CUT5_RESEARCH_DB", &research_path)
        .env("RW_CUT5_OPEN_DB", &open_path)
        .env("RW_CUT5_HANDOFF", &handoff_path)
        .env("RW_CUT5_PROVIDER_LEDGER", &provider_ledger_path);
    let child = ManagedChild::spawn(&mut command)
        .expect("spawn crash child")
        .wait_with_output()
        .expect("wait for crash child");
    assert!(
        !child.status.success(),
        "the child must abort at the cut point"
    );
    assert!(
        String::from_utf8_lossy(&child.stdout).contains("running 1 test"),
        "the child test harness did not reach the selected test: {:?}",
        String::from_utf8_lossy(&child.stdout)
    );
    assert!(
        !String::from_utf8_lossy(&child.stderr).contains("panicked at"),
        "child failed before the deliberate crash hook: {:?}",
        String::from_utf8_lossy(&child.stderr)
    );

    let provider_ledger: Value =
        serde_json::from_slice(&fs::read(&provider_ledger_path).unwrap()).unwrap();
    assert_eq!(provider_ledger["transport"], "loopback_fake_http");
    assert_eq!(provider_ledger["request_count"], 1);
    let handoff: CrashHandoff = serde_json::from_slice(&fs::read(&handoff_path).unwrap()).unwrap();
    let outcome = handoff.outcome.into_outcome();

    let mut recovered_host =
        ResearchHost::open(&research_path, "cut5-cross-store-session-2").unwrap();
    assert!(recovered_host.is_paused());
    assert_eq!(
        recovered_host.pause_reason(),
        Some("RECONCILIATION_REQUIRED")
    );
    assert_eq!(
        recovered_host
            .call_state(&outcome.call_id)
            .unwrap()
            .as_deref(),
        Some("response_stored")
    );
    let second_send = recovered_host
        .reserve_provider_send(&outcome.call_id, &handoff.ticket.provider_request_digest)
        .unwrap_err();
    assert_eq!(second_send.code(), "PROVIDER_CALL_NOT_AVAILABLE");

    let mut recovered_runtime =
        OpenRuntime::open_with_branch(&open_path, handoff.pack.clone(), BRANCH_ID).unwrap();
    assert_eq!(recovered_runtime.events().unwrap().len(), 1);
    assert_eq!(recovered_runtime.research_record_count().unwrap(), 1);
    let replay = recovered_runtime
        .commit_provider_role_outcome(
            &mut recovered_host,
            &handoff.ticket,
            &outcome,
            handoff.research.clone(),
        )
        .unwrap();
    assert_eq!(replay.status, OpenSubmissionStatus::IdempotentReplay);
    assert_eq!(recovered_runtime.events().unwrap().len(), 1);
    assert_eq!(recovered_runtime.research_record_count().unwrap(), 1);
    assert!(!recovered_host.is_paused());
    assert_eq!(
        recovered_host
            .call_state(&outcome.call_id)
            .unwrap()
            .as_deref(),
        Some("consumed")
    );
    assert_eq!(recovered_host.records().unwrap().len(), 1);

    let second_replay = recovered_runtime
        .commit_provider_role_outcome(
            &mut recovered_host,
            &handoff.ticket,
            &outcome,
            handoff.research.clone(),
        )
        .unwrap();
    assert_eq!(second_replay.status, OpenSubmissionStatus::IdempotentReplay);
    assert_eq!(recovered_runtime.events().unwrap().len(), 1);
    assert_eq!(recovered_host.records().unwrap().len(), 1);

    let mut forged_ticket = handoff.ticket.clone();
    forged_ticket.material_digest = format!("sha256:{}", "a".repeat(64));
    let forged = recovered_runtime.commit_provider_role_outcome(
        &mut recovered_host,
        &forged_ticket,
        &outcome,
        handoff.research.clone(),
    );
    assert_eq!(forged.unwrap_err().code(), "PROVIDER_AUTHORITY_MISMATCH");
    assert_eq!(recovered_runtime.events().unwrap().len(), 1);
    assert_eq!(recovered_host.records().unwrap().len(), 1);

    let other_pack = WorldPackSnapshot::new(
        "cut5-cross-store-other-world",
        "1",
        vec![WorldRule::public("law:other", "other")],
    )
    .unwrap();
    let mut wrong_world = OpenRuntime::new_in_memory_with_branch(other_pack, BRANCH_ID).unwrap();
    let wrong_world_result = wrong_world.commit_provider_role_outcome(
        &mut recovered_host,
        &handoff.ticket,
        &outcome,
        handoff.research,
    );
    assert_eq!(
        wrong_world_result.unwrap_err().code(),
        "PROVIDER_AUTHORITY_MISMATCH"
    );
    assert!(wrong_world.events().unwrap().is_empty());
    assert_eq!(recovered_runtime.events().unwrap().len(), 1);
    assert_eq!(recovered_host.records().unwrap().len(), 1);

    write_evidence(
        "CROSS_STORE_CRASH_RECOVERY_ORACLE.json",
        &serde_json::to_vec_pretty(&json!({
            "child_exit_success": child.status.success(),
            "child_exit_code": child.status.code(),
            "provider_request_count": provider_ledger["request_count"],
            "post_crash_research_state": "response_stored",
            "post_reconcile_research_state": "consumed",
            "reconciliation_reason": "RECONCILIATION_REQUIRED",
            "open_event_count": recovered_runtime.events().unwrap().len(),
            "open_research_record_count": recovered_runtime.research_record_count().unwrap(),
            "research_record_count": recovered_host.records().unwrap().len(),
            "second_replay": "IDEMPOTENT_REPLAY",
            "forged_material": "PROVIDER_AUTHORITY_MISMATCH_ZERO_SIDE_EFFECT",
            "wrong_world": "PROVIDER_AUTHORITY_MISMATCH_ZERO_SIDE_EFFECT",
        }))
        .unwrap(),
    );
    let _ = fs::remove_dir_all(root);
}
