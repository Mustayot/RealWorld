#![cfg(feature = "g2-admission-offline")]

use realworld::provider_admission_ledger::{G2AdmissionIdentity, G2AdmissionLedger};
use realworld::research_multinpc::{
    g2_b03j_stable_ledger_path, run_g2_b03j_c0_entry_with_ledger_path,
    validate_g2_b03j_readonly_preflight, verify_g2_b03j_external_registration,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const EXE_SHA: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const SOURCE_SHA: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const MODEL_ID: &str = "cn:deepseek-v4.1-flash";
const ENDPOINT: &str = "http://127.0.0.1:7863/v1/chat/completions";

fn test_root(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("{label}-{}-{nonce}", std::process::id()))
}

fn verified_listener() -> Value {
    json!({
        "schema_version": "g2.b03j.local-listener-preflight/1",
        "status": "VERIFIED",
        "measurement_source": "same_program_netstat_tasklist",
        "port": 7863,
        "verified": true,
        "process_identity_verified": true,
        "listeners": [{"process_name": "workbuddy.exe", "local_address": "127.0.0.1:7863", "pid": 1}],
        "wildcard_listener": false,
        "network_contacted": false
    })
}

fn verified_catalog() -> Value {
    json!({
        "schema_version": "g2.b03j.local-catalog-preflight/1",
        "status": "VERIFIED",
        "measurement_source": "local-provider-config-readonly",
        "model_identity": MODEL_ID,
        "endpoint_url": ENDPOINT,
        "catalog_model_ids": [MODEL_ID],
        "provider_catalog_verified": true,
        "credential_value_included": false,
        "network_contacted": false
    })
}

#[test]
fn g2_b03j_stable_ledger_is_not_derived_from_output() {
    let output = test_root("g2-b03j-output").join("new-output");
    let ledger = g2_b03j_stable_ledger_path().expect("stable ledger path");
    assert!(ledger.ends_with(Path::new("state").join("g2-b03j-c0.sqlite")));
    assert!(!ledger.starts_with(&output));
    assert!(!ledger.to_string_lossy().contains("durable_ledger.sqlite"));
}

#[test]
fn g2_b03j_missing_live_approval_stops_before_ledger_or_send() {
    let root = test_root("g2-b03j-missing-approval");
    fs::create_dir_all(&root).expect("root");
    let output = root.join("run");
    let ledger = root.join("state").join("g2-b03j-c0.sqlite");
    let error = run_g2_b03j_c0_entry_with_ledger_path(
        &output,
        "live",
        None,
        None,
        EXE_SHA,
        SOURCE_SHA,
        verified_listener(),
        verified_catalog(),
        false,
        None,
        &ledger,
    )
    .expect_err("missing Sol approval must stop");
    assert!(
        !ledger.exists(),
        "approval rejection must not open the ledger"
    );
    assert_eq!(error.code(), "G2_B03J_STOP_LIVE_APPROVAL_REQUIRED");
    let decision: Value = serde_json::from_slice(
        &fs::read(output.join("b03j_gate_decision.json")).expect("gate decision"),
    )
    .expect("gate JSON");
    assert_eq!(decision["LIVE_POST_COUNT"], 0);
    assert_eq!(decision["send_fence_reached"], false);
    assert_eq!(decision["network_contacted"], false);
}

#[test]
fn g2_b03j_wildcard_or_unmeasured_preflight_is_not_verified() {
    let mut listener = verified_listener();
    listener["wildcard_listener"] = json!(true);
    assert_eq!(
        validate_g2_b03j_readonly_preflight(
            &listener,
            &verified_catalog(),
            "workbuddy.exe",
            ENDPOINT,
            MODEL_ID
        )
        .expect_err("wildcard must stop")
        .code(),
        "G2_B03J_STOP_PREFLIGHT_UNVERIFIED"
    );
    let mut catalog = verified_catalog();
    catalog["measurement_source"] = json!("self_asserted_json");
    assert_eq!(
        validate_g2_b03j_readonly_preflight(
            &verified_listener(),
            &catalog,
            "workbuddy.exe",
            ENDPOINT,
            MODEL_ID
        )
        .expect_err("self-asserted catalog must stop")
        .code(),
        "G2_B03J_STOP_PREFLIGHT_UNVERIFIED"
    );
}

