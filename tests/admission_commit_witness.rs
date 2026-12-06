#![cfg(feature = "offline-admission")]

use realworld::provider::{
    CancellationToken, LiveApproval, ModelRequest, ModelTransport, ProviderInvocationContext,
    ProviderPermit, ProviderProfile, ProviderResult, ProviderSendReservation, ProviderUsage,
};
use realworld::provider_admission_ledger::{
    AdmissionIdentity, AdmissionLedger, AuthorityCommitWitness,
};
use realworld::provider_live_admission::{
    AdmissionAttempt, bind_actual_identity, bind_runtime_attempt, invoke_admitted_request,
};
use realworld::research_context::{AuthoritativePublicSource, ResearchSource};
use realworld::research_domain::{
    PROVIDER_PROTOCOL_VERSION, ProviderCommitTicket, RESEARCH_PROTOCOL_VERSION, ResearchRole,
};
use realworld::research_host::ResearchHost;
use realworld::research_vertical_slice::actor_decision_request_with_contract;
use realworld::{
    Action, ActionIntent, ActionStep, AuthContext, Error, OpenRuntime, OpenSubmission,
    ResearchCommitRequest, ResearchWorldPack, Result, RoleOutput, WorldPackSnapshot, WorldRule,
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const WORLD_ID: &str = "g2-b03d-authority-world";
const PACK_REVISION: &str = "g2-b03d-authority-pack-1";
const BRANCH_ID: &str = "g2-b03d-authority-branch";
const MODEL_ID: &str = "g2-b03d-model";
const BATCH_ID: &str = "g2-b03d-authority-batch";
const APPROVAL_ID: &str = "sol-g2-b03d-synthetic-c0";
const NONCE: &str = "g2-b03d-synthetic-nonce-20261124";
const MATERIAL_DIGEST: &str =
    "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

struct WaitTransport {
    calls: AtomicUsize,
}

impl WaitTransport {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ModelTransport for WaitTransport {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        permit.validate_for_request(context, request)?;
        reservation.consume_for_request(&request.request_digest)?;
        if cancel.is_cancelled() {
            return Err(Error::from_code("G2_B03D_SPY_CANCELLED"));
        }
        let intent = ActionIntent::with_id(
            "g2-b03d-provider-wait",
            vec![ActionStep {
                step_id: "g2-b03d-provider-wait-step".into(),
                depends_on: Vec::new(),
                action: Action::wait(1),
            }],
        )
        .map_err(|_| Error::from_code("G2_B03D_FIXTURE_INVALID"))?;
        let output = RoleOutput {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            job_id: request.job_id.clone(),
            kind: "act".into(),
            text: serde_json::to_string(&intent)
                .map_err(|_| Error::from_code("G2_B03D_FIXTURE_INVALID"))?,
            requested_listener_ids: Vec::new(),
        };
        ProviderResult::mock(
            &request.request_id,
            &request.request_digest,
            &request.model,
            serde_json::to_vec(&output).map_err(|_| Error::from_code("G2_B03D_FIXTURE_INVALID"))?,
            ProviderUsage::default(),
        )
    }
}

struct CompletedFlow {
    runtime: OpenRuntime,
    ledger: AdmissionLedger,
    identity: AdmissionIdentity,
    ticket: ProviderCommitTicket,
    submission: OpenSubmission,
    witness: AuthorityCommitWitness,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

fn action_intent(id: &str, action: Action) -> ActionIntent {
    ActionIntent::with_id(
        id,
        vec![ActionStep {
            step_id: format!("{id}-step"),
            depends_on: Vec::new(),
            action,
        }],
    )
    .expect("action intent")
}

fn build_fixture() -> (ResearchWorldPack, WorldPackSnapshot) {
    let mut rules = vec![
        WorldRule::public("world:g2-b03d", "B03D synthetic public world material"),
        WorldRule::public("entity:location:loc-archive", "archive"),
        WorldRule::public("entity:location:loc-mirror", "mirror"),
        WorldRule::public("entity:location:loc-commons", "commons"),
    ];
    for actor in ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"] {
        rules.push(WorldRule::public(
            format!("entity:actor:{actor}"),
            format!("materialized actor {actor}"),
        ));
    }
    let pack = WorldPackSnapshot::new(WORLD_ID, PACK_REVISION, rules).expect("world pack");
    let research_pack = ResearchWorldPack::from_pack(
        pack.clone(),
        ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
        ["loc-archive", "loc-mirror", "loc-commons"],
    );
    research_pack.validate().expect("research pack");
    (research_pack, pack)
}

fn seed_runtime(runtime: &mut OpenRuntime) -> Result<()> {
    let queued = runtime.submit_text(AuthContext::Npc("npc-a".into()), "seed B03D")?;
    let proposal = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": "g2-b03d-seed",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "synthetic seed before B03D provider event",
        "evidence_refs": ["world:g2-b03d"],
        "unknowns": [],
        "changes": [
            {
                "op_key": "g2-b03d-seed-location",
                "op": "entity_create",
                "source_refs": ["world:g2-b03d"],
                "local_ref": "$loc_archive",
                "semantic_kind": "location",
                "label": "loc-archive",
                "profile_text": "archive"
            },
            {
                "op_key": "g2-b03d-seed-actor",
                "op": "entity_create",
                "source_refs": ["world:g2-b03d"],
                "local_ref": "$npc_a",
                "semantic_kind": "actor",
                "label": "npc-a",
                "profile_text": "npc-a"
            },
            {
                "op_key": "g2-b03d-seed-activate",
                "op": "actor_activate",
                "source_refs": ["world:g2-b03d"],
                "actor_ref": "$npc_a",
                "mind_seed_receipt_refs": [],
                "activation_reason": "B03D synthetic seed"
            }
        ]
    }))
    .map_err(|_| Error::from_code("G2_B03D_FIXTURE_INVALID"))?;
    runtime.mock_return_with_action_intent(
        &queued.job_id,
        &proposal,
        action_intent("g2-b03d-seed-wait", Action::wait(1)),
        ResearchCommitRequest {
            record_id: "g2-b03d-seed-record".into(),
            scheduler_key: "g2-b03d-seed-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    Ok(())
}

fn profile() -> ProviderProfile {
    ProviderProfile {
        version: PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: "g2-b03d-spy".into(),
        endpoint_url: "https://offline.invalid/v1/chat/completions".into(),
        allowed_model_ids: vec![MODEL_ID.into()],
        requested_model: MODEL_ID.into(),
        credential_env_name: "G2_B03D_UNUSED_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-b03d-permit".into()),
    }
}

