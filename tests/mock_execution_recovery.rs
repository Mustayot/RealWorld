#[path = "support/managed_child.rs"]
mod managed_child;

use managed_child::BoundedCommand;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn inspect(root: &Path) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_open-execution-crash-probe"))
        .arg("inspect")
        .arg("--output")
        .arg(root)
        .output_bounded()
        .expect("run offline inspection");
    assert!(
        output.status.success(),
        "inspect failed with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("parse offline inspection")
}

fn verify_recovery(
    fault: &str,
    run_state: &str,
    stop_reason: &str,
    call_state: Option<&str>,
    committed_events: u64,
) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "realworld-mock-recovery-{}-{stamp}-{fault}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create isolated probe directory");

    let crash = Command::new(env!("CARGO_BIN_EXE_open-execution-crash-probe"))
        .args(["crash", "--fault", fault, "--output"])
        .arg(&root)
        .output_bounded()
        .expect("run crash probe");
    assert_eq!(
        crash.status.code(),
        Some(97),
        "{fault} did not reach the crash cut: {}",
        String::from_utf8_lossy(&crash.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&crash.stdout).trim(),
        format!("fault={fault} exit=97")
    );

    let recovered = inspect(&root);
    let evidence = &recovered["evidence"];
    let rows = &evidence["rows"];
    let calls = evidence["calls"].as_array().expect("call evidence");
    let journal = evidence["journal"].as_array().expect("stop journal");
    let expected_calls = u64::from(call_state.is_some());
    assert_eq!(recovered["run_id"], "probe-run");
    assert_eq!(recovered["state"], run_state);
    assert_eq!(recovered["stop_reason"], stop_reason);
    assert_eq!(recovered["real_model_calls"], 0);
    assert_eq!(recovered["billing"], "mock_zero");
    assert_eq!(recovered["in_flight"], 0);
    assert_eq!(recovered["issued_calls"], expected_calls);
    assert_eq!(recovered["unknown_call_ids"], expected_calls);
    assert_eq!(rows["execution_calls"], expected_calls);
    assert_eq!(calls.len(), expected_calls as usize);
    if let Some(state) = call_state {
        assert_eq!(calls[0]["call_state"], state);
    }
    assert_eq!(rows["events"], committed_events);
    assert_eq!(rows["receipts"], committed_events);
    assert_eq!(rows["outbox"], committed_events);
    assert_eq!(evidence["meta"]["paused"], "1");
    assert_eq!(evidence["dispatch"]["state"], "CLOSED");
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0]["operation_kind"], "stop");
    assert_eq!(journal[0]["state"], "cleaned");

    assert_eq!(inspect(&root), recovered, "reopen must be idempotent");
    fs::remove_dir_all(root).expect("remove probe directory");
}

#[test]
fn recovery_fences_the_issued_call() {
    verify_recovery(
        "after-call",
        "paused_recovery",
        "recovery",
        Some("outcome_unknown"),
        0,
    );
}

#[test]
fn recovery_does_not_commit_the_stored_response() {
    verify_recovery(
        "after-response",
        "paused_recovery",
        "recovery",
        Some("invalidated"),
        0,
    );
}

#[test]
fn recovery_preserves_the_already_committed_event() {
    verify_recovery(
        "after-admission",
        "stopped",
        "storage_integrity",
        Some("invalidated"),
        1,
    );
}

#[test]
fn recovery_finishes_dispatch_cleanup_after_manual_stop() {
    verify_recovery("after-stop", "stopped", "manual_stop", None, 0);
}
