#![cfg(feature = "offline-admission")]

//! Same-entry B03E fault matrix.
//!
//! The approval file an operator signs has two parts:
//!
//!   * the synthetic metadata (`approval_id`, `batch_id`, slot, nonce, model,
//!     expiry, attestations), which is authored up front, and
//!   * the `identity` block, which is *derived evidence*: it pins the exact
//!     prepared candidate (request digest, head digest, source digest, ...).
//!
//! The derived part cannot be authored before `prepare`, so the test binds it
//! the way the runbook does: prepare first, read `candidate_identity.json`, then
//! write the signed approval.  `freeze_admission_offline` still compares the
//! signed identity with the prepared one byte for byte, so a substituted or
//! tampered identity is rejected exactly as before - and the fault matrix below
//! proves it.
//!
//! `run_admission_offline` re-prepares from the supplied files and re-derives the
//! same candidate, so the approval produced here is re-verified rather than
//! trusted.

use realworld::provider_admission_ledger::AdmissionIdentity;
use realworld::research_vertical_slice::{
    execute_admission_offline, freeze_admission_offline, prepare_admission_offline,
    run_admission_offline,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_path(label: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("g2-b03e-faults-{label}-{stamp}"))
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}

fn materialize_identity(template: &Path, candidate: &Path, output: &Path) {
    let mut approval: Value =
        serde_json::from_slice(&fs::read(template).expect("approval template"))
            .expect("approval template JSON");
    let identity: AdmissionIdentity =
        serde_json::from_slice(&fs::read(candidate).expect("candidate identity"))
            .expect("candidate identity JSON");
    approval["identity"] = serde_json::to_value(identity).expect("identity JSON");
    fs::write(
        output,
        serde_json::to_vec_pretty(&approval).expect("approval JSON"),
    )
    .expect("write signed approval");
}

fn bind_prior_commit(template: &Path, prior_commit_digest: &str, output: &Path) {
    let mut approval: Value =
        serde_json::from_slice(&fs::read(template).expect("approval template"))
            .expect("approval template JSON");
    approval["prior_slot"] = json!("C0");
    approval["prior_commit_digest"] = json!(prior_commit_digest);
    approval["identity"]["prior_slot"] = json!("C0");
    approval["identity"]["prior_commit_digest"] = json!(prior_commit_digest);
    fs::write(
        output,
        serde_json::to_vec_pretty(&approval).expect("approval JSON"),
    )
    .expect("write prior-bound approval");
}

/// Produce the two signed approvals the runner will consume, learning the real
/// C0 authority digest from an actual C0 commit instead of pinning a literal.
fn signed_approvals(root: &Path) -> (PathBuf, PathBuf) {
    let c0_template = fixture("g2_b03e_c0_approval.template.json");
    let c1_template = fixture("g2_b03e_c1_approval.template.json");
    let c0_prepare = root.join("bind/c0_prepare");
    let c0_frozen = root.join("bind/c0_frozen");
    let c0_execute = root.join("bind/c0_execute");
    let c0_signed = root.join("c0_approval.json");
    prepare_admission_offline(&c0_prepare, &c0_template, None::<&Path>).expect("bind C0 prepare");
    materialize_identity(
        &c0_template,
        &c0_prepare.join("candidate_identity.json"),
        &c0_signed,
    );
    freeze_admission_offline(&c0_frozen, &c0_prepare, &c0_signed, None::<&Path>)
        .expect("bind C0 freeze");
    execute_admission_offline(&c0_execute, &c0_frozen).expect("bind C0 execute");
    let witness: Value = serde_json::from_slice(
        &fs::read(c0_execute.join("authority_witness.json")).expect("witness"),
    )
    .expect("witness JSON");
    let c0_authority_digest = witness["authority_digest"]
        .as_str()
        .expect("C0 authority digest")
        .to_owned();

    let c1_bound = root.join("c1_prior_bound.json");
    bind_prior_commit(&c1_template, &c0_authority_digest, &c1_bound);
    let c1_prepare = root.join("bind/c1_prepare");
    let c1_signed = root.join("c1_approval.json");
    prepare_admission_offline(&c1_prepare, &c1_bound, Some(&c0_execute)).expect("bind C1 prepare");
    materialize_identity(
        &c1_bound,
        &c1_prepare.join("candidate_identity.json"),
        &c1_signed,
    );
    (c0_signed, c1_signed)
}

#[test]
fn same_entry_fault_matrix_stops_before_transport_and_reopens_fenced() {
    let output = unique_path("matrix");
    let bind_root = unique_path("matrix-bind");
    fs::create_dir_all(&bind_root).expect("bind root");
    let (c0_approval, c1_approval) = signed_approvals(&bind_root);

    let summary = run_admission_offline(&output, &c0_approval, &c1_approval).expect("B03E runner");
    assert_eq!(summary["status"], "OFFLINE_B03E_C0_C1_COMMITTED");
    assert_eq!(summary["transport_calls"], 2);
    assert_eq!(summary["external_requests"], 0);
    assert_eq!(summary["live_authorization"], false);

    let matrix: Value =
        serde_json::from_slice(&fs::read(output.join("fault_matrix.json")).expect("fault matrix"))
            .expect("fault matrix JSON");
    let cases = matrix["cases"].as_array().expect("fault cases");
    assert_eq!(cases.len(), 10);
    assert!(cases.iter().all(|case| case["passed"] == true));
    assert!(cases.iter().all(|case| case["transport_calls"] == 0));
    assert!(cases.iter().all(|case| case["external_requests"] == 0));
    assert!(cases.iter().all(|case| case["world_changed"] == false));
    assert_eq!(matrix["transport_calls_total"], 0);
    assert_eq!(matrix["external_requests_total"], 0);

    let _ = fs::remove_dir_all(output);
    let _ = fs::remove_dir_all(bind_root);
}
