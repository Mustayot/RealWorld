//! Exercise real console input and timeout dispatch with a credential-free
//! responder. The actor policy is a fixture, not evidence of autonomy.
use super::fixture::{Workspace, bind, cli, event_bytes, events, replay};
use super::managed_child::BoundedCommand;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[track_caller]
fn eventually(mut seen: impl FnMut() -> bool) {
    // A fixed round performs ten loopback operations and durable writes.
    // Allow for loaded CI runners without changing the response-window
    // observation intervals or the managed child's overall deadline.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !seen() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the console"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn console_reserves_no_next_actor_while_player_can_respond() {
    for (manual, delivery) in [(true, false), (true, true), (false, false), (false, true)] {
        let scratch = Workspace::new();
        let world = scratch.0.join("world");
        cli(&world, "init", "", false);
        if delivery {
            // The archive key initially belongs to the archivist. This test
            // uses the ordinary typed transfer and recipient's v4 receipt.
            assert_eq!(replay(&world)["live_posts"], 0);
        }
        let server = bind(&world, 8, move |wire| {
            let task = &wire.task()["task"];
            let actor = wire.actor();
            if task["schema"] == "realworld-demo.mind-update/1" {
                return json!({"schema":"realworld-demo.mind-update/1","actor_id":actor,
                    "interpretation":"Observe only the recorded experience.","current_goal":"Follow up when invited.",
                    "strategy":"Respect documented custody.","personality":"Unchanged.",
                    "beliefs":[],"relationships":[],"completed_items":[],"unresolved_questions":[],
                    "source_receipt_refs":task["source_receipt_refs"]});
            }
            match (actor, wire.input(), delivery) {
                ("npc-a", None, true) => json!({"kind":"act","action":{
                    "kind":"TRANSFER","item_id":"archive-key","to_actor_id":"player"}}),
                ("npc-a", None, false) => {
                    json!({"kind":"speak","text":"The notice requires your choice."})
                }
                ("player", Some(input), _) => {
                    assert_eq!(input, "Please explain what I can verify before I decide.");
                    json!({"kind":"act","action":{"kind":"COMMUNICATE","recipient_ids":["npc-a"],
                        "channel":"speech","speech_text":input},"player_choice":{"speech":input,"channel":"speech","listeners":["npc-a"]}})
                }
                _ => json!({"kind":"idle"}),
            }
        });
        let mut child = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
            .args(["play", "--session"])
            .arg(&world)
            .arg("--config")
            .arg(world.join("test-profile.json"))
            .stdin(Stdio::piped())
            .spawn_bounded()
            .unwrap();
        let mut stdin = child.take_stdin().unwrap();
        if manual {
            // Dispatch treats trailing whitespace like every other command.
            writeln!(stdin, "/step  ").unwrap();
        }
        let notice = if delivery {
            "收到 archive-key"
        } else {
            "The notice requires your choice."
        };
        let stdout = || String::from_utf8_lossy(&child.captured_output().unwrap().0).into_owned();
        eventually(|| stdout().contains(notice));
        assert_eq!(server.request_count(), 2, "actor and its own mind only");
        writeln!(stdin, "/look").unwrap();
        eventually(|| stdout().matches(notice).count() >= 2);
        thread::sleep(Duration::from_millis(2400)); // longer than one background interval
        assert_eq!(
            server.request_count(),
            2,
            "manual={manual}, delivery={delivery}: {}",
            stdout()
        );

        writeln!(stdin, "/quit").unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let stopped = replay(&world);
        assert_eq!(stopped["live_posts"], 0);

        let mut reopen = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
            .args(["play", "--session"])
            .arg(&world)
            .arg("--config")
            .arg(world.join("test-profile.json"))
            .stdin(Stdio::piped())
            .spawn_bounded()
            .unwrap();
        let mut stdin = reopen.take_stdin().unwrap();
        writeln!(stdin, "/look").unwrap();
        eventually(|| {
            String::from_utf8_lossy(&reopen.captured_output().unwrap().0).contains(notice)
        });
        thread::sleep(Duration::from_millis(2400));
        assert_eq!(
            server.request_count(),
            2,
            "closed world must reopen stopped"
        );
        write!(stdin, "/resume\n/look\n").unwrap();
        eventually(|| {
            String::from_utf8_lossy(&reopen.captured_output().unwrap().0).contains("running")
        });
        thread::sleep(Duration::from_millis(2400));
        assert_eq!(
            server.request_count(),
            2,
            "resume did not answer or waive the exchange"
        );
        write!(
            stdin,
            "Please explain what I can verify before I decide.\n/quit\n"
        )
        .unwrap();
        drop(stdin);
        let out = reopen.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let resumed = replay(&world);
        assert_eq!(
            server.request_count(),
            3,
            "only the explicit free-form reply sends"
        );
        let seq = |v: &Value| v["replayed_seq"].as_u64().unwrap();
        assert_eq!(seq(&resumed), seq(&stopped) + 1);
        assert_eq!(resumed["live_posts"], 0);
    }
}

