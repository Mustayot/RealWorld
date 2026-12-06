#![cfg(feature = "offline-admission")]

use realworld::research_vertical_slice::prepare_reopen_canary_preflight;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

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

fn read_json(path: PathBuf) -> Value {
    serde_json::from_slice(&fs::read(path).expect("evidence bytes")).expect("evidence JSON")
}

#[test]
fn admission_canary_candidate_is_real_g2_c0_and_stops_before_post() {
    let root = test_root("g2-b03g-candidate");
    fs::create_dir_all(&root).expect("root");
    let result = prepare_reopen_canary_preflight(
        &root,
        "G2-B03G-C0-20261124",
        "SOL-G2-B03G-OFFLINE-PENDING",
        "0123456789abcdef0123456789abcdef",
        "NO_LISTENER_REPORTED",
        "sha256:b03g-test-binary-placeholder",
    )
    .expect("preflight");
    assert_eq!(result["status"], "STOP_NO_POST");
    assert_eq!(result["review_status"], "ADMISSION_PREPARED_FOR_SOL_REVIEW");

    let manifest = read_json(root.join("preflight_manifest.json"));
    assert_eq!(
        manifest["world_id"],
        "independent-g1-g2-offline-world-20261123"
    );
    assert_eq!(manifest["branch_id"], "g2-minimal-offline-branch");
    assert_eq!(manifest["npc_count"], 5);
    assert_eq!(manifest["location_count"], 3);
    assert_eq!(manifest["actor"], "npc-b");
    assert_eq!(manifest["invoke_g2_admitted_called"], false);
    assert_eq!(manifest["durable_ledger_slot_consumed"], false);
    assert_eq!(manifest["real_http_post_count"], 0);

    let oracle = read_json(root.join("role_source_oracle.json"));
    assert_eq!(oracle["principal"], "npc-b");
    assert_eq!(oracle["npc_count"], 5);
    assert_eq!(oracle["location_count"], 3);
    assert_eq!(oracle["contains_rumor_b"], true);
    assert_eq!(oracle["contains_secret_a"], false);
    assert_eq!(oracle["contains_unreachable_secret"], false);
    assert_eq!(oracle["source_receipt_present"], true);
    assert_eq!(oracle["foreign_private_ids"], serde_json::json!([]));

    let dry_run = read_json(root.join("no_network_dry_run.json"));
    assert_eq!(dry_run["status"], "STOP_NO_POST");
    assert_eq!(dry_run["invoke_g2_admitted_called"], false);
    assert_eq!(dry_run["durable_slot_consumed"], false);
    assert_eq!(dry_run["external_requests"], 0);

    let ledger = read_json(root.join("dry_run_ledger_precheck.json"));
    assert_eq!(ledger["shadow_reservation"]["state"], "RESERVED");
    assert_eq!(ledger["durable_ledger"]["slot_count"], 0);
    assert_eq!(ledger["durable_ledger_unchanged"], true);

    let route = read_json(root.join("http_entry_route.json"));
    assert_eq!(route["admission_gate"], "invoke_g2_admitted");
    assert_eq!(route["transport"], "HttpModelTransport::invoke");
    assert_eq!(
        route["authority_commit"],
        "OpenRuntime::g2_authority_commit_witness -> G2AdmissionLedger::commit_success_with_witness"
    );
    assert_eq!(route["status"], "STOP_NO_POST");
    assert_eq!(route["credential_value_included"], false);
    assert_eq!(route["actual_model_identity"], "UNKNOWN_UNVERIFIED");

    if std::env::var_os("G2_B03G_KEEP_EVIDENCE").is_none() {
        let _ = fs::remove_dir_all(root);
    } else {
        println!("b03g_candidate_evidence_root={}", root.display());
    }
}
