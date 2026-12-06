#![cfg(feature = "offline-admission")]

use realworld::provider::{ApprovalLimits, ProviderLimits, ProviderProfile};
use realworld::research_domain::{PROVIDER_PROTOCOL_VERSION, ResearchRole};
use realworld::research_vertical_slice::{
    prepare_reopen_canary_preflight, run_live_entry_preflight,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const BATCH_ID: &str = "G2-B03I-C0-20261124";
const APPROVAL_ID: &str = "SOL-G2-B03I-C0";
const NONCE: &str = "0123456789abcdef0123456789abcdef";
const EXE_SHA: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const SOURCE_SHA: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const MODEL_ID: &str = "cn:deepseek-v4.1-flash";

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
        allowed_model_ids: vec![MODEL_ID.into()],
        requested_model: MODEL_ID.into(),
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
    fs::write(path, serde_json::to_vec_pretty(value).expect("JSON encode")).expect("write JSON");
}

fn prepare_base(root: &Path) -> PathBuf {
    let base = root.join("candidate-base");
    fs::create_dir_all(&base).expect("base");
    prepare_reopen_canary_preflight(
        &base,
        BATCH_ID,
        APPROVAL_ID,
        NONCE,
        "NO_LISTENER_REPORTED",
        EXE_SHA,
    )
    .expect("B03G candidate base");
    base
}

