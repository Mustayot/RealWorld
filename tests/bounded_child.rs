#[path = "support/managed_child.rs"]
mod managed_child;

use managed_child::ManagedChild;
use std::io;
use std::process::Command;
use std::time::Duration;

#[test]
fn child_guard_harness() {
    match std::env::var("RW_CHILD_GUARD_TEST").as_deref() {
        Ok("stall") => std::thread::sleep(Duration::from_secs(60)),
        Ok("output") => {
            println!("guard-stdout");
            eprintln!("guard-stderr");
        }
        _ => {}
    }
}

fn child_command(mode: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .args(["--exact", "child_guard_harness", "--nocapture"])
        .env("RW_CHILD_GUARD_TEST", mode);
    command
}

#[test]
fn child_guard_timeout_is_not_an_exit_status() {
    let child = ManagedChild::spawn_with_budget(
        &mut child_command("stall"),
        Duration::from_secs(1),
    )
    .expect("spawn");
    let error = child.wait_with_output().expect_err("timeout must fail");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn child_guard_preserves_output_and_exit_status() {
    let output = ManagedChild::spawn(&mut child_command("output"))
        .expect("spawn")
        .wait_with_output()
        .expect("output");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("guard-stdout"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("guard-stderr"));
}
