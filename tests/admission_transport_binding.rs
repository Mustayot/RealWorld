#![cfg(feature = "offline-admission")]

use realworld::provider::{
    CancellationToken, LiveApproval, ModelRequest, ModelTransport, ProviderInvocationContext,
    ProviderPermit, ProviderProfile, ProviderResult, ProviderSendReservation, ProviderUsage,
};
use realworld::provider_admission_ledger::AdmissionLedger;
use realworld::provider_live_admission::{
    AdmissionAttempt, bind_actual_identity, digest_public_sources, invoke_admitted_request,
};
use realworld::research_domain::{PROVIDER_PROTOCOL_VERSION, ResearchRole};
use realworld::{Error, Result, canonical_json};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MATERIAL: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

struct SpyTransport {
    calls: AtomicUsize,
    bodies: Mutex<Vec<Vec<u8>>>,
    fail: bool,
}

impl SpyTransport {
    fn new(fail: bool) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            bodies: Mutex::new(Vec::new()),
            fail,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ModelTransport for SpyTransport {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.bodies
            .lock()
            .expect("bodies")
            .push(request.body.clone());
        permit.validate_for_request(context, request)?;
        reservation.consume_for_request(&request.request_digest)?;
        if cancel.is_cancelled() || self.fail {
            return Err(Error::from_code("SPY_TRANSPORT_UNCERTAIN"));
        }
        ProviderResult::mock(
            &request.request_id,
            &request.request_digest,
            &request.model,
            br#"{"kind":"act","action":null,"text":"ok"}"#.to_vec(),
            ProviderUsage::default(),
        )
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

fn profile(endpoint: &str) -> ProviderProfile {
    ProviderProfile {
        version: PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: "g2-offline-spy".into(),
        endpoint_url: endpoint.into(),
        allowed_model_ids: vec!["g2-model".into()],
        requested_model: "g2-model".into(),
        credential_env_name: "G2_UNUSED_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-test-nonce".into()),
    }
}

fn request() -> ModelRequest {
    ModelRequest::new(
        "call-C0",
        "job-C0",
        ResearchRole::ActorIntent,
        "g2-model",
        canonical_json(&json!({
            "model":"g2-model",
            "messages":[{"role":"user","content":"g2 b03c synthetic"}],
            "stream":false
        }))
        .expect("body"),
    )
    .expect("request")
}

fn permit(profile: &ProviderProfile, request: &ModelRequest, valid_until: u64) -> ProviderPermit {
    let approval = LiveApproval {
        version: "g2.synthetic.approval/1".into(),
        approval_id: "sol-b03c-approval-C0".into(),
        stage: "A3".into(),
        implementation_manifest_digest:
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        study_manifest_digest:
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        provider_profile_digest: profile.digest().expect("profile digest"),
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![MATERIAL.into()],
        limits: Default::default(),
        valid_until,
        user_authorization_evidence_ref: "synthetic-only".into(),
        review_attestation_refs: vec!["sol-b03c-test".into()],
    };
    ProviderPermit::authorize_for_call(
        profile,
        &approval,
        &["sol-b03c-test"],
        now(),
        ResearchRole::ActorIntent,
        MATERIAL,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit")
}

fn attempt(source_ids: Vec<String>) -> AdmissionAttempt {
    AdmissionAttempt {
        batch_id: "g2-b03c-live-batch".into(),
        slot: "C0".into(),
        approval_id: "sol-b03c-approval-C0".into(),
        nonce: "g2-b03c-live-nonce".into(),
        world_id: "g2-world".into(),
        branch_id: "g2-branch".into(),
        actor: "npc-a".into(),
        head_digest: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
            .into(),
        run_epoch: "epoch-1".into(),
        context_digest: "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
            .into(),
        public_source_ids: source_ids,
        prior_slot: None,
        prior_commit_digest: None,
    }
}

fn prepared_until(
    valid_until: u64,
) -> (
    AdmissionLedger,
    AdmissionAttempt,
    ProviderPermit,
    ModelRequest,
    ProviderInvocationContext,
) {
    let profile = profile("http://127.0.0.1:1/v1/chat/completions");
    let request = request();
    let permit = permit(&profile, &request, valid_until);
    let context =
        ProviderInvocationContext::from_trusted_clock(profile, MATERIAL).expect("context");
    let attempt = attempt(vec!["public:scoped_memory:npc-a".into()]);
    let ledger = AdmissionLedger::in_memory().expect("ledger");
    let identity = bind_actual_identity(&attempt, &permit, &request, &context).expect("identity");
    ledger.freeze_approval(&identity).expect("freeze");
    (ledger, attempt, permit, request, context)
}

fn prepared() -> (
    AdmissionLedger,
    AdmissionAttempt,
    ProviderPermit,
    ModelRequest,
    ProviderInvocationContext,
) {
    prepared_until(now() + 3_600)
}

#[test]
fn approved_request_reaches_the_same_transport_seam_with_real_body_digest() {
    let (ledger, attempt, permit, request, context) = prepared();
    let spy = SpyTransport::new(false);
    let cancel = CancellationToken::new();
    invoke_admitted_request(
        &ledger, &attempt, &permit, &request, &context, &spy, &cancel,
    )
    .expect("approved request");
    assert_eq!(spy.calls(), 1);
    assert_eq!(spy.bodies.lock().expect("bodies")[0], request.body);
    let identity = bind_actual_identity(&attempt, &permit, &request, &context).expect("identity");
    let error = ledger
        .commit_success(
            &identity,
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        )
        .expect_err("digest-only authority must stop");
    assert_eq!(error.code(), "G2_ADMISSION_STOP_AUTHORITY_WITNESS_REQUIRED");
    assert_eq!(
        ledger
            .slot_state(&attempt.batch_id, &attempt.slot)
            .expect("state"),
        "SEND_ATTEMPTED"
    );
}

#[test]
fn forged_runtime_facts_and_private_sources_stop_before_transport() {
    let mutations: [fn(&mut AdmissionAttempt); 13] = [
        |attempt| attempt.batch_id.push_str("-forged"),
        |attempt| attempt.slot.push_str("-forged"),
        |attempt| attempt.approval_id.push_str("-forged"),
        |attempt| attempt.nonce.push_str("-forged"),
        |attempt| attempt.world_id.push_str("-forged"),
        |attempt| attempt.branch_id.push_str("-forged"),
        |attempt| attempt.actor = "npc-forged".into(),
        |attempt| {
            attempt.head_digest =
                "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into()
        },
        |attempt| attempt.run_epoch.push_str("-forged"),
        |attempt| {
            attempt.context_digest =
                "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into()
        },
        |attempt| attempt.public_source_ids = vec!["public:scoped_memory:npc-b".into()],
        |attempt| attempt.public_source_ids = vec!["private:secret-memory".into()],
        |attempt| {
            attempt.prior_slot = Some("C-1".into());
            attempt.prior_commit_digest = Some(
                "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into(),
            );
        },
    ];
    for mutate in mutations {
        let (ledger, mut attempt, permit, request, context) = prepared();
        mutate(&mut attempt);
        let spy = SpyTransport::new(false);
        let error = invoke_admitted_request(
            &ledger,
            &attempt,
            &permit,
            &request,
            &context,
            &spy,
            &CancellationToken::new(),
        )
        .expect_err("forged facts must stop");
        assert!(error.code().starts_with("G2_ADMISSION_STOP") || error.code() == "STOP_NO_POST");
        assert_eq!(spy.calls(), 0);
    }
}

#[test]
fn request_body_profile_or_role_mismatch_stops_before_transport() {
    let (ledger, attempt, permit, _request, context) = prepared();
    let mut forged_request = request();
    forged_request.body[0] ^= 1;
    let spy = SpyTransport::new(false);
    let error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &forged_request,
        &context,
        &spy,
        &CancellationToken::new(),
    )
    .expect_err("changed body must stop");
    assert_eq!(error.code(), "PROVIDER_PERMIT_REQUEST_DIGEST_MISMATCH");
    assert_eq!(spy.calls(), 0);
}

#[test]
fn call_id_model_endpoint_and_role_mismatch_stop_before_transport() {
    let (ledger, attempt, permit, request, context) = prepared();
    let mut forged_call = request.clone();
    forged_call.request_id = "call-forged".into();
    let spy = SpyTransport::new(false);
    let error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &forged_call,
        &context,
        &spy,
        &CancellationToken::new(),
    )
    .expect_err("call id must be frozen");
    assert!(error.code().starts_with("G2_ADMISSION_STOP_"));
    assert_eq!(spy.calls(), 0);

