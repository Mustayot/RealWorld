#[path = "support/managed_child.rs"]
mod managed_child;

use managed_child::BoundedCommand;
use realworld::product_demo::ProductSession;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "realworld-product-control-{label}-{}-{nonce}",
            std::process::id()
        ));
        let fixture = Self(root);
        assert_success(&fixture.run("init", ""));
        fixture
    }

    fn run(&self, verb: &str, input: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
            .args([verb, "--session"])
            .arg(&self.0)
            .output_with_input(input.as_bytes())
            .unwrap()
    }

    fn fault_world_pause(&self, value: u8) {
        let conn = Connection::open(self.0.join("open.sqlite")).unwrap();
        let initial_epoch = metadata(
            &conn,
            "SELECT value FROM open_v1_meta WHERE key=?1",
            "run_epoch",
        )
        .parse::<u64>()
        .unwrap();
        // Ignore the writer-open INSERT OR IGNORE of the paused default.
        // A real control transition writes its new epoch before the pause bit,
        // in the same transaction.
        conn.execute_batch(&format!(
            "CREATE TRIGGER abort_product_control BEFORE INSERT ON open_v1_meta
             WHEN NEW.key='paused' AND NEW.value='{value}'
             AND (SELECT value FROM open_v1_meta WHERE key='run_epoch') <> '{initial_epoch}'
             BEGIN SELECT RAISE(ABORT, 'synthetic control fault'); END;"
        ))
        .unwrap();
    }

    fn remove_fault(&self) {
        let conn = Connection::open(self.0.join("open.sqlite")).unwrap();
        conn.execute_batch("DROP TRIGGER abort_product_control")
            .unwrap();
    }

    fn assert_repeated_recovery(&self, closed: bool) -> Value {
        let mut previous = None;
        for _ in 0..2 {
            drop(ProductSession::open(&self.0, None).unwrap());
            let current = snapshot(&self.0);
            assert_eq!(current["world_paused"], "1");
            assert_eq!(current["research_paused"], "1");
            assert_eq!(current["research_closed"], if closed { "1" } else { "0" });
            assert_eq!(current["world_epoch"], current["research_epoch"]);
            assert_eq!(current["cursor"]["paused"], true);
            assert_eq!(current["cursor"]["clean_stop"], closed);
            assert!(!self.0.join("product_control.json").exists());
            assert_success(&self.run("replay", ""));
            if let Some(previous) = &previous {
                assert_eq!(previous, &current);
            }
            previous = Some(current);
        }
        previous.unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_storage_failure(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stdout.contains("STORAGE_ERROR")
            && stderr.contains("STORAGE_ERROR"),
        "expected command failure; status: {}; stdout: {stdout}; stderr: {stderr}",
        output.status
    );
}

fn metadata(conn: &Connection, query: &str, key: &str) -> String {
    conn.query_row(query, [key], |row| row.get(0)).unwrap()
}

fn count(conn: &Connection, query: &str) -> i64 {
    conn.query_row(query, [], |row| row.get(0)).unwrap()
}