fn prepare_approval(
    request: &ModelRequest,
    material_digest: &str,
) -> Result<(ProviderPermit, ProviderInvocationContext)> {
    let profile = profile();
    let approval = LiveApproval {
        version: "g2.b03d.synthetic.approval/1".into(),
        approval_id: APPROVAL_ID.into(),
        stage: "A3".into(),
        implementation_manifest_digest:
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        study_manifest_digest:
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![material_digest.into()],
        limits: Default::default(),
        valid_until: now() + 3_600,
        user_authorization_evidence_ref: "synthetic-file-only".into(),
        review_attestation_refs: vec!["sol-b03d-test".into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &["sol-b03d-test"],
        now(),
        ResearchRole::ActorIntent,
        material_digest,
        &request.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile, material_digest)?;
    Ok((permit, context))
}

fn authoritative_source(runtime: &OpenRuntime) -> Result<AuthoritativePublicSource> {
    let projection = runtime.projection()?;
    let projection_digest = projection.semantic_digest()?;
    let source = ResearchSource::new_public(
        WORLD_ID,
        BRANCH_ID,
        &format!("open-actor-view:npc-a:b03d:seq-{}", projection.seq),
        "persisted_open_projection",
        json!({
            "schema": "g1.open.actor-view/1",
            "tick": "b03d",
            "actor": "npc-a",
            "view_digest": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest
            },
            "world_facts": [],
            "route_sources": [],
            "prior_consequence_visible": false,
            "source_provenance": {
                "world_id": projection.world_id,
                "branch_id": projection.branch_id,
                "event_head_seq": projection.seq.to_string(),
                "event_head_digest": projection.head_digest,
                "projection_digest": projection_digest
            }
        }),
    )?;
    AuthoritativePublicSource::from_persisted_projection(
        source,
        WORLD_ID,
        BRANCH_ID,
        &projection.seq.to_string(),
        &projection.head_digest,
        &projection_digest,
    )
}

fn run_real_flow() -> Result<CompletedFlow> {
    let (research_pack, pack) = build_fixture();
    let mut runtime = OpenRuntime::new_in_memory_with_branch(pack, BRANCH_ID)?;
    seed_runtime(&mut runtime)?;
    let mut host = ResearchHost::new_mock(research_pack, BRANCH_ID, "g2-b03d-test-session")?;
    let source = authoritative_source(&runtime)?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
            &mut host,
            ResearchRole::ActorIntent,
            "g2-b03d-provider-job",
            "npc-a",
            MATERIAL_DIGEST,
            std::slice::from_ref(&source),
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )?;
    let attempt = bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &source,
        BATCH_ID,
        "C0",
        APPROVAL_ID,
        NONCE,
        None,
        None,
    )?;
    let (permit, context) = prepare_approval(&request, MATERIAL_DIGEST)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    let ledger = AdmissionLedger::in_memory()?;
    ledger.freeze_approval(&identity)?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let transport = WaitTransport::new();
    let result = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
    )?;
    assert_eq!(transport.calls(), 1);
    let outcome = host.accept_provider_result(&pending.call_id, &pending.request_digest, result)?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    let submission = runtime.commit_provider_role_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: "g2-b03d-provider-record".into(),
            scheduler_key: "g2-b03d-provider-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    let witness = runtime.authority_commit_witness(
        &submission,
        &ticket,
        &identity,
        &outcome.response_digest,
    )?;
    Ok(CompletedFlow {
        runtime,
        ledger,
        identity,
        ticket,
        submission,
        witness,
    })
}

