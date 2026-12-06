#![cfg(feature = "offline-admission")]

use realworld::provider::{ApprovalLimits, ProviderLimits, ProviderProfile};
use realworld::research_domain::{PROVIDER_PROTOCOL_VERSION, ResearchRole};
use realworld::research_vertical_slice::{
    prepare_reopen_canary_preflight, run_external_approval_dry_run,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const BATCH_ID: &str = "G2-B03H-C0-20261124";
const APPROVAL_ID: &str = "SOL-G2-B03H-DRY-RUN-EFFECTIVE";
const NONCE: &str = "0123456789abcdef0123456789abcdef";
const EXE_SHA: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const SOURCE_SHA: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";

fn test_root(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("{label}-{}-{nonce}", std::process::id()))
}

fn profile() -> ProviderProfile {
    ProviderProfile {
        version: PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: "workbuddy2api-local-research".into(),
        endpoint_url: "http://127.0.0.1:7863/v1/chat/completions".into(),
        allowed_model_ids: vec!["cn:deepseek-v4.1-flash".into()],
        requested_model: "cn:deepseek-v4.1-flash".into(),
        credential_env_name: "RESEARCH_PILOT_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: ProviderLimits::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-b03g-dry-run-only".into()),
    }
}

fn json_value(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("JSON bytes")).expect("JSON")
}

fn write_json(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec_pretty(value).expect("JSON encode")).expect("write JSON")
}

fn prepare_canary_base(root: &Path) -> PathBuf {
    let base = root.join("b03g-base");
    fs::create_dir_all(&base).expect("base");
    prepare_reopen_canary_preflight(
        &base,
        BATCH_ID,
        APPROVAL_ID,
        NONCE,
        "NO_LISTENER_REPORTED",
        EXE_SHA,
    )
    .expect("B03G base");
    base
}

fn external_approval(base: &Path) -> Value {
    let identity = json_value(&base.join("candidate_identity.json"));
    let receipt = json_value(&base.join("candidate_request_receipt.json"));
    let profile = profile();
    json!({
        "schema_version": "g2.b03h.external-effective-approval/1",
        "approval_state": "EFFECTIVE",
        "effective": true,
        "scope": "G2_C0_DRY_RUN_ONLY",
        "real_post_allowed": false,
        "issuer": "SOL_B03H_SYNTHETIC_OFFLINE_DRY_RUN_FIXTURE",
        "approval": {
            "version": "g2.b03h.external-approval/1",
            "approval_id": APPROVAL_ID,
            "stage": "A4",
            "implementation_manifest_digest": "sha256:3333333333333333333333333333333333333333333333333333333333333333",
            "study_manifest_digest": "sha256:4444444444444444444444444444444444444444444444444444444444444444",
            "provider_profile_digest": profile.digest().expect("profile digest"),
            "allowed_roles": [serde_json::to_value(ResearchRole::ActorIntent).expect("role")],
            "allowed_material_digests": [identity["material_digest"]],
            "limits": serde_json::to_value(ApprovalLimits::default()).expect("approval limits"),
            "valid_until": identity["approval_expires_at"],
            "user_authorization_evidence_ref": "SOL_B03H_SYNTHETIC_OFFLINE_DRY_RUN_FIXTURE",
            "review_attestation_refs": ["SOL_B03H_SYNTHETIC_OFFLINE_DRY_RUN_FIXTURE"]
        },
        "binding": {
            "approval_id": APPROVAL_ID,
            "approval_expires_at": identity["approval_expires_at"],
            "batch_id": identity["batch_id"],
            "slot": identity["slot"],
            "call_id": identity["call_id"],
            "world_id": identity["world_id"],
            "branch_id": identity["branch_id"],
            "actor": identity["actor"],
            "role": identity["role"],
            "head_digest": identity["head_digest"],
            "run_epoch": identity["run_epoch"],
            "context_digest": identity["context_digest"],
            "material_digest": identity["material_digest"],
            "source_digest": identity["source_digest"],
            "request_digest": identity["request_digest"],
            "provider_alias": identity["provider_alias"],
            "endpoint_url": identity["endpoint_url"],
            "model_alias": identity["model_alias"],
            "nonce": identity["nonce"],
            "pending_request_sha256": receipt["pending_request_sha256"],
            "provider_request_sha256": receipt["provider_request_sha256"],
            "serial": 1,
            "retries": 0,
            "redirects": 0,
            "fallback": 0
        },
        "executable_sha256": EXE_SHA,
        "source_version_sha256": SOURCE_SHA,
        "listener_process_name": "UNVERIFIED",
        "catalog_model_id": "cn:deepseek-v4.1-flash"
    })
}

fn local_listener() -> Value {
    json!({
        "schema_version": "g2.b03h.local-listener-preflight/1",
        "status": "NO_LISTENER_VERIFIED",
        "source": "same_program_read_only_test_observation",
        "port": 7863,
        "verified": false,
        "process_identity_verified": false,
        "network_contacted": false
    })
}

