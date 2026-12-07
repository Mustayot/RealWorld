#![cfg(feature = "offline-admission")]

use realworld::research_vertical_slice::run_commit_witness_offline;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_path(label: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("g2-b03d-{label}-{}-{stamp}", std::process::id()))
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("g2_b03d_synthetic_approval.json")
}

#[test]
fn admission_runtime_entry_entry_closes_world_transport_authority_and_reopen() {
    let output = unique_path("runtime-entry");
    let summary = run_commit_witness_offline(&output, fixture()).expect("offline B03D runner");
    assert_eq!(summary["status"], "OFFLINE_AUTHORITY_WITNESS_COMMITTED");
    assert_eq!(summary["transport_calls"], 1);
    assert_eq!(summary["external_requests"], 0);
    assert_eq!(summary["real_model_calls"], 0);

    let witness: Value = serde_json::from_slice(
        &fs::read(output.join("authority_witness.json")).expect("witness evidence"),
    )
    .expect("witness JSON");
    assert_eq!(witness["event_id"], "open-event-2");
    assert_eq!(witness["slot"], "C0");

    let reopen: Value = serde_json::from_slice(
        &fs::read(output.join("reopen_evidence.json")).expect("reopen evidence"),
    )
    .expect("reopen JSON");
    assert_eq!(reopen["ledger"]["slot_state"], "COMMITTED");
    assert_eq!(reopen["research_sqlite_call_count"], 1);
}

#[test]
fn admission_runtime_entry_mutated_approval_actor_stops_before_runtime_or_transport() {
    let approval = unique_path("mutated-approval.json");
    let output = unique_path("mutated-output");
    let mut value: Value =
        serde_json::from_slice(&fs::read(fixture()).expect("fixture")).expect("fixture JSON");
    value["actor"] = Value::String("npc-forged".into());
    fs::write(
        &approval,
        serde_json::to_vec_pretty(&value).expect("mutated fixture JSON"),
    )
    .expect("write mutated approval");

    let error = run_commit_witness_offline(&output, approval).expect_err("forged actor must stop");
    assert_eq!(error.code(), "G2_ADMISSION_STOP_SYNTHETIC_APPROVAL_INVALID");
    assert!(!output.join("ledger.sqlite").exists());
}