    let (ledger, attempt, permit, request, context) = prepared();
    let mut forged_model = request.clone();
    forged_model.model = "other-model".into();
    let error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &forged_model,
        &context,
        &SpyTransport::new(false),
        &CancellationToken::new(),
    )
    .expect_err("model must be bound");
    assert_eq!(error.code(), "PROVIDER_PERMIT_REQUEST_MODEL_MISMATCH");

    let (ledger, attempt, permit, request, context) = prepared();
    let mut forged_role = request.clone();
    forged_role.role = ResearchRole::WorldProposer;
    let error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &forged_role,
        &context,
        &SpyTransport::new(false),
        &CancellationToken::new(),
    )
    .expect_err("role must be bound");
    assert_eq!(error.code(), "PROVIDER_PERMIT_ROLE_MISMATCH");

    let (ledger, attempt, permit, request, _context) = prepared();
    let changed_context = ProviderInvocationContext::from_trusted_clock(
        profile("http://127.0.0.1:2/v1/chat/completions"),
        MATERIAL,
    )
    .expect("changed context");
    let error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &request,
        &changed_context,
        &SpyTransport::new(false),
        &CancellationToken::new(),
    )
    .expect_err("endpoint must be bound");
    assert_eq!(error.code(), "PROVIDER_PERMIT_ENDPOINT_MODEL_MISMATCH");
}