fn local_catalog() -> Value {
    json!({
        "schema_version": "g2.b03h.local-catalog-preflight/1",
        "status": "NOT_VERIFIED",
        "reason": "credential_not_resolved",
        "network_contacted": false,
        "model_identity": "UNKNOWN_UNVERIFIED"
    })
}

fn assert_code(result: realworld::Result<Value>, expected: &str) {
    let error = result.expect_err("expected B03H stop");
    assert_eq!(error.code(), expected);
}

#[test]
fn admission_external_approval_requires_external_effective_approval() {
    let root = test_root("g2-b03h-external-approval");
    fs::create_dir_all(&root).expect("root");
    let missing = root.join("missing-approval.json");
    assert_code(
        run_external_approval_dry_run(
            root.join("missing"),
            &missing,
            EXE_SHA,
            SOURCE_SHA,
            local_listener(),
            local_catalog(),
        ),
        "G2_B03H_STOP_EXTERNAL_APPROVAL_REQUIRED",
    );
    assert!(!root.join("missing/shadow_ledger.sqlite").exists());

    let base = prepare_canary_base(&root);
    let pending = root.join("pending-approval.json");
    let mut approval = external_approval(&base);
    approval["approval_state"] = json!("PENDING");
    approval["effective"] = json!(false);
    write_json(&pending, &approval);
    assert_code(
        run_external_approval_dry_run(
            root.join("pending"),
            &pending,
            EXE_SHA,
            SOURCE_SHA,
            local_listener(),
            local_catalog(),
        ),
        "G2_B03H_STOP_APPROVAL_NOT_EFFECTIVE",
    );
    assert!(!root.join("pending/shadow_ledger.sqlite").exists());
}

#[test]
fn admission_external_approval_matching_approval_stops_before_transport() {
    let root = test_root("g2-b03h-matching-approval");
    fs::create_dir_all(&root).expect("root");
    let base = prepare_canary_base(&root);
    let approval_path = root.join("external-effective-approval.json");
    write_json(&approval_path, &external_approval(&base));

    let output = root.join("dry-run");
    let result = run_external_approval_dry_run(
        &output,
        &approval_path,
        EXE_SHA,
        SOURCE_SHA,
        local_listener(),
        local_catalog(),
    )
    .expect("B03H dry-run result");
    assert_eq!(result["status"], "STOP_NO_POST");
    assert_eq!(result["final_safety_check_reached"], true);
    assert_eq!(result["invoke_g2_admitted_called"], false);
    assert_eq!(result["transport_calls"], 0);
    assert_eq!(result["durable_send_attempted"], false);
    assert_eq!(result["credential_value_included"], false);
    assert_eq!(result["listener_observation"]["network_contacted"], false);

    let gate = json_value(&output.join("b03h_gate_decision.json"));
    assert_eq!(gate["status"], "STOP_NO_POST");
    assert_eq!(gate["external_approval_effective"], true);
    assert_eq!(gate["invoke_g2_admitted_called"], false);
    assert_eq!(gate["transport_calls"], 0);
    assert_eq!(gate["durable_send_attempted"], false);
    assert_eq!(gate["shadow_ledger_reserved"], true);
    assert_eq!(gate["stop_before_http_invoke"], true);
}

#[test]
fn admission_external_approval_negative_bindings_stop_without_ledger_mutation() {
    let root = test_root("g2-b03h-negative-bindings");
    fs::create_dir_all(&root).expect("root");
    let base = prepare_canary_base(&root);
    let approval = external_approval(&base);
    for (label, field, replacement) in [
        (
            "request-byte-mutation",
            "provider_request_sha256",
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
        (
            "head-drift",
            "head_digest",
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ),
        (
            "endpoint-mismatch",
            "endpoint_url",
            "http://127.0.0.1:7864/v1/chat/completions",
        ),
    ] {
        let mut mutated = approval.clone();
        mutated["binding"][field] = json!(replacement);
        let approval_path = root.join(format!("{label}.json"));
        write_json(&approval_path, &mutated);
        let output = root.join(label);
        assert_code(
            run_external_approval_dry_run(
                &output,
                &approval_path,
                EXE_SHA,
                SOURCE_SHA,
                local_listener(),
                local_catalog(),
            ),
            "G2_B03H_STOP_BINDING_MISMATCH",
        );
        let gate = json_value(&output.join("b03h_gate_decision.json"));
        assert_eq!(gate["transport_calls"], 0);
        assert_eq!(gate["durable_send_attempted"], false);
        assert!(!output.join("shadow_ledger.sqlite").exists());
    }

    let approval_path = root.join("previous-source-version.json");
    write_json(&approval_path, &approval);
    let output = root.join("source-version-drift");
    assert_code(
        run_external_approval_dry_run(
            &output,
            &approval_path,
            EXE_SHA,
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            local_listener(),
            local_catalog(),
        ),
        "G2_B03H_STOP_BINDING_MISMATCH",
    );
    let gate = json_value(&output.join("b03h_gate_decision.json"));
    assert_eq!(gate["transport_calls"], 0);
    assert_eq!(gate["durable_send_attempted"], false);
    assert!(!output.join("shadow_ledger.sqlite").exists());
}