#[test]
fn private_activity_does_not_invent_a_visible_response_window() {
    let scratch = Workspace::new();
    let world = scratch.0.join("world");
    cli(&world, "init", "", false);
    let server = bind(&world, 4, |wire| {
        let task = &wire.task()["task"];
        let actor = wire.actor();
        if task["schema"] == "realworld-demo.mind-update/1" {
            json!({"schema":"realworld-demo.mind-update/1","actor_id":actor,
                "interpretation":"Unshared task.","current_goal":"Private-activity-marker",
                "strategy":"Continue only if useful.","personality":"Unchanged.",
                "beliefs":[],"relationships":[],"completed_items":[],"unresolved_questions":[],
                "source_receipt_refs":task["source_receipt_refs"]})
        } else if actor == "npc-a" {
            json!({"kind":"act","action":{"kind":"MOVE","destination_id":"loc-mirror"}})
        } else {
            assert!(!wire.contains("Private-activity-marker"));
            json!({"kind":"idle"})
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["play", "--session"])
        .arg(&world)
        .arg("--config")
        .arg(world.join("test-profile.json"))
        .stdin(Stdio::piped())
        .spawn_bounded()
        .unwrap();
    let mut stdin = child.take_stdin().unwrap();
    writeln!(stdin, "/step").unwrap();
    // The unseen move and the actor's private cognition do not claim the player's
    // attention. Exactly one further automatic decision fits the fixture cap.
    eventually(|| server.request_count() >= 4);
    writeln!(stdin, "/quit").unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("暂无新的可见消息"));
    assert!(!stdout.contains("Private-activity-marker"));
    let committed = events(&event_bytes(&world));
    let move_event = committed
        .iter()
        .find(|event| {
            event["actor_ref_or_none"] == "npc-a"
                && event["normalized_changes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|change| {
                        change["data"]["predicate"] == "position_changed"
                            && change["data"]["object"]["value"] == "loc-mirror"
                    })
        })
        .expect("the invisible move must have committed");
    assert!(
        !move_event["visibility_receipt_observers"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v == "player")
    );
    assert!(
        !replay(&world)["player_view"]
            .to_string()
            .contains("Private-activity-marker")
    );
    assert_eq!(server.request_count(), 4);
}

#[test]
fn clarification_holds_the_console_until_the_player_replies() {
    let scratch = Workspace::new();
    let world = scratch.0.join("world");
    cli(&world, "init", "", false);
    let input = "I want to act on the unresolved arrangement.";
    let clue = "Which arrangement do you mean?";
    let reply = "Please ask the archivist about the second reader.";
    let server = bind(&world, 4, move |wire| match (wire.actor(), wire.input()) {
        ("player", Some(line)) if line == input => json!({"kind":"clarify","text":clue}),
        ("player", Some(line)) if line == reply => json!({"kind":"act","action":{
                "kind":"COMMUNICATE","recipient_ids":["npc-a"],"channel":"speech","speech_text":reply},"player_choice":{"speech":reply,"channel":"speech","listeners":["npc-a"]}}),
        _ => json!({"kind":"idle"}),
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["play", "--session"])
        .arg(&world)
        .arg("--config")
        .arg(world.join("test-profile.json"))
        .stdin(Stdio::piped())
        .spawn_bounded()
        .unwrap();
    let mut stdin = child.take_stdin().unwrap();
    writeln!(stdin, "{input}").unwrap();
    let stdout = || String::from_utf8_lossy(&child.captured_output().unwrap().0).into_owned();
    eventually(|| stdout().contains(clue));
    assert_eq!(server.request_count(), 1);
    writeln!(stdin, "/look").unwrap();
    eventually(|| stdout().contains("你在"));
    thread::sleep(Duration::from_millis(2600));
    assert_eq!(
        server.request_count(),
        1,
        "the question still needs an answer"
    );
    write!(stdin, "{reply}\n/quit\n").unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(server.request_count(), 2);
    let committed = events(&event_bytes(&world));
    let last = committed.last().unwrap();
    assert_eq!(last["actor_ref_or_none"], "player");
    assert!(last["normalized_changes"].to_string().contains(reply));
    assert_eq!(replay(&world)["live_posts"], 0);
}

#[test]
fn resumed_round_still_holds_a_new_player_notice() {
    let scratch = Workspace::new();
    let world = scratch.0.join("world");
    cli(&world, "init", "", false);
    let clue = "Please choose a time for the newly offered review.";
    let server = bind(&world, 14, move |wire| {
        let task = &wire.task()["task"];
        let actor = wire.actor();
        if task["schema"] == "realworld-demo.mind-update/1" {
            return json!({"schema":"realworld-demo.mind-update/1","actor_id":actor,
                "interpretation":"Observe only the recorded experience.","current_goal":"Follow up when invited.",
                "strategy":"Keep sources scoped.","personality":"Unchanged.",
                "beliefs":[],"relationships":[],"completed_items":[],"unresolved_questions":[],
                "source_receipt_refs":task["source_receipt_refs"]});
        }
        if actor == "npc-a" {
            json!({"kind":"speak","text":clue})
        } else {
            json!({"kind":"idle"})
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["play", "--session"])
        .arg(&world)
        .arg("--config")
        .arg(world.join("test-profile.json"))
        .stdin(Stdio::piped())
        .spawn_bounded()
        .unwrap();
    let mut stdin = child.take_stdin().unwrap();
    let stdout = || String::from_utf8_lossy(&child.captured_output().unwrap().0).into_owned();
    writeln!(stdin, "/pause").unwrap();
    eventually(|| stdout().contains("paused"));
    assert_eq!(server.request_count(), 0);
    // Resume is an explicit continuation, not standing permission to ignore the
    // next observation. A requested /wait still completes its fixed round.
    write!(stdin, "/resume\n/wait\n").unwrap();
    eventually(|| stdout().contains(clue));
    assert_eq!(
        server.request_count(),
        10,
        "five decisions and five mind calls"
    );
    writeln!(stdin, "/status").unwrap();
    eventually(|| stdout().contains("世界序号"));
    thread::sleep(Duration::from_millis(2600));
    assert_eq!(
        server.request_count(),
        10,
        "no next timer reservation after notice"
    );
    writeln!(stdin, "/quit").unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stopped = replay(&world);
    assert_eq!(stopped["live_posts"], 0);
    assert!(stopped["player_view"].to_string().contains(clue));
    assert_eq!(server.request_count(), 10);
}