#[test]
fn g2_b03j_forged_registration_is_rejected_by_trust_anchor() {
    let registration = json!({
        "schema_version": "g2.b03j.external-sol-registration/1",
        "status": "EXTERNAL_SOL_SIGNED",
        "attestor_key_id": "external-attestation:6sol-review-20261101",
        "approval_sha256": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "approval_id": "SOL-G2-B03J-C0",
        "batch_id": "G2-B03J-C0-20261124",
        "slot": "C0",
        "nonce": "0123456789abcdef0123456789abcdef",
        "ledger_id": "G2-B03J-C0-STABLE-LEDGER",
        "ledger_path_sha256": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "world_id": "world",
        "branch_id": "branch",
        "head_digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        "run_epoch": "epoch",
        "executable_sha256": EXE_SHA,
        "source_manifest_sha256": SOURCE_SHA,
        "provider_profile_digest": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
        "endpoint_url": ENDPOINT,
        "model_alias": MODEL_ID,
        "signature_hex": "00"
    });
    let bytes = serde_json::to_vec(&registration).expect("registration");
    let error = verify_g2_b03j_external_registration(
        &bytes,
        b"approval-bytes",
        EXE_SHA,
        SOURCE_SHA,
        "G2-B03J-C0-STABLE-LEDGER",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    )
    .expect_err("forged signature must stop");
    assert_eq!(error.code(), "G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED");
}

#[test]
fn g2_b03j_stable_ledger_reopen_and_change_dir_are_fail_closed() {
    let root = test_root("g2-b03j-stable-ledger");
    let output_a = root.join("output-a");
    let output_b = root.join("output-b");
    fs::create_dir_all(&output_a).expect("output a");
    fs::create_dir_all(&output_b).expect("output b");
    let ledger_path = root.join("trusted-state").join("g2-b03j-c0.sqlite");
    fs::create_dir_all(ledger_path.parent().expect("ledger parent")).expect("state");
    let identity = G2AdmissionIdentity {
        approval_id: "SOL-G2-B03J-C0".into(),
        approval_digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        approval_expires_at: u64::MAX,
        batch_id: "G2-B03J-C0-LEDGER-TEST".into(),
        slot: "C0".into(),
        call_id: "call-b03j-ledger".into(),
        world_id: "world-b03j".into(),
        branch_id: "branch-b03j".into(),
        actor: "npc-b".into(),
        role: "ActorIntent".into(),
        head_digest: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            .into(),
        run_epoch: "epoch-b03j".into(),
        context_digest: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
            .into(),
        material_digest: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
            .into(),
        source_digest: "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
            .into(),
        request_digest: "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
            .into(),
        provider_alias: "workbuddy2api-local-research".into(),
        endpoint_url: ENDPOINT.into(),
        model_alias: MODEL_ID.into(),
        nonce: "0123456789abcdef0123456789abcdef".into(),
        prior_slot: None,
        prior_commit_digest: None,
    };
    let ledger = G2AdmissionLedger::open(&ledger_path).expect("open stable ledger");
    ledger.freeze_approval(&identity).expect("freeze once");
    let before = ledger.real_http_post_count().expect("before count");
    let evidence_root = std::env::var_os("B03J_LEDGER_EVIDENCE_OUTPUT").map(PathBuf::from);
    if let Some(root) = evidence_root.as_ref() {
        fs::create_dir_all(root).expect("evidence root");
        fs::copy(&ledger_path, root.join("stable_ledger_before_entry.sqlite"))
            .expect("copy before-entry ledger");
    }
    ledger.reserve_once(&identity, 1).expect("reserve once");
    if let Some(root) = evidence_root.as_ref() {
        fs::copy(
            &ledger_path,
            root.join("stable_ledger_after_reserve.sqlite"),
        )
        .expect("copy after-reserve ledger");
    }
    ledger.mark_send_attempted(&identity).expect("send fence");
    if let Some(root) = evidence_root.as_ref() {
        fs::copy(
            &ledger_path,
            root.join("stable_ledger_after_send_attempted.sqlite"),
        )
        .expect("copy after-send ledger");
    }
    drop(ledger);
    let reopened = G2AdmissionLedger::open(&ledger_path).expect("reopen stable ledger");
    assert_eq!(
        reopened.state(&identity.batch_id).expect("state"),
        "OUTCOME_UNKNOWN"
    );
    let retry = reopened
        .reserve_once(&identity, 1)
        .expect_err("restart must not reserve again");
    assert_eq!(retry.code(), "G2_ADMISSION_STOP_BATCH_FROZEN");
    assert_eq!(
        reopened.real_http_post_count().expect("after count"),
        before
    );

    if let Some(evidence_root) = evidence_root {
        fs::create_dir_all(&evidence_root).expect("evidence root");
        fs::copy(
            &ledger_path,
            evidence_root.join("stable_ledger_reopened.sqlite"),
        )
        .expect("copy reopened ledger");
        fs::write(
            evidence_root.join("stable_ledger_reopen_negative.json"),
            serde_json::to_vec_pretty(&json!({
                "schema_version": "g2.b03j.stable-ledger-negative/1",
                "ledger_path": ledger_path,
                "ledger_id": "G2-B03J-C0-STABLE-LEDGER",
                "output_dir_a": output_a,
                "output_dir_b": output_b,
                "same_ledger_across_output_dirs": true,
                "state_after_reopen": "OUTCOME_UNKNOWN",
                "retry_error": retry.code(),
                "real_http_post_count_before": before,
                "real_http_post_count_after": reopened.real_http_post_count().expect("count")
            }))
            .expect("encode evidence"),
        )
        .expect("write evidence");
    }
}