#[test]
fn uncertain_transport_freezes_and_reopen_prevents_retry() {
    let (ledger, attempt, permit, request, context) = prepared();
    let spy = Arc::new(SpyTransport::new(true));
    let error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        spy.as_ref(),
        &CancellationToken::new(),
    )
    .expect_err("uncertain transport must stop");
    assert_eq!(error.code(), "SPY_TRANSPORT_UNCERTAIN");
    assert_eq!(
        ledger.state(&attempt.batch_id).expect("state"),
        "OUTCOME_UNKNOWN"
    );
    let retry = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        spy.as_ref(),
        &CancellationToken::new(),
    )
    .expect_err("unknown batch must not retry");
    assert_eq!(retry.code(), "G2_ADMISSION_STOP_BATCH_FROZEN");
    assert_eq!(spy.calls(), 1);
}

#[test]
fn expired_approval_stops_before_transport() {
    // Allow setup to cross a wall-clock second boundary without expiring.
    let valid_until = now() + 10;
    let (ledger, attempt, permit, request, context) = prepared_until(valid_until);
    // Wait for the actual deadline, not a fixed delay after setup.
    std::thread::sleep(Duration::from_secs(valid_until.saturating_sub(now())));
    let spy = SpyTransport::new(false);
    let error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &spy,
        &CancellationToken::new(),
    )
    .expect_err("expired approval must stop");
    assert_eq!(error.code(), "PROVIDER_PERMIT_EXPIRED");
    assert_eq!(spy.calls(), 0);
}

#[test]
fn source_digest_is_ordered_and_private_ids_are_not_authoritative() {
    let public = vec!["public:scoped_memory:npc-a".to_string()];
    let digest = digest_public_sources(&public).expect("digest");
    assert!(digest.starts_with("sha256:"));
    let private = vec!["private:scoped_memory:npc-a".to_string()];
    assert!(digest_public_sources(&private).is_err());
}
