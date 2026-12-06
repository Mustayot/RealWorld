#![cfg(feature = "offline-admission")]

use realworld::Result;
use realworld::provider::{
    CancellationToken, LiveApproval, ModelRequest, ModelTransport, ProviderInvocationContext,
    ProviderPermit, ProviderProfile, ProviderResult, ProviderSendReservation,
};
use realworld::provider_admission_ledger::{AdmissionIdentity, AdmissionLedger};
use realworld::provider_live_admission::{AdmissionAttempt, invoke_admitted_request};
use realworld::research_domain::{PROVIDER_PROTOCOL_VERSION, ResearchRole};
use realworld::research_vertical_slice::{
    AdmissionApprovalFile, actor_decision_request_with_contract, execute_admission_offline,
    execute_admission_offline_with_fault, freeze_admission_offline, prepare_admission_offline,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

struct CountingSpy {
    calls: AtomicUsize,
}

impl CountingSpy {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

impl ModelTransport for CountingSpy {
    fn invoke(
        &self,
        _permit: &ProviderPermit,
        _request: &ModelRequest,
        _context: &ProviderInvocationContext,
        _reservation: &ProviderSendReservation,
        _cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("UNEXPECTED_SPY_CALL")
    }
}

fn test_root(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let parent = std::env::var_os("G2_B03G_EVIDENCE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    parent.join(format!("{label}-{}-{nonce}", std::process::id()))
}

fn digest(path: &Path) -> String {
    format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(fs::read(path).expect("bytes")))
    )
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("destination");
    for entry in fs::read_dir(source).expect("source") {
        let entry = entry.expect("entry");
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        if source_path.is_dir() {
            copy_tree(&source_path, &destination_path);
        } else {
            fs::copy(source_path, destination_path).expect("copy");
        }
    }
}

fn approval_template(path: &Path, slot: &str, prior_commit: Option<&str>) {
    let empty_identity = json!({
        "approval_id": "",
        "approval_digest": "",
        "approval_expires_at": 0,
        "batch_id": "",
        "slot": "",
        "call_id": "",
        "world_id": "",
        "branch_id": "",
        "actor": "",
        "role": "",
        "head_digest": "",
        "run_epoch": "",
        "context_digest": "",
        "material_digest": "",
        "source_digest": "",
        "request_digest": "",
        "provider_alias": "",
        "endpoint_url": "",
        "model_alias": "",
        "nonce": "",
        "prior_slot": if prior_commit.is_some() { Value::String("C0".into()) } else { Value::Null },
        "prior_commit_digest": prior_commit,
    });
    let value = json!({
        "schema_version": "g2.b03e.synthetic-approval/1",
        "status": "OFFLINE_SYNTHETIC_ONLY",
        "approval_id": format!("g2-b03g-approval-{slot}"),
        "batch_id": "G2-B03G-RECOVERY-CHAIN",
        "slot": slot,
        "nonce": "g2-b03g-recovery-nonce",
        "world_id": "independent-g1-multinpc-world-20261122",
        "branch_id": "g1-multinpc-vertical-slice",
        "actor": "npc-a",
        "role": "ActorIntent",
        "material_digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "provider_alias": "g2-b03g-spy",
        "endpoint_url": "offline://g2-b03e-spy",
        "model_alias": "cn:deepseek-v4.1-flash",
        "valid_until": 4102444800u64,
        "implementation_manifest_digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "study_manifest_digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        "user_authorization_evidence_ref": "offline-b03g-recovery-only",
        "review_attestation_refs": ["SOL_B03G_OFFLINE_PENDING"],
        "prior_slot": if prior_commit.is_some() { Value::String("C0".into()) } else { Value::Null },
        "prior_commit_digest": prior_commit,
        "identity": empty_identity,
    });
    fs::write(path, serde_json::to_vec_pretty(&value).expect("approval")).expect("write approval");
}

fn materialize_identity(template: &Path, candidate: &Path, output: &Path) {
    let mut approval: Value =
        serde_json::from_slice(&fs::read(template).expect("template")).expect("template JSON");
    approval["identity"] =
        serde_json::from_slice(&fs::read(candidate).expect("candidate")).expect("candidate JSON");
    fs::write(
        output,
        serde_json::to_vec_pretty(&approval).expect("approval JSON"),
    )
    .expect("write full approval");
}

fn add_preapproved_next_slot(frozen: &Path) -> AdmissionIdentity {
    let c0: AdmissionIdentity = serde_json::from_slice(
        &fs::read(frozen.join("frozen_identity.json")).expect("C0 identity"),
    )
    .expect("C0 identity JSON");
    let mut c1 = c0.clone();
    c1.approval_id = "g2-b03g-preapproved-next-c1".into();
    c1.slot = "C1".into();
    c1.call_id = "research-call-preapproved-c1".into();
    c1.prior_slot = Some("C0".into());
    c1.prior_commit_digest =
        Some("sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".into());
    let ledger = AdmissionLedger::open(&frozen.join("ledger.sqlite")).expect("ledger");
    ledger.freeze_approval(&c1).expect("freeze next slot");
    c1
}

fn build_fault_frozen(root: &Path) -> (PathBuf, AdmissionIdentity) {
    let template = root.join("approval-template.json");
    let prepared = root.join("prepare");
    let frozen = root.join("frozen");
    let full = root.join("approval-full.json");
    approval_template(&template, "C0", None);
    prepare_admission_offline(&prepared, &template, None).expect("prepare C0");
    materialize_identity(&template, &prepared.join("candidate_identity.json"), &full);
    freeze_admission_offline(&frozen, &prepared, &full, None).expect("freeze C0");
    let c1 = add_preapproved_next_slot(&frozen);
    (frozen, c1)
}

fn admission_attempt_from_identity(
    identity: &AdmissionIdentity,
    _request: &ModelRequest,
    public_source_ids: Vec<String>,
) -> AdmissionAttempt {
    AdmissionAttempt {
        batch_id: identity.batch_id.clone(),
        slot: identity.slot.clone(),
        approval_id: identity.approval_id.clone(),
        nonce: identity.nonce.clone(),
        world_id: identity.world_id.clone(),
        branch_id: identity.branch_id.clone(),
        actor: identity.actor.clone(),
        head_digest: identity.head_digest.clone(),
        run_epoch: identity.run_epoch.clone(),
        context_digest: identity.context_digest.clone(),
        public_source_ids,
        prior_slot: identity.prior_slot.clone(),
        prior_commit_digest: identity.prior_commit_digest.clone(),
    }
}

fn retry_same_c0(probe: &Path, frozen: &Path, c1: &AdmissionIdentity) -> Value {
    let identity: AdmissionIdentity = serde_json::from_slice(
        &fs::read(frozen.join("frozen_identity.json")).expect("C0 identity"),
    )
    .expect("C0 identity JSON");
    let approval: AdmissionApprovalFile =
        serde_json::from_slice(&fs::read(frozen.join("approval_input.json")).expect("approval"))
            .expect("approval JSON");
    let pending_bytes = fs::read(frozen.join("pending_request.json")).expect("pending bytes");
    let provider_bytes = fs::read(frozen.join("provider_request.json")).expect("provider bytes");
    let connection = Connection::open(probe.join("research.sqlite")).expect("research DB");
    let (job_id, request_digest, material_digest, stored_state, stored_request): (
        String,
        String,
        String,
        String,
        Vec<u8>,
    ) = connection
        .query_row(
            "SELECT job_id,request_digest,material_digest,state,request_bytes
             FROM open_research_v2_calls WHERE call_id=?1",
            [&identity.call_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .expect("C0 ResearchStore row");
    assert_eq!(digest_bytes(&pending_bytes), request_digest);
    let request = actor_decision_request_with_contract(
        &identity.call_id,
        &job_id,
        ResearchRole::ActorIntent,
        &approval.model_alias,
        &pending_bytes,
    )
    .expect("rebuild exact provider request");
    assert_eq!(request.body, provider_bytes);
    assert_eq!(stored_request, pending_bytes);
    assert_eq!(request.request_digest, identity.request_digest);
    assert_eq!(
        request.request_digest,
        request_digest_from_provider(&provider_bytes)
    );
    assert_eq!(material_digest, identity.material_digest);

    let profile = ProviderProfile {
        version: PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: approval.provider_alias.clone(),
        endpoint_url: approval.endpoint_url.clone(),
        allowed_model_ids: vec![approval.model_alias.clone()],
        requested_model: approval.model_alias.clone(),
        credential_env_name: "G2_B03G_RECOVERY_UNUSED_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-b03g-recovery-only".into()),
    };
    let live_approval = LiveApproval {
        version: "g2.b03g.recovery/1".into(),
        approval_id: approval.approval_id.clone(),
        stage: "A3".into(),
        implementation_manifest_digest: approval.implementation_manifest_digest.clone(),
        study_manifest_digest: approval.study_manifest_digest.clone(),
        provider_profile_digest: profile.digest().expect("profile digest"),
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![material_digest.clone()],
        limits: Default::default(),
        valid_until: approval.valid_until,
        user_authorization_evidence_ref: approval.user_authorization_evidence_ref.clone(),
        review_attestation_refs: approval.review_attestation_refs.clone(),
    };
    let review_catalog = live_approval
        .review_attestation_refs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let now = 1_700_000_000_u64;
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &live_approval,
        &review_catalog,
        now,
        ResearchRole::ActorIntent,
        &material_digest,
        &job_id,
        &request.request_digest,
    )
    .expect("rebuild bound permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile, &material_digest)
        .expect("rebuild context");
    // Authorized public-source scope is a property of the host research
    // envelope.  The provider wire is the ordered `model-context/2` layout and
    // never carries the envelope, so read the envelope, not the wire.
    let public_source_ids = envelope_public_source_ids(&pending_bytes);
    let attempt = admission_attempt_from_identity(&identity, &request, public_source_ids);
    let ledger = AdmissionLedger::open(&probe.join("ledger.sqlite")).expect("reopened ledger");
    let spy = CountingSpy::new();
    let same_c0_error = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &spy,
        &CancellationToken::new(),
    )
    .expect_err("reopened C0 must fail before transport");
    let next_slot_error = ledger
        .reserve_once(c1, now)
        .expect_err("preapproved next slot must fail after uncertain C0");
    let transport_calls = spy.calls.load(Ordering::SeqCst);
    let event_count = |path: &Path| -> i64 {
        let connection = Connection::open(path).expect("open DB");
        connection
            .query_row("SELECT COUNT(*) FROM open_v1_events", [], |row| row.get(0))
            .expect("event count")
    };
    let research_state = |path: &Path| -> String {
        let connection = Connection::open(path).expect("open research DB");
        connection
            .query_row(
                "SELECT state FROM open_research_v2_calls WHERE call_id=?1",
                [&identity.call_id],
                |row| row.get(0),
            )
            .expect("research state")
    };
    json!({
        "same_c0_error": same_c0_error.code(),
        "next_slot_error": next_slot_error.code(),
        "transport_calls_after_reopen": transport_calls,
        "c0_request_digest": identity.request_digest,
        "c0_provider_request_sha256": digest_bytes(&provider_bytes),
        "research_state_after_reopen": stored_state,
        "research_state_after_retry": research_state(&probe.join("research.sqlite")),
        "open_event_count_after_retry": event_count(&probe.join("open.sqlite")),
        "external_requests": 0,
        "real_http_post_count": ledger.real_http_post_count().expect("post count"),
    })
}

fn request_digest_from_provider(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn envelope_public_source_ids(envelope_bytes: &[u8]) -> Vec<String> {
    let envelope: Value = serde_json::from_slice(envelope_bytes).expect("research envelope");
    envelope["context"]["visible_sources"]
        .as_array()
        .expect("visible sources")
        .iter()
        .filter(|source| source["read_scope"] == "public" && source["content_scope"] == "public")
        .map(|source| {
            source["qualified_id"]
                .as_str()
                .expect("qualified id")
                .to_owned()
        })
        .collect()
}

fn snapshot_db(path: &Path) -> Value {
    let connection = Connection::open(path).expect("DB");
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let table = if name.contains("ledger") {
        "g2_admission_slots"
    } else if name.contains("research") {
        "open_research_v2_calls"
    } else {
        "open_v1_events"
    };
    let count: i64 = connection
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count");
    json!({"path": path.file_name().unwrap().to_string_lossy(), "integrity": integrity, "table": table, "count": count})
}

#[test]
fn admission_reopen_recovery_faults_measure_actual_c0_retry_and_next_slot_block() {
    let root = test_root("g2-b03g-recovery");
    fs::create_dir_all(&root).expect("root");
    let (frozen, c1) = build_fault_frozen(&root);
    let cases = [
        (
            "before-spy",
            realworld::provider_live_admission::AdmissionTransportFaultPoint::AfterSendAttemptedBeforeSpy,
            "G2_B03F_SIMULATED_CRASH_AFTER_SEND_ATTEMPTED",
        ),
        (
            "after-spy",
            realworld::provider_live_admission::AdmissionTransportFaultPoint::AfterSpyBeforeResearchStore,
            "G2_B03F_SIMULATED_CRASH_AFTER_SPY",
        ),
        (
            "after-world",
            realworld::provider_live_admission::AdmissionTransportFaultPoint::AfterWorldCommitBeforeLedgerCommit,
            "G2_B03F_SIMULATED_CRASH_AFTER_WORLD_COMMIT",
        ),
    ];
    for (label, fault, expected_fault) in cases {
        let output = root.join(label);
        let error = execute_admission_offline_with_fault(&output, &frozen, Some(fault))
            .expect_err("fault must stop");
        assert_eq!(error.code(), expected_fault);
        let probe = output.join("retry_probe");
        fs::create_dir_all(&probe).expect("probe");
        for name in ["open.sqlite", "research.sqlite", "ledger.sqlite"] {
            fs::copy(output.join(name), probe.join(name)).expect("copy fault DB");
            fs::copy(
                output.join(name),
                probe.join(format!("{name}.before_reopen")),
            )
            .expect("copy before DB");
        }
        for name in ["open_reopened.sqlite", "research_reopened.sqlite"] {
            fs::copy(output.join(name), probe.join(name)).expect("copy reopened DB");
        }
        let retry = retry_same_c0(&probe, &frozen, &c1);
        for name in ["open.sqlite", "research.sqlite", "ledger.sqlite"] {
            fs::copy(probe.join(name), probe.join(format!("{name}.after_retry")))
                .expect("copy after DB");
        }
        let evidence = json!({
            "schema_version": "g2.b03g.measured-reopen-retry/1",
            "status": "STOP_NO_POST",
            "fault_point": label,
            "fault_error": expected_fault,
            "retry": retry,
            "raw_sqlite": {
                "open_before_reopen": snapshot_db(&probe.join("open.sqlite.before_reopen")),
                "research_before_reopen": snapshot_db(&probe.join("research.sqlite.before_reopen")),
                "ledger_before_reopen": snapshot_db(&probe.join("ledger.sqlite.before_reopen")),
                "open_reopened": snapshot_db(&probe.join("open_reopened.sqlite")),
                "research_reopened": snapshot_db(&probe.join("research_reopened.sqlite")),
                "open_after_retry": snapshot_db(&probe.join("open.sqlite.after_retry")),
                "research_after_retry": snapshot_db(&probe.join("research.sqlite.after_retry")),
                "ledger_after_retry": snapshot_db(&probe.join("ledger.sqlite.after_retry")),
            },
            "measured_claim_replaces_literal": true,
        });
        assert_eq!(
            evidence["retry"]["same_c0_error"],
            "G2_ADMISSION_STOP_BATCH_FROZEN"
        );
        assert_eq!(
            evidence["retry"]["next_slot_error"],
            "G2_ADMISSION_STOP_BATCH_FROZEN"
        );
        assert_eq!(evidence["retry"]["transport_calls_after_reopen"], 0);
        fs::write(
            output.join("b03g_reopen_retry_evidence.json"),
            serde_json::to_vec_pretty(&evidence).expect("evidence JSON"),
        )
        .expect("write evidence");
    }
    if std::env::var_os("G2_B03G_KEEP_EVIDENCE").is_none() {
        let _ = fs::remove_dir_all(root);
    } else {
        println!("b03g_recovery_evidence_root={}", root.display());
    }
}

fn build_committed_c0(root: &Path) -> (PathBuf, String) {
    let template = root.join("c0-template.json");
    let prepared = root.join("c0-prepare");
    let frozen = root.join("c0-frozen");
    let executed = root.join("c0-execute");
    let full = root.join("c0-full.json");
    approval_template(&template, "C0", None);
    prepare_admission_offline(&prepared, &template, None).expect("prepare C0");
    materialize_identity(&template, &prepared.join("candidate_identity.json"), &full);
    freeze_admission_offline(&frozen, &prepared, &full, None).expect("freeze C0");
    execute_admission_offline(&executed, &frozen).expect("execute C0");
    let witness: Value = serde_json::from_slice(
        &fs::read(executed.join("authority_witness.json")).expect("witness"),
    )
    .expect("witness JSON");
    (
        executed,
        witness["authority_digest"]
            .as_str()
            .expect("authority digest")
            .into(),
    )
}

#[test]
fn admission_reopen_ledger_only_world_commit_corruption_stops_c1_before_new_ledger() {
    let root = test_root("g2-b03g-ledger-corruption");
    fs::create_dir_all(&root).expect("root");
    let (c0_execute, prior_commit) = build_committed_c0(&root);
    let tampered = root.join("c0-tampered-ledger-only");
    copy_tree(&c0_execute, &tampered);
    let witness_sha = digest(&tampered.join("authority_witness.json"));
    let open_sha = digest(&tampered.join("open.sqlite"));
    let research_sha = digest(&tampered.join("research.sqlite"));
    let connection = Connection::open(tampered.join("ledger.sqlite")).expect("ledger DB");
    connection
        .execute(
            "UPDATE g2_admission_slots
             SET world_commit_digest=?1 WHERE batch_id=?2 AND slot='C0'",
            [
                "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                "G2-B03G-RECOVERY-CHAIN",
            ],
        )
        .expect("tamper only world commit digest");
    drop(connection);
    let ledger_sha = digest(&tampered.join("ledger.sqlite"));
    assert_ne!(ledger_sha, digest(&c0_execute.join("ledger.sqlite")));

    let template = root.join("c1-template.json");
    let prepared = root.join("c1-prepare");
    let frozen = root.join("c1-frozen");
    let full = root.join("c1-full.json");
    approval_template(&template, "C1", Some(&prior_commit));
    prepare_admission_offline(&prepared, &template, Some(&c0_execute)).expect("prepare C1");
    materialize_identity(&template, &prepared.join("candidate_identity.json"), &full);
    let error = freeze_admission_offline(&frozen, &prepared, &full, Some(&tampered))
        .expect_err("Ledger-only world digest corruption must stop C1");
    assert_eq!(error.code(), "G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED");
    assert!(!frozen.join("ledger.sqlite").exists());
    assert_eq!(
        witness_sha,
        digest(&tampered.join("authority_witness.json"))
    );
    assert_eq!(open_sha, digest(&tampered.join("open.sqlite")));
    assert_eq!(research_sha, digest(&tampered.join("research.sqlite")));
    let evidence = json!({
        "schema_version": "g2.b03g.ledger-only-corruption/1",
        "status": "STOP_NO_POST",
        "corruption_scope": "ledger_only",
        "tampered_field": "g2_admission_slots.world_commit_digest",
        "freeze_error": error.code(),
        "c1_rejected_before_new_ledger": true,
        "new_c1_ledger_created": false,
        "ledger_hash_changed": true,
        "authority_witness_unchanged": witness_sha == digest(&tampered.join("authority_witness.json")),
        "open_sqlite_unchanged": open_sha == digest(&tampered.join("open.sqlite")),
        "research_sqlite_unchanged": research_sha == digest(&tampered.join("research.sqlite")),
        "external_requests": 0,
        "real_http_post_count": 0,
    });
    fs::write(
        root.join("b03g_ledger_corruption_evidence.json"),
        serde_json::to_vec_pretty(&evidence).expect("corruption evidence JSON"),
    )
    .expect("write corruption evidence");
    if std::env::var_os("G2_B03G_KEEP_EVIDENCE").is_none() {
        let _ = fs::remove_dir_all(root);
    } else {
        println!("b03g_ledger_corruption_evidence_root={}", root.display());
    }
}