fn spy_approval(base: &Path, executable_sha256: &str, source_manifest_sha256: &str) -> Value {
    let identity = json_value(&base.join("candidate_identity.json"));
    let receipt = json_value(&base.join("candidate_request_receipt.json"));
    let provider = profile();
    json!({
        "schema_version": "g2.b03i.spy-approval/1",
        "route": "SPY",
        "approval_state": "EFFECTIVE",
        "effective": true,
        "scope": "G2_C0_SPY_DRY_RUN",
        "real_post_allowed": false,
        "issuer": "B03I_TEST_SPY_ONLY",
        "approval": {
            "version": "g2.b03i.spy-approval/1",
            "approval_id": APPROVAL_ID,
            "stage": "A4",
            "implementation_manifest_digest": "sha256:3333333333333333333333333333333333333333333333333333333333333333",
            "study_manifest_digest": "sha256:4444444444444444444444444444444444444444444444444444444444444444",
            "provider_profile_digest": provider.digest().expect("profile digest"),
            "allowed_roles": [serde_json::to_value(ResearchRole::ActorIntent).expect("role")],
            "allowed_material_digests": [identity["material_digest"]],
            "limits": serde_json::to_value(ApprovalLimits::default()).expect("approval limits"),
            "valid_until": identity["approval_expires_at"],
            "user_authorization_evidence_ref": "B03I_TEST_SPY_ONLY",
            "review_attestation_refs": ["B03I_TEST_SPY_ONLY"]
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
        "executable_sha256": executable_sha256,
        "source_manifest_sha256": source_manifest_sha256,
        "listener_process_name": "b03i-spy",
        "catalog_model_id": MODEL_ID
    })
}

fn verified_listener() -> Value {
    json!({
        "schema_version": "g2.b03i.local-listener-preflight/1",
        "status": "VERIFIED",
        "source": "same_program_test_observation",
        "port": 7863,
        "verified": true,
        "process_identity_verified": true,
        "listeners": [{"process_name": "b03i-spy", "local_address": "127.0.0.1:7863", "pid": 1}],
        "wildcard_listener": false,
        "network_contacted": false
    })
}

fn verified_catalog() -> Value {
    json!({
        "schema_version": "g2.b03i.local-catalog-preflight/1",
        "status": "VERIFIED",
        "model_identity": MODEL_ID,
        "endpoint_url": "http://127.0.0.1:7863/v1/chat/completions",
        "credential_value_included": false,
        "network_contacted": false
    })
}

fn assert_code(result: realworld::Result<Value>, expected: &str) {
    let error = result.expect_err("expected B03I stop");
    assert_eq!(error.code(), expected);
}

#[test]
fn admission_live_entry_missing_live_approval_stops_with_candidate_manifest() {
    let root = test_root("g2-b03i-missing-live-approval");
    fs::create_dir_all(&root).expect("root");
    let output = root.join("missing-live");
    assert_code(
        run_live_entry_preflight(
            &output,
            "live",
            None,
            None,
            EXE_SHA,
            SOURCE_SHA,
            verified_listener(),
            verified_catalog(),
            false,
        ),
        "G2_B03I_STOP_LIVE_APPROVAL_REQUIRED",
    );
    assert!(output.join("b03i_candidate_manifest.json").exists());
    let gate = json_value(&output.join("b03i_gate_decision.json"));
    assert_eq!(gate["status"], "STOP_NO_POST");
    assert_eq!(gate["LIVE_POST_COUNT"], 0);
    assert_eq!(gate["spy_invocation_count"], 0);
}

#[test]
fn admission_live_entry_rejects_b03h_synthetic_live_approval() {
    let root = test_root("g2-b03i-rejects-b03h-synthetic");
    fs::create_dir_all(&root).expect("root");
    let approval = root.join("b03h-synthetic.json");
    write_json(
        &approval,
        &json!({
            "schema_version": "g2.b03h.external-effective-approval/1",
            "approval_state": "EFFECTIVE",
            "effective": true,
            "scope": "G2_C0_DRY_RUN_ONLY",
            "real_post_allowed": false,
            "issuer": "SOL_B03H_SYNTHETIC_OFFLINE_DRY_RUN_FIXTURE"
        }),
    );
    assert_code(
        run_live_entry_preflight(
            root.join("rejected"),
            "live",
            Some(&approval),
            None,
            EXE_SHA,
            SOURCE_SHA,
            verified_listener(),
            verified_catalog(),
            false,
        ),
        "G2_B03I_STOP_LIVE_APPROVAL_REJECTED",
    );
}

#[test]
fn admission_live_entry_spy_dry_run_blocks_send_fence_with_zero_spy_calls() {
    let root = std::env::var_os("B03I_SPY_OUTPUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| test_root("g2-b03i-spy-dry-run"));
    fs::create_dir_all(&root).expect("root");
    let base = prepare_base(&root);
    let approval_path = root.join("spy-approval.json");
    write_json(&approval_path, &spy_approval(&base, EXE_SHA, SOURCE_SHA));
    let output = root.join("spy-run");
    let result = run_live_entry_preflight(
        &output,
        "spy",
        Some(&approval_path),
        None,
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
        false,
    )
    .expect("B03I spy result");
    assert_eq!(result["status"], "STOP_NO_POST");
    assert_eq!(result["route_mode"], "SPY");
    assert_eq!(result["send_fence_reached"], false);
    assert_eq!(result["spy_invocation_count"], 0);
    assert_eq!(result["LIVE_POST_COUNT"], 0);
    assert_eq!(result["shadow_ledger_reserved"], true);
}

#[test]
fn admission_live_entry_full_source_or_exe_drift_stops() {
    let root = test_root("g2-b03i-version-drift");
    fs::create_dir_all(&root).expect("root");
    let base = prepare_base(&root);
    let approval_path = root.join("spy-approval.json");
    write_json(&approval_path, &spy_approval(&base, EXE_SHA, SOURCE_SHA));
    assert_code(
        run_live_entry_preflight(
            root.join("exe-drift"),
            "spy",
            Some(&approval_path),
            None,
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            SOURCE_SHA,
            verified_listener(),
            verified_catalog(),
            false,
        ),
        "G2_B03I_STOP_BINDING_MISMATCH",
    );
}

fn matrix_spy_case(
    matrix_root: &Path,
    name: &str,
    mutate_approval: Option<fn(&mut Value)>,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    listener: Value,
    catalog: Value,
) -> Value {
    let case_root = matrix_root.join(name);
    fs::create_dir_all(&case_root).expect("case root");
    let base = prepare_base(&case_root);
    let mut approval = spy_approval(&base, EXE_SHA, SOURCE_SHA);
    if let Some(mutate) = mutate_approval {
        mutate(&mut approval);
    }
    let approval_path = case_root.join("approval.json");
    write_json(&approval_path, &approval);
    let output = case_root.join("output");
    let result = run_live_entry_preflight(
        &output,
        "spy",
        Some(&approval_path),
        None,
        executable_sha256,
        source_manifest_sha256,
        listener,
        catalog,
        false,
    );
    let result_code = match result {
        Ok(value) => format!("OK_{}", value["status"].as_str().unwrap_or("UNKNOWN")),
        Err(error) => error.code().to_string(),
    };
    let gate = json_value(&output.join("b03i_gate_decision.json"));
    json!({
        "case": name,
        "result_code": result_code,
        "status": gate["status"],
        "LIVE_POST_COUNT": gate["LIVE_POST_COUNT"],
        "spy_invocation_count": gate["spy_invocation_count"],
        "transport_calls": gate["transport_calls"],
        "send_fence_reached": gate["send_fence_reached"],
        "durable_ledger_mutated": gate["durable_ledger_mutated"],
        "candidate_manifest_written": gate["candidate_manifest_written"],
    })
}

#[test]
fn admission_live_entry_same_entry_negative_matrix_records_zero_transport() {
    let matrix_root = std::env::var_os("B03I_MATRIX_OUTPUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| test_root("g2-b03i-negative-matrix"));
    fs::create_dir_all(&matrix_root).expect("matrix root");
    let mut records = Vec::new();

    let missing_root = matrix_root.join("missing-live-approval");
    fs::create_dir_all(&missing_root).expect("missing root");
    let missing_output = missing_root.join("output");
    let missing_result = run_live_entry_preflight(
        &missing_output,
        "live",
        None,
        None,
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
        false,
    );
    let missing_gate = json_value(&missing_output.join("b03i_gate_decision.json"));
    records.push(json!({
        "case": "missing-live-approval",
        "result_code": missing_result.expect_err("missing live approval").code(),
        "status": missing_gate["status"],
        "LIVE_POST_COUNT": missing_gate["LIVE_POST_COUNT"],
        "spy_invocation_count": missing_gate["spy_invocation_count"],
        "transport_calls": missing_gate["transport_calls"],
        "send_fence_reached": missing_gate["send_fence_reached"],
        "durable_ledger_mutated": missing_gate["durable_ledger_mutated"],
        "candidate_manifest_written": missing_gate["candidate_manifest_written"],
    }));

    records.push(matrix_spy_case(
        &matrix_root,
        "forged-issuer",
        Some(|value| value["issuer"] = json!("FORGED_NOT_SOL")),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "approval-id-drift",
        Some(|value| {
            value["issuer"] = json!("B03I_TEST_SPY_ONLY");
            value["approval"]["approval_id"] = json!("SOL-G2-B03I-C0-DRIFT");
            value["binding"]["approval_id"] = json!("SOL-G2-B03I-C0-DRIFT");
        }),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "expired-approval",
        Some(|value| {
            value["approval"]["valid_until"] = json!(1);
            value["binding"]["approval_expires_at"] = json!(1);
        }),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "provider-request-byte-mutation",
        Some(|value| {
            value["binding"]["provider_request_sha256"] =
                json!("sha256:9999999999999999999999999999999999999999999999999999999999999999");
        }),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "head-drift",
        Some(|value| {
            value["binding"]["head_digest"] =
                json!("sha256:9999999999999999999999999999999999999999999999999999999999999999");
        }),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "epoch-drift",
        Some(|value| value["binding"]["run_epoch"] = json!("forged-epoch")),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "executable-drift",
        None,
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "source-manifest-drift",
        None,
        EXE_SHA,
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "listener-exposure-anomaly",
        None,
        EXE_SHA,
        SOURCE_SHA,
        json!({
            "schema_version": "g2.b03i.local-listener-preflight/1",
            "status": "VERIFIED",
            "verified": true,
            "process_identity_verified": true,
            "listeners": [{"process_name": "b03i-spy", "local_address": "0.0.0.0:7863", "pid": 1}],
            "wildcard_listener": true,
            "network_contacted": false
        }),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "model-catalog-anomaly",
        None,
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        json!({
            "schema_version": "g2.b03i.local-catalog-preflight/1",
            "status": "VERIFIED",
            "model_identity": "cn:untrusted-model",
            "endpoint_url": "http://127.0.0.1:7863/v1/chat/completions",
            "credential_value_included": false,
            "network_contacted": false
        }),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "permission-pollution",
        None,
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        json!({
            "schema_version": "g2.b03i.local-catalog-preflight/1",
            "status": "VERIFIED",
            "model_identity": MODEL_ID,
            "endpoint_url": "http://127.0.0.1:7863/v1/chat/completions",
            "credential_value_included": true,
            "network_contacted": false
        }),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "duplicate-c0-serial",
        Some(|value| value["binding"]["serial"] = json!(2)),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "prior-outcome-unknown",
        None,
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        json!({
            "schema_version": "g2.b03i.local-catalog-preflight/1",
            "status": "VERIFIED",
            "model_identity": MODEL_ID,
            "endpoint_url": "http://127.0.0.1:7863/v1/chat/completions",
            "credential_value_included": false,
            "network_contacted": false,
            "prior_outcome_unknown": true
        }),
    ));
    records.push(matrix_spy_case(
        &matrix_root,
        "endpoint-binding-drift",
        Some(|value| {
            value["binding"]["endpoint_url"] = json!("http://127.0.0.1:9999/v1/chat/completions");
        }),
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
    ));

    write_json(
        &matrix_root.join("negative_matrix.json"),
        &json!({
            "schema_version": "g2.b03i.same-entry-negative-matrix/1",
            "entry": "run_g2_b03i_c0_entry",
            "cases": records,
            "expected_invariants": {
                "status": "STOP_NO_POST",
                "LIVE_POST_COUNT": 0,
                "spy_invocation_count": 0,
                "transport_calls": 0,
                "send_fence_reached": false,
                "durable_ledger_mutated": false
            }
        }),
    );
}