fn snapshot(root: &Path) -> Value {
    let world = Connection::open(root.join("open.sqlite")).unwrap();
    let research = Connection::open(root.join("research.sqlite")).unwrap();
    let world_meta = "SELECT value FROM open_v1_meta WHERE key=?1";
    let research_meta = "SELECT value FROM open_research_v2_meta WHERE key=?1";
    let head: Value =
        serde_json::from_str(&metadata(&research, research_meta, "head_json")).unwrap();
    let projection: String = world
        .query_row(
            "SELECT json FROM open_v1_projections WHERE id=0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let cursor: Value =
        serde_json::from_slice(&fs::read(root.join("cursor.json")).unwrap()).unwrap();
    let slots: Value =
        serde_json::from_slice(&fs::read(root.join("product_slots.json")).unwrap()).unwrap();
    json!({
        "world_epoch": metadata(&world, world_meta, "run_epoch"),
        "research_epoch": metadata(&research, research_meta, "run_epoch"),
        "world_paused": metadata(&world, world_meta, "paused"),
        "research_paused": metadata(&research, research_meta, "paused"),
        "research_closed": metadata(&research, research_meta, "closed"),
        "research_reason": metadata(&research, research_meta, "pause_reason"),
        "research_record_seq": head["record_seq"],
        "research_record_digest": head["record_digest"],
        "world_projection": projection,
        "events": count(&world, "SELECT COUNT(*) FROM open_v1_events"),
        "pause_audits": count(&world, "SELECT COUNT(*) FROM open_v1_audit WHERE id LIKE 'audit-control-pause-%'"),
        "reopen_audits": count(&world, "SELECT COUNT(*) FROM open_v1_audit WHERE id LIKE 'audit-control-reopen-%'"),
        "research_calls": count(&research, "SELECT COUNT(*) FROM open_research_v2_calls"),
        "cursor": cursor,
        "slots": slots,
    })
}

fn assert_same_history(before: &Value, after: &Value) {
    for key in [
        "world_projection",
        "events",
        "research_record_seq",
        "research_record_digest",
        "research_calls",
        "slots",
    ] {
        assert_eq!(before[key], after[key], "{key} changed during control");
    }
}

#[test]
fn cli_quit_failure_recovers_closed_without_repeating_durable_effects() {
    let fixture = Fixture::new("quit");
    let before = snapshot(&fixture.0);
    fixture.fault_world_pause(1);
    assert_storage_failure(&fixture.run("play", "/quit\n"));
    let interrupted = snapshot(&fixture.0);
    assert_eq!(interrupted["research_paused"], "1");
    assert_eq!(interrupted["research_reason"], "product_quit");
    assert_eq!(interrupted["world_paused"], "0");
    assert!(fixture.0.join("product_control.json").is_file());
    assert_same_history(&before, &interrupted);
    assert_success(&fixture.run("replay", ""));
    fixture.remove_fault();
    let recovered = fixture.assert_repeated_recovery(true);
    assert_eq!(recovered["world_epoch"], interrupted["research_epoch"]);
    assert_eq!(recovered["pause_audits"], 1);
    assert_same_history(&before, &recovered);
    assert_success(&fixture.run("play", "/resume\n/say recovery-check\n/quit\n"));
    let after = snapshot(&fixture.0);
    assert_eq!(
        after["events"].as_u64().unwrap(),
        before["events"].as_u64().unwrap() + 1
    );
    assert_success(&fixture.run("replay", ""));
}

#[test]
fn cli_resume_failure_recovers_paused_and_requires_a_new_resume() {
    let fixture = Fixture::new("resume");
    assert_success(&fixture.run("play", "/quit\n"));
    let before = snapshot(&fixture.0);
    fixture.fault_world_pause(0);
    assert_storage_failure(&fixture.run("play", "/resume\n/say must-not-run\n/quit\n"));
    let interrupted = snapshot(&fixture.0);
    assert_eq!(interrupted["research_paused"], "0");
    assert_eq!(interrupted["world_paused"], "1");
    assert!(fixture.0.join("product_control.json").is_file());
    assert_same_history(&before, &interrupted);
    fixture.remove_fault();
    let recovered = fixture.assert_repeated_recovery(false);
    assert_eq!(recovered["research_reason"], "product_interrupted_resume");
    assert_eq!(recovered["pause_audits"], before["pause_audits"]);
    assert_eq!(recovered["reopen_audits"], before["reopen_audits"]);
    assert_same_history(&before, &recovered);
    assert_success(&fixture.run("play", "/resume\n/say recovery-check\n/quit\n"));
    let after = snapshot(&fixture.0);
    assert_eq!(
        after["events"].as_u64().unwrap(),
        before["events"].as_u64().unwrap() + 1
    );
    assert_success(&fixture.run("replay", ""));
}

#[test]
fn cli_quit_audit_failure_rolls_back_the_world_pause_and_epoch() {
    let fixture = Fixture::new("quit-audit");
    let before = snapshot(&fixture.0);
    let world = Connection::open(fixture.0.join("open.sqlite")).unwrap();
    world
        .execute_batch(
            "CREATE TRIGGER abort_product_control BEFORE INSERT ON open_v1_audit
             WHEN NEW.id LIKE 'audit-control-pause-%'
             AND (SELECT value FROM open_v1_meta WHERE key='paused') = '1'
             AND NEW.id = 'audit-control-pause-' ||
                 (SELECT value FROM open_v1_meta WHERE key='run_epoch')
             BEGIN SELECT RAISE(ABORT, 'synthetic control audit fault'); END;",
        )
        .unwrap();
    drop(world);

    assert_storage_failure(&fixture.run("play", "/quit\n"));
    let interrupted = snapshot(&fixture.0);
    assert_eq!(interrupted["research_reason"], "product_quit");
    assert_eq!(interrupted["research_paused"], "1");
    assert_eq!(interrupted["world_paused"], "0");
    let epoch = |key: &str| interrupted[key].as_str().unwrap().parse::<u64>().unwrap();
    assert_eq!(epoch("world_epoch") + 1, epoch("research_epoch"));
    assert_eq!(interrupted["pause_audits"], before["pause_audits"]);
    assert_eq!(interrupted["cursor"], before["cursor"]);
    assert_same_history(&before, &interrupted);
    let intent_path = fixture.0.join("product_control.json");
    let intent = fs::read(&intent_path).unwrap();

    let writer_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(fixture.0.join("product_writer.lock"))
        .unwrap();
    writer_lock.try_lock().unwrap();
    let refused = fixture.run("play", "/status\n");
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("WRITER_NOT_ACTIVE"), "{stderr}");
    assert_success(&fixture.run("replay", ""));
    assert_eq!(snapshot(&fixture.0), interrupted);
    assert_eq!(fs::read(&intent_path).unwrap(), intent);
    drop(writer_lock);

    fixture.remove_fault();
    let recovered = fixture.assert_repeated_recovery(true);
    assert_eq!(recovered["world_epoch"], interrupted["research_epoch"]);
    assert_eq!(recovered["pause_audits"], 1);
    assert_same_history(&before, &recovered);
}
