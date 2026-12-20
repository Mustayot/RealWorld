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
        let fixture = Self::empty(label);
        assert_success(&fixture.run("init", ""));
        fixture
    }

    fn empty(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "realworld-product-control-{label}-{}-{nonce}",
            std::process::id()
        ));
        Self(root)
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

#[test]
fn piped_play_keeps_the_existing_archive_paper_commands_and_receipts() {
    let fixture = Fixture::new("piped-paper");
    let replay = || {
        let output = fixture.run("replay", "");
        assert_success(&output);
        let replay: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(replay["live_posts"], 0);
        replay["replayed_seq"].as_u64().unwrap()
    };
    let before = replay();
    let label = fixture.run("play", "查看随身纸条\n/quit\n");
    assert_success(&label);
    assert_eq!(replay(), before);

    for input in [
        "/resume\n查看纸条\n/look all\n/quit\n",
        "/look all\n/quit\n",
    ] {
        let result = fixture.run("play", input);
        assert_success(&result);
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(
            text.contains("随身纸条的interaction applied：inspect_note"),
            "{text}"
        );
        assert!(!text.contains("你检查了随身纸条。"), "{text}");
        assert_eq!(replay(), before + 1);
    }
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
fn a_scripted_cold_return_does_not_search_for_another_save() {
    let life = Fixture::new("scripted-return");
    let missing = Fixture::empty("missing-return");
    let run = |input: &str| {
        Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
            .arg("visit")
            .output_with_input(input.as_bytes())
            .unwrap()
    };
    let before = life.run("replay", "");
    assert_success(&before);
    let missing_then_valid = format!(
        "2\n{}\n{}\n/look\n/quit\n",
        missing.0.display(),
        life.0.display(),
    );
    let refused = run(&missing_then_valid);
    assert!(!refused.status.success());
    let stdout = String::from_utf8(refused.stdout).unwrap();
    assert!(!stdout.contains("请改填"), "{stdout}");
    assert!(!stdout.contains("离线试玩"), "{stdout}");
    assert!(!missing.0.exists());

    let returned = run(&format!("2\n{}\n/look\n/quit\n", life.0.display()));
    assert_success(&returned);
    let stdout = String::from_utf8(returned.stdout).unwrap();
    assert!(stdout.contains("/resume 继续"), "{stdout}");
    let after = life.run("replay", "");
    assert_success(&after);
    assert_eq!(after.stdout, before.stdout);
}

#[test]
fn included_ferry_plays_and_reopens_without_a_world_file() {
    let work = Fixture::empty("standalone-visit");
    fs::create_dir(&work.0).unwrap();
    let visit = |args: &[&str], input: &str| {
        Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
            .current_dir(&work.0)
            .arg("visit")
            .args(args)
            .output_with_input(input.as_bytes())
            .unwrap()
    };
    let invalid = visit(&[], "3\nnot-created\n9\n");
    assert!(!invalid.status.success());
    assert!(!work.0.join("not-created").exists());

    let reserved = work.0.join("occupied");
    fs::create_dir(&reserved).unwrap();
    fs::write(reserved.join("keep"), "original").unwrap();
    let occupied = visit(&[], "3\noccupied\n1\n");
    assert!(!occupied.status.success());
    assert_eq!(
        fs::read_to_string(reserved.join("keep")).unwrap(),
        "original"
    );
    assert!(!reserved.join("session.json").exists());

    let life = Fixture(work.0.join("my ferry"));
    let first = visit(&[], "3\nmy ferry\n1\n/resume\ngo upstairs\n/quit\n");
    assert_success(&first);
    let first = String::from_utf8(first.stdout).unwrap();
    assert!(
        first.contains("你是Liv") && first.contains("Bell Loft"),
        "{first}"
    );
    let other = Fixture(work.0.join("other"));
    assert_success(&visit(&[], "3\nother\n2\n/quit\n"));
    let origin = |f: &Fixture| fs::read(f.0.join("reviewed-world.json")).unwrap();
    let official = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ferry-dawn.json");
    let explicit = Fixture(work.0.join("by path"));
    assert_success(&visit(
        &[],
        &format!("1\n{}\nby path\n1\n/quit\n", official.display()),
    ));
    assert_eq!(origin(&life), origin(&explicit));
    assert_ne!(origin(&life), origin(&other));

    let before = life.run("replay", "");
    assert_success(&before);
    let state: Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(state["player_view"]["location_id"], "loft");
    assert_eq!(state["live_posts"], 0);
    let cold = visit(&[], "2\nmy ferry\n/look\n/quit\n");
    assert_success(&cold);
    assert!(
        String::from_utf8(cold.stdout)
            .unwrap()
            .contains("Bell Loft")
    );
    assert_eq!(life.run("replay", "").stdout, before.stdout);
}

#[test]
fn paused_ferry_console_explains_how_to_resume_after_a_refused_action() {
    let life = Fixture::empty("paused-ferry");
    let opening = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ferry-dawn.json");
    let visit = |input: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
            .arg("visit")
            .output_with_input(input.as_bytes())
            .unwrap();
        assert_success(&output);
        String::from_utf8(output.stdout).unwrap()
    };
    let before_resume = "This must not be said before resuming.";
    let after_pause = "This must not be said after pausing.";
    let accepted = "You can go without me.";
    let hint = "错误：WRITER_NOT_ACTIVE\n会话已暂停；输入 /resume 恢复后，再试一次。";
    let started = visit(&format!(
        "1\n{}\n{}\n2\n/say {before_resume}\n/resume\n/say {accepted}\n/pause\n/say {after_pause}\n/quit\n",
        opening.display(),
        life.0.display(),
    ));
    assert_eq!(started.matches(hint).count(), 2, "{started}");
    assert!(started.contains(accepted), "{started}");
    assert!(!started.contains(before_resume), "{started}");
    assert!(!started.contains(after_pause), "{started}");

    let replay = || {
        let output = life.run("replay", "");
        assert_success(&output);
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let before = replay();
    let returned = visit(&format!(
        "2\n{}\n/say {before_resume}\n/look\n/quit\n",
        life.0.display(),
    ));
    assert_eq!(returned.matches(hint).count(), 1, "{returned}");
    assert!(returned.contains(accepted), "{returned}");
    assert!(!returned.contains(before_resume), "{returned}");
    assert_eq!(replay(), before);
    assert_eq!(before["live_posts"], 0);
}

#[test]
fn ferry_arrivals_show_known_onward_choices_without_an_extra_look() {
    let life = Fixture::empty("onward-ferry");
    let branch = Fixture::empty("onward-ferry-branch");
    let opening = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ferry-dawn.json");
    let input = format!(
        "1\n{}\n{}\n1\n/resume\ngo upstairs\n/fork {}\ngo wharf\n/quit\n",
        opening.display(),
        life.0.display(),
        branch.0.display(),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .arg("visit")
        .output_with_input(input.as_bytes())
        .unwrap();
    assert_success(&output);
    let text = String::from_utf8(output.stdout).unwrap();
    let (_, onward) = text.split_once("你到了 Bell Loft。").unwrap();
    let (loft, after_fork) = onward.split_once("已从这里另存一条分支。").unwrap();
    let (_, pier) = after_fork.split_once("你到了 South Pier。").unwrap();
    assert_eq!(
        loft.matches("从这里可通往 South Pier。").count(),
        1,
        "{text}"
    );
    assert!(!loft.contains("从这里可通往 Bell Loft。"), "{text}");
    assert_eq!(
        pier.matches("从这里可通往 Bell Loft。").count(),
        1,
        "{text}"
    );
    assert!(!pier.contains("从这里可通往 South Pier。"), "{text}");

    let returned = branch.run("play", "/look\n/quit\n");
    assert_success(&returned);
    let returned = String::from_utf8(returned.stdout).unwrap();
    assert!(returned.contains("你在 Bell Loft。"), "{returned}");
    assert!(returned.contains("从这里可通往 South Pier。"), "{returned}");
    for (save, place) in [(&life, "pier"), (&branch, "loft")] {
        let replay = save.run("replay", "");
        assert_success(&replay);
        let replay: Value = serde_json::from_slice(&replay.stdout).unwrap();
        assert_eq!(replay["player_view"]["location_id"], place);
        assert_eq!(replay["live_posts"], 0);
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

/// Read the structured product result, not the human-facing rendering.
fn product_result(session: &mut ProductSession, root: &Path, input: &str) -> Value {
    session.handle_line(input);
    let transcript = fs::read_to_string(root.join("transcript.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(transcript.lines().last().unwrap()).unwrap();
    assert_eq!(entry["kind"], "output");
    serde_json::from_str(entry["text"].as_str().unwrap()).unwrap()
}

#[test]
fn common_history_intervention_observation_and_replay_preflight() {
    let fixture = Fixture::new("causal-loop");
    let mut parent = ProductSession::open(&fixture.0, None).unwrap();
    let branches = ["help", "block", "control"];
    let checkpoint = product_result(&mut parent, &fixture.0, "/status");

    for branch in branches {
        let root = fixture.0.join(branch);
        let fork = product_result(
            &mut parent,
            &fixture.0,
            &format!("/fork {}", root.display()),
        );
        assert_eq!(fork["status"], "forked");
        assert_eq!(fork["common_history_open_seq"], checkpoint["open_seq"]);
        assert_eq!(
            fork["common_history_open_head_digest"],
            checkpoint["open_head_digest"]
        );
    }
    drop(parent);

    for branch in branches {
        let root = fixture.0.join(branch);
        let mut session = ProductSession::open(&root, None).unwrap();
        let before = product_result(&mut session, &root, "/status");
        let initial_view = product_result(&mut session, &root, "/look");
        let intervention = match branch {
            "help" => Some("RW4_HELP_MARKER: the registration was checked."),
            "block" => Some("RW4_BLOCK_MARKER: the registration was not checked."),
            _ => None,
        };
        if let Some(text) = intervention {
            let speech = product_result(&mut session, &root, &format!("/say {text}"));
            assert!(speech["event_id"].is_string());
            assert_eq!(speech["recipients"], json!(["npc-a"]));
            let correction = product_result(
                &mut session,
                &root,
                "/say RW4_CORRECTION_MARKER: the registration is unconfirmed.",
            );
            assert!(correction["event_id"].is_string());
            assert_ne!(speech["event_id"], correction["event_id"]);
        }
        let after_input = product_result(&mut session, &root, "/status");
        let expected_events = if intervention.is_some() { 2 } else { 0 };
        assert_eq!(
            after_input["open_seq"].as_u64().unwrap(),
            before["open_seq"].as_u64().unwrap() + expected_events
        );

        let round = product_result(&mut session, &root, "/wait");
        assert_eq!(round["actors_stepped"], 5);
        assert_eq!(round["real_post_count"], 0);
        assert!(
            round["actor_outcomes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|outcome| outcome["authority"]["event_id"].is_string())
        );
        let evidence = root.join("evidence");
        let mut actor_requests = Vec::new();
        for entry in fs::read_dir(&evidence).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy();
            if name.ends_with("-ActorIntent.request.json") {
                actor_requests.push((name.into_owned(), fs::read_to_string(path).unwrap()));
            }
        }
        assert_eq!(actor_requests.len(), 5);
        for (name, request) in actor_requests {
            let recipient = name.contains("-npc-a-");
            assert_eq!(
                request.contains("RW4_HELP_MARKER"),
                recipient && branch == "help",
                "{branch}: {name}"
            );
            assert_eq!(
                request.contains("RW4_BLOCK_MARKER"),
                recipient && branch == "block",
                "{branch}: {name}"
            );
            assert_eq!(
                request.contains("RW4_CORRECTION_MARKER"),
                recipient && intervention.is_some(),
                "{branch}: {name}"
            );
        }
        let view = product_result(&mut session, &root, "/look");
        assert_eq!(
            view["view"]["location_id"], initial_view["view"]["location_id"],
            "an NPC round must not move the player"
        );
        let active = product_result(&mut session, &root, "/status");
        assert!(active["open_seq"].as_u64().unwrap() > after_input["open_seq"].as_u64().unwrap());
        assert_eq!(
            product_result(&mut session, &root, "/pause")["status"],
            "paused"
        );
        drop(session);

        let paused = snapshot(&root);
        let mut reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(
            product_result(&mut reopened, &root, "/wait")["error"],
            "WRITER_NOT_ACTIVE"
        );
        assert_same_history(&paused, &snapshot(&root));
        let replay = realworld::product_demo::replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["replayed_seq"], active["open_seq"]);
        assert_eq!(replay["player_view"], view["view"]);
        assert_eq!(
            product_result(&mut reopened, &root, "/resume")["status"],
            "running"
        );
        let resumed = product_result(&mut reopened, &root, "/status");
        assert_eq!(resumed["open_seq"], active["open_seq"]);
        assert_eq!(resumed["next_step"], active["next_step"]);
        let continued = product_result(&mut reopened, &root, "/wait");
        assert_eq!(continued["actors_stepped"], 5);
        assert_eq!(continued["real_post_count"], 0);
        for outcome in continued["actor_outcomes"].as_array().unwrap() {
            assert_ne!(outcome["decision"]["kind"], "error", "{branch}: {outcome}");
            assert_eq!(
                outcome["mind_update"]["status"], "committed",
                "{branch}: {outcome}"
            );
        }
        let final_view = product_result(&mut reopened, &root, "/look");
        let final_status = product_result(&mut reopened, &root, "/status");
        assert!(final_status["open_seq"].as_u64().unwrap() > resumed["open_seq"].as_u64().unwrap());
        assert_eq!(
            product_result(&mut reopened, &root, "/quit")["status"],
            "closed"
        );
        drop(reopened);
        let replay = realworld::product_demo::replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["replayed_seq"], final_status["open_seq"]);
        assert_eq!(replay["player_view"], final_view["view"]);
    }
}

#[path = "product_session_lifecycle/reviewed.rs"]
mod reviewed;

#[path = "product_session_lifecycle/creation.rs"]
mod creation;

#[path = "product_session_lifecycle/attribution.rs"]
mod attribution;
#[path = "product_session_lifecycle/source_comparison.rs"]
mod source_comparison;