#[test]
fn admission_commit_witness_exposes_runtime_binding_and_authority_witness_apis() {
    let _witness: Option<AuthorityCommitWitness> = None;
    let _attempt: Option<AdmissionAttempt> = None;
    let _commit: fn(
        &AdmissionLedger,
        &AdmissionIdentity,
        &str,
        &AuthorityCommitWitness,
    ) -> Result<()> = AdmissionLedger::commit_success_with_witness;
    let _witness_from_runtime: fn(
        &OpenRuntime,
        &OpenSubmission,
        &ProviderCommitTicket,
        &AdmissionIdentity,
        &str,
    ) -> Result<AuthorityCommitWitness> = OpenRuntime::authority_commit_witness;
    let _runtime_binding = bind_runtime_attempt;
    let _role = ResearchRole::ActorIntent;
    let _model_request: Option<ModelRequest> = None;
    let _host: Option<ResearchHost> = None;
    let _source: Option<AuthoritativePublicSource> = None;
}

#[test]
fn admission_commit_witness_real_open_event_witness_commits_and_unlocks_c1() {
    let flow = run_real_flow().expect("real offline flow");
    assert_eq!(
        flow.ledger.slot_state(BATCH_ID, "C0").expect("C0 state"),
        "SEND_ATTEMPTED"
    );
    flow.ledger
        .commit_success_with_witness(
            &flow.identity,
            flow.ticket.response_digest.as_str(),
            &flow.witness,
        )
        .expect("witness commits C0");
    assert_eq!(
        flow.ledger.slot_state(BATCH_ID, "C0").expect("C0 state"),
        "COMMITTED"
    );

    let mut c1 = flow.identity.clone();
    c1.slot = "C1".into();
    c1.call_id = "research-call-c1".into();
    c1.approval_id = "sol-g2-b03d-synthetic-c1".into();
    c1.prior_slot = Some("C0".into());
    c1.prior_commit_digest = Some(flow.witness.authority_digest().into());
    flow.ledger.freeze_approval(&c1).expect("freeze C1");
    flow.ledger
        .reserve_once(&c1, now())
        .expect("C1 reserve after C0");
}

#[test]
fn admission_commit_witness_digest_only_and_forged_or_drifted_witnesses_stop() {
    let flow = run_real_flow().expect("real offline flow");
    let old_error = flow
        .ledger
        .commit_success(
            &flow.identity,
            &flow.ticket.response_digest,
            "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        )
        .expect_err("digest-only path must stop");
    assert_eq!(
        old_error.code(),
        "G2_ADMISSION_STOP_AUTHORITY_WITNESS_REQUIRED"
    );

    let forged_response = "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
    let forged_error = flow
        .ledger
        .commit_success_with_witness(&flow.identity, forged_response, &flow.witness)
        .expect_err("forged response must not commit");
    assert_eq!(
        forged_error.code(),
        "G2_ADMISSION_STOP_AUTHORITY_WITNESS_MISMATCH"
    );

    let missing_event = OpenSubmission {
        job_id: flow.submission.job_id.clone(),
        status: flow.submission.status,
        event: None,
    };
    let missing_error = flow
        .runtime
        .g2_authority_commit_witness(
            &missing_event,
            &flow.ticket,
            &flow.identity,
            &flow.ticket.response_digest,
        )
        .expect_err("missing event must stop");
    assert_eq!(
        missing_error.code(),
        "G2_ADMISSION_STOP_AUTHORITY_EVENT_REQUIRED"
    );

    let mut drifted_identity = flow.identity.clone();
    drifted_identity.head_digest =
        "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into();
    let drift_error = flow
        .runtime
        .g2_authority_commit_witness(
            &flow.submission,
            &flow.ticket,
            &drifted_identity,
            &flow.ticket.response_digest,
        )
        .expect_err("head drift must stop");
    assert_eq!(
        drift_error.code(),
        "G2_ADMISSION_STOP_AUTHORITY_WITNESS_MISMATCH"
    );
}
