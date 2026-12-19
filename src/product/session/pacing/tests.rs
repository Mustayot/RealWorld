//! An injected monotonic clock, real sessions and public-safe scripted decisions.
//! The synthetic policy does not establish human playability or model quality.
use super::super::{PlayEvent, consequence_tests, replay_session, role_tests, tests::test_session};
use super::*;
use serde_json::{Value, json};
use std::fs;

fn fixture(session: &mut ProductSession) -> Clock {
    session.aside_receipts = Some(Default::default());
    Clock::new(
        Instant::now(),
        session.scene().unwrap().pending,
        Pace::Normal,
    )
}

fn step(clock: &mut Clock, session: &mut ProductSession, reply: Value) -> String {
    let before = session.cursor.next_step;
    consequence_tests::next_player(reply);
    let output = clock.tick(session, clock.next).unwrap().unwrap_or_default();
    assert_eq!(session.cursor.next_step, before + 1, "{output}");
    clock.rearm(clock.next);
    output
}

#[test]
fn clock_controls_reject_arguments_without_settling_a_transition() {
    let (root, mut session) = test_session("clock-control-arguments");
    let mut clock = fixture(&mut session);
    let running = session.status().unwrap();
    let (output, quit) = clock.line(&mut session, "/pause later").unwrap();
    assert_eq!(output, "/pause 不接受参数。");
    assert!(!quit);
    assert_eq!(session.status().unwrap(), running);

    clock.line(&mut session, "/pause").unwrap();
    let paused = session.status().unwrap();
    assert!(session.cursor.paused);
    clock.held = true;
    for command in ["/resume tomorrow", "/quit later"] {
        let (output, quit) = clock.line(&mut session, command).unwrap();
        assert!(output.contains("不接受参数"), "{output}");
        assert!(!quit && clock.held && !session.control_fenced);
        assert_eq!(session.status().unwrap(), paused);
    }
    assert!(clock.tick(&mut session, clock.next).unwrap().is_none());
    assert_eq!(session.status().unwrap(), paused);

    clock.line(&mut session, "\u{feff} /resume  \r\n").unwrap();
    assert!(!session.cursor.paused);
    assert_eq!(session.status().unwrap()["open_seq"], paused["open_seq"]);
    assert!(clock.line(&mut session, "/quit").unwrap().1);
    drop(session);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ordinary_terminal_step_rejects_arguments_without_advancing() {
    let (root, mut session) = test_session("clock-step-arguments");
    session.interactive_terminal = true;
    let mut clock = fixture(&mut session);
    clock.held = true;
    let status = session.status().unwrap();
    let projection = session.runtime.projection().unwrap();
    let next_step = session.cursor.next_step;
    let pending = session.cursor.pending_interpretation;
    for input in ["/step 0", "/step tomorrow"] {
        let (output, quit) = clock.line(&mut session, input).unwrap();
        assert_eq!(output, "未推进。/step 不接受参数；请输入 /step。");
        assert!(!quit && clock.held);
        assert_eq!(session.status().unwrap(), status);
        assert_eq!(session.runtime.projection().unwrap(), projection);
        assert_eq!(session.cursor.pending_interpretation, pending);
    }

    let (output, quit) = clock.line(&mut session, " /step  \r\n").unwrap();
    assert!(!quit && !output.contains("不接受参数"), "{output}");
    assert_eq!(session.cursor.next_step, next_step + 1);
    assert!(clock.line(&mut session, "/quit").unwrap().1);
    drop(session);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();

    let (root, mut piped) = test_session("piped-step-arguments");
    let mut clock = fixture(&mut piped);
    let next_step = piped.cursor.next_step;
    let (output, quit) = clock.line(&mut piped, "/step 0").unwrap();
    assert!(!quit && !output.contains("不接受参数"), "{output}");
    assert_eq!(piped.cursor.next_step, next_step + 1);
    assert!(clock.line(&mut piped, "/quit").unwrap().1);
    drop(piped);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn paused_step_is_reported_without_repeating_old_observations() {
    let (root, mut session) = test_session("clock-paused-step");
    let old_arrival = "你到了 阅览室";
    assert!(session.handle_line("go 阅览室").contains(old_arrival));
    let mut clock = fixture(&mut session);
    clock.line(&mut session, "/pause").unwrap();
    let before = session.runtime.projection().unwrap();
    let before_slot = session.cursor.next_step;

    let (piped, _) = clock.line(&mut session, "/step").unwrap();
    assert!(piped.contains(old_arrival), "{piped}");
    session.interactive_terminal = true;
    let (paused, quit) = clock.line(&mut session, "/step").unwrap();
    assert!(!quit && paused.contains("本次没有推进") && paused.contains("/resume"));
    assert!(!paused.contains(old_arrival), "{paused}");
    let (look, _) = clock.line(&mut session, "/look").unwrap();
    assert!(look.contains(old_arrival), "{look}");
    assert_eq!(session.runtime.projection().unwrap(), before);
    assert_eq!(session.cursor.next_step, before_slot);

    let (resumed, _) = clock.line(&mut session, "/resume").unwrap();
    assert!(resumed.contains("running"), "{resumed}");
    let (step, _) = clock.line(&mut session, "/step").unwrap();
    assert!(!step.contains("本次没有推进"), "{step}");
    assert_eq!(session.cursor.next_step, before_slot + 1);

    assert!(clock.line(&mut session, "/quit").unwrap().1);
    drop(session);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn interactive_cold_entry_does_not_advance_before_explicit_resume() {
    let (root, original) = test_session("clock-cold-entry");
    // Dropping an active writer is not a clean /quit.
    let before = original.runtime.projection().unwrap();
    drop(original);
    let mut session = ProductSession::open(&root, None).unwrap();
    assert!(!session.cursor.paused);

    // A pipe retains the existing control policy.
    pause_ordinary_terminal_entry(&mut session).unwrap();
    assert!(!session.cursor.paused);

    session.interactive_terminal = true;
    pause_ordinary_terminal_entry(&mut session).unwrap();
    assert!(session.cursor.paused && session.host.is_paused());
    let mut clock = fixture(&mut session);
    assert!(clock.tick(&mut session, clock.next).unwrap().is_none());
    let (look, quit) = clock.line(&mut session, "/look").unwrap();
    assert!(!quit && look.contains("你在 "), "{look}");
    assert!(clock.tick(&mut session, clock.next).unwrap().is_none());
    assert_eq!(session.runtime.projection().unwrap(), before);

    let (resumed, quit) = clock.line(&mut session, "/resume").unwrap();
    assert!(!quit && resumed.contains("running"), "{resumed}");
    assert!(!session.cursor.paused && !session.host.is_paused());
    assert_eq!(session.runtime.projection().unwrap(), before);
    clock.line(&mut session, "/wait").unwrap();
    assert!(session.runtime.projection().unwrap().seq > before.seq);

    assert!(clock.line(&mut session, "/quit").unwrap().1);
    drop(session);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_cold_return_explains_an_unsettled_input_without_recovering_its_words() {
    let (root, mut parent) = role_tests::life("liv");
    let earlier = root.join("before clarification");
    let reminded = root.join("with clarification");
    parent.fork(earlier.to_str().unwrap()).unwrap();
    let world = parent.runtime.projection().unwrap();
    let mut clock = fixture(&mut parent);
    let input = "wait 98765 hours";
    let (shown, _) = clock.line(&mut parent, input).unwrap();
    assert!(shown.contains("请给出有效的等待时长") && clock.held);
    assert_eq!(parent.runtime.projection().unwrap(), world);
    parent.fork(reminded.to_str().unwrap()).unwrap();
    parent.quit().unwrap();
    drop(parent);

    let help = "先看已确认的见闻，再描述你接下来想做什么";
    let first_life = ProductSession::open(&earlier, None).unwrap();
    assert!(
        !first_life
            .return_opening(&first_life.banner())
            .unwrap()
            .0
            .contains(help)
    );
    drop(first_life);

    let mut cold = ProductSession::open(&reminded, None).unwrap();
    let before = cold.runtime.projection().unwrap();
    let (opening, held) = cold.return_opening(&cold.banner()).unwrap();
    assert!(opening.contains(help) && held, "{opening}");
    assert!(!opening.contains("请给出有效的等待时长"));
    let look = cold.handle_line("/look");
    assert!(look.contains(help) && !look.contains(input), "{look}");

    // The same hold's generic scene frame is not an ordinary /look.
    let paused = cold.handle_event(PlayEvent::FocusLost).unwrap();
    let observed = cold.handle_event(PlayEvent::Observe).unwrap();
    for frame in [paused, observed] {
        assert!(
            frame.text.contains("是否回应") && !frame.text.contains(help),
            "{}",
            frame.text
        );
    }
    let step = cold.dispatch("/step").unwrap();
    assert_eq!(step["stop"], "Paused");
    let step_text = step["text"].as_str().unwrap();
    assert!(
        step_text.contains("是否回应") && !step_text.contains(help),
        "{step_text}"
    );
    assert!(!cold.handle_line("/step").contains(help));
    assert!(cold.handle_line("/look").contains(help));
    cold.command_stream = true;
    assert!(!cold.handle_line("/look").contains(help));
    cold.command_stream = false;

    assert_eq!(cold.runtime.projection().unwrap(), before);
    cold.resume().unwrap();
    cold.handle_line("wait 1 ms");
    assert!(!cold.cursor.pending_interpretation);
    assert!(!cold.handle_line("/look").contains(help));
    assert_eq!(cold.runtime.projection().unwrap().seq, before.seq + 1);
    cold.quit().unwrap();
    drop(cold);

    let cold = ProductSession::open(&reminded, None).unwrap();
    assert!(
        !cold
            .return_opening(&cold.banner())
            .unwrap()
            .0
            .contains(help)
    );
    drop(cold);
    for path in [&root, &earlier, &reminded] {
        assert_eq!(replay_session(path).unwrap()["live_posts"], 0);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rate_only_changes_deadlines_and_never_accumulates_debt() {
    let mut deltas = Vec::new();
    for (name, millis) in [("slow", 4000), ("normal", 2000), ("fast", 500)] {
        let (root, mut session) = test_session(name);
        let mut clock = fixture(&mut session);
        let start = clock.next;
        clock.line(&mut session, &format!("/pace {name}")).unwrap();
        clock.rearm(start);
        assert_eq!(clock.next - start, Duration::from_millis(millis));
        let before = session.runtime.projection().unwrap();
        clock
            .tick(&mut session, clock.next - Duration::from_millis(1))
            .unwrap();
        assert_eq!(session.cursor.next_step, 0);
        clock.line(&mut session, "/typo").unwrap();
        assert!(!clock.held);
        let idle = step(&mut clock, &mut session, json!({"kind":"idle"}));
        assert!(idle.is_empty(), "{idle}");
        let after = session.runtime.projection().unwrap();
        // A single actor standing down must not age the other four.
        assert_eq!(after.sim_time_ms, before.sim_time_ms);
        assert!(after.utterances.is_empty());

        let later = start + Duration::from_secs(86400);
        clock.editing = true;
        clock.tick(&mut session, later).unwrap();
        assert_eq!(session.cursor.next_step, 1);
        session.handle_event(PlayEvent::FocusLost).unwrap();
        clock.line(&mut session, "/look").unwrap();
        clock.tick(&mut session, later).unwrap();
        assert_eq!(session.cursor.next_step, 1);
        clock.line(&mut session, "/resume").unwrap();
        clock.rearm(later);
        clock.tick(&mut session, later).unwrap();
        assert_eq!(session.cursor.next_step, 1);
        assert_eq!(session.runtime.projection().unwrap(), after);
        // Delayed wake after a very long stall: one turn, then a fresh interval.
        let wake = later + Duration::from_secs(86400);
        consequence_tests::next_player(json!({"kind":"idle"}));
        clock.tick(&mut session, wake).unwrap();
        clock.rearm(wake);
        clock.tick(&mut session, wake).unwrap();
        assert_eq!(session.cursor.next_step, 2);
        for _ in 2..5 {
            assert!(step(&mut clock, &mut session, json!({"kind":"idle"})).is_empty());
        }
        assert_eq!(
            session.runtime.projection().unwrap().sim_time_ms,
            before.sim_time_ms
        );
        clock.tick(&mut session, clock.next).unwrap();
        let elapsed = session.runtime.projection().unwrap().sim_time_ms - before.sim_time_ms;
        assert_eq!(elapsed, 30_000);
        assert_eq!(session.cursor.next_step, 5);
        deltas.push(elapsed);
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }
    assert!(deltas.iter().all(|n| n == &deltas[0]));
}

#[test]
fn public_exchange_runs_until_a_choice_and_one_silence_never_waives_it() {
    for pace in ["normal", "fast"] {
        let (root, mut session) = role_tests::life("liv");
        let mut clock = fixture(&mut session);
        clock.line(&mut session, &format!("/pace {pace}")).unwrap();
        clock.rearm(Instant::now());
        for (listener, words) in [
            ("noor", "The quay is wet."),
            ("kit", "So are the ropes."),
            ("noor", "I know."),
        ] {
            let text = step(
                &mut clock,
                &mut session,
                json!({"kind":"speak","text":words,"aside_to":listener}),
            );
            assert!(text.contains(words) && !text.contains("是否回应"), "{text}");
            assert!(!clock.held && !session.scene().unwrap().pending);
            assert!(!session.handle_line("/look").contains("是否回应"));
            if listener == "kit" {
                clock.line(&mut session, "/pause").unwrap();
                clock
                    .tick(&mut session, clock.next + Duration::from_secs(90))
                    .unwrap();
                assert_eq!(session.cursor.next_step, 2);
                clock.line(&mut session, "/resume").unwrap();
                assert!(!clock.held);
            }
        }
        let question = "Liv, are you coming?";
        let text = step(
            &mut clock,
            &mut session,
            json!({"kind":"speak","text":question}),
        );
        assert!(
            text.contains(question) && text.contains("是否回应"),
            "{text}"
        );
        assert!(clock.held);
        let committed = session.runtime.projection().unwrap();
        for command in [
            "/look",
            "/recall",
            "/evidence",
            "/pace fast",
            "/pause",
            "/resume",
            "/status",
        ] {
            clock.line(&mut session, command).unwrap();
            clock
                .tick(&mut session, clock.next + Duration::from_secs(999))
                .unwrap();
            assert_eq!(session.cursor.next_step, 4, "{command}");
            assert_eq!(session.runtime.projection().unwrap(), committed);
        }
        consequence_tests::next_player(
            json!({"kind":"speak","text":"The tide changed.","aside_to":"noor"}),
        );
        let (silent, _) = clock.line(&mut session, "/silent").unwrap();
        assert!(
            silent.contains("The tide changed.") && silent.contains("是否回应"),
            "{silent}"
        );
        clock.tick(&mut session, clock.next).unwrap();
        assert_eq!(session.cursor.next_step, 5);
        assert!(session.scene().unwrap().pending);
        assert!(
            session
                .runtime
                .projection()
                .unwrap()
                .utterances
                .values()
                .all(|u| u.speaker_ref != "player")
        );
        clock.line(&mut session, "/quit").unwrap();
        drop(session);
        let mut cold = ProductSession::open(&root, None).unwrap();
        let mut clock = fixture(&mut cold);
        clock.line(&mut cold, "/resume").unwrap();
        clock.tick(&mut cold, clock.next).unwrap();
        assert_eq!(cold.cursor.next_step, 5);
        assert!(cold.handle_line("/look").contains(question));
        clock.line(&mut cold, "/say Not today.").unwrap();
        assert!(!clock.held);
        let projection = cold.runtime.projection().unwrap();
        assert_eq!(
            projection
                .utterances
                .values()
                .filter(|u| u.speaker_ref == "player")
                .count(),
            1
        );
        drop(cold);
        assert_eq!(
            replay_session(&root).unwrap()["replayed_seq"],
            projection.seq
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn fast_delivery_clarification_and_invalid_attention_never_grant_another_tick() {
    for reply in [
        json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"key","to_actor_id":"player"}}),
        json!({"kind":"speak","text":"Question","aside_to":"player"}),
        json!({"kind":"speak","text":"Question","aside_to":"stranger"}),
        json!({"kind":"idle","aside_to":"kit"}),
    ] {
        let (root, mut session) = role_tests::life("noor");
        let mut clock = fixture(&mut session);
        clock.line(&mut session, "/pace fast").unwrap();
        clock.rearm(Instant::now());
        // Stable actor ID now serves Kit before Liv, the key holder.
        if reply["kind"] == "act" {
            assert!(step(&mut clock, &mut session, json!({"kind":"idle"})).is_empty());
        }
        let started = session.cursor.next_step;
        let text = step(&mut clock, &mut session, reply.clone());
        if reply["kind"] == "act" {
            assert!(
                text.contains("收到 key") && session.scene().unwrap().pending,
                "{text}"
            );
            assert_eq!(session.scene().unwrap().held.len(), 1);
        } else {
            assert!(
                text.contains("未完成") && !text.contains("Question"),
                "{text}"
            );
            assert!(session.runtime.projection().unwrap().utterances.is_empty());
        }
        assert!(clock.held);
        clock.tick(&mut session, clock.next).unwrap();
        assert_eq!(session.cursor.next_step, started + 1);
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }
    let (root, mut session) = test_session("clarification-clock");
    let mut clock = fixture(&mut session);
    consequence_tests::next_player(json!({"kind":"clarify","text":"Which pier?"}));
    let (text, _) = clock.line(&mut session, "I head over there.").unwrap();
    assert!(text.contains("Which pier?"), "{text}");
    for command in ["/pace fast", "/silent", "/pause", "/resume", "/look"] {
        clock.line(&mut session, command).unwrap();
        assert!(clock.held && session.cursor.pending_interpretation);
        clock.tick(&mut session, clock.next).unwrap();
    }
    assert_eq!(session.cursor.next_step, 2);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn machine_commands_do_not_enable_pacing_or_ambient_speech() {
    let (root, mut session) = role_tests::life("liv");
    session.command_stream = true;
    for command in ["/silent", "/pace fast"] {
        assert_eq!(session.dispatch(command).unwrap_err().code(), "UNSUPPORTED");
    }
    assert_eq!(session.cursor.next_step, 0);
    consequence_tests::next_player(
        json!({"kind":"speak","text":"Not committed.","aside_to":"kit"}),
    );
    assert_eq!(
        session.dispatch("/step").unwrap_err().code(),
        "INVALID_SCHEMA"
    );
    let head = session.runtime.projection().unwrap();
    assert!(head.utterances.is_empty());
    assert_eq!(
        session.new_observations(head.seq).unwrap().text,
        "暂无新的可见消息。"
    );
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_failed_quiet_round_displays_the_stop_and_reserves_no_automatic_turn() {
    let (root, mut session) = role_tests::life("liv");
    let mut clock = fixture(&mut session);
    // Ordinary rounds report a failed actor as data, not a dispatch error.
    consequence_tests::next_player(json!({"kind":"speak"}));
    let (text, quit) = clock.line(&mut session, "/wait").unwrap();
    assert!(text.contains("未完成") && !quit && clock.held, "{text}");
    assert_eq!(
        session.cursor.next_step, 2,
        "the requested fixed round is unchanged"
    );
    clock.line(&mut session, "/look").unwrap();
    clock.tick(&mut session, clock.next).unwrap();
    assert_eq!(session.cursor.next_step, 2);
    assert!(session.runtime.projection().unwrap().utterances.is_empty());

    // A later failed mind must not be hidden behind a successful first actor.
    for update in [
        json!({"status":"failed","error":"INVALID_SCHEMA"}),
        json!({"status":"skipped","reason":"call_budget_exhausted"}),
    ] {
        let round = json!({"before_seq":session.runtime.projection().unwrap().seq,
            "actor_outcomes":[{"mind_update":{"status":"committed"}},{"mind_update":update}]});
        assert!(matches!(
            super::super::response_window_after_line("/wait", &round),
            ResponseWindow::Await
        ));
        let text = session.ordinary_line("/wait", &round).unwrap();
        assert!(
            text.contains("未完成") && !text.contains("INVALID_SCHEMA"),
            "{text}"
        );
    }
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn quiet_commands_acknowledge_only_the_requested_scope() {
    let (root, mut session) = test_session("quiet-commands");
    let mut clock = fixture(&mut session);
    let start = session.runtime.projection().unwrap().sim_time_ms;
    let check = |session: &ProductSession, seconds: u64, line: &str| {
        let ms = start + seconds * 1000;
        assert_eq!(session.runtime.projection().unwrap().sim_time_ms, ms);
        assert!(!line.contains("世界时钟"), "{line}");
        assert!(!line.contains("Meet me by the shelves."), "{line}");
        assert!(!line.contains("npc-b"), "{line}");
    };

    // Two people in the other room can speak while the player waits.
    // Ordinary background steps with no player receipt remain unprinted.
    for decision in [
        json!({"kind":"idle"}),
        json!({"kind":"speak","text":"Meet me by the shelves."}),
        json!({"kind":"idle"}),
        json!({"kind":"idle"}),
        json!({"kind":"idle"}),
        json!({"kind":"idle"}),
    ] {
        assert!(step(&mut clock, &mut session, decision).is_empty());
    }
    assert!(
        session
            .runtime
            .projection()
            .unwrap()
            .utterances
            .values()
            .any(|u| u.speaker_ref == "npc-b" && u.listener_refs == ["npc-c"])
    );
    let before = session.cursor.next_step;
    let reservations = session.status().unwrap()["call_settlement"]["reservations"].clone();
    assert!(clock.tick(&mut session, clock.next).unwrap().is_none());
    assert_eq!(session.cursor.next_step, before);
    let (look, _) = clock.line(&mut session, "/look").unwrap();
    check(&session, 31, &look);
    let (silent, _) = clock.line(&mut session, "/silent").unwrap();
    assert_eq!(silent, "你选择了沉默。暂无新的可见消息。");
    check(&session, 61, &silent);
    assert!(!clock.held);
    assert_eq!(session.cursor.next_step, before);
    assert_eq!(
        session.status().unwrap()["call_settlement"]["reservations"],
        reservations
    );

    clock.line(&mut session, "/pause").unwrap();
    let frozen = session.runtime.projection().unwrap();
    assert!(
        clock
            .tick(&mut session, clock.next + Duration::from_secs(86400))
            .unwrap()
            .is_none()
    );
    let (look, _) = clock.line(&mut session, "/look").unwrap();
    check(&session, 61, &look);
    assert_eq!(session.runtime.projection().unwrap(), frozen);
    drop(session);

    let mut cold = ProductSession::open(&root, None).unwrap();
    let (opening, held) = cold.opening(&cold.banner()).unwrap();
    assert!(!held && cold.cursor.paused);
    check(&cold, 61, &opening);
    assert_eq!(cold.runtime.projection().unwrap(), frozen);
    let mut clock = fixture(&mut cold);
    clock.line(&mut cold, "/resume").unwrap();
    let (manual, _) = clock.line(&mut cold, "/step").unwrap();
    check(&cold, 91, &manual);
    assert_eq!(manual, "已收到单步请求。暂无新的可见消息。");
    let round = json!({"before_seq":cold.runtime.projection().unwrap().seq,"actor_outcomes":[]});
    assert_eq!(
        cold.ordinary_line("/wait", &round).unwrap(),
        "已收到等待一轮的请求。暂无新的可见消息。"
    );
    let final_state = cold.runtime.projection().unwrap();
    assert_eq!(final_state, cold.runtime.replay_offline().unwrap());
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    drop(cold);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn returning_to_a_save_keeps_pace_but_not_a_deadline_or_resume() {
    let (root, mut session) = role_tests::life("liv");
    let before = session.runtime.projection().unwrap();
    assert_eq!(preference::load(&root).unwrap(), Pace::Normal);
    let mut clock = fixture(&mut session);
    clock.line(&mut session, "/pace fast").unwrap(); // Piped preference is transient.
    assert!(!root.join(preference::FILE).exists());
    consequence_tests::next_player(json!({"kind":"clarify","text":"Which pier?"}));
    clock.line(&mut session, "I head over there.").unwrap();
    assert!(clock.held && session.cursor.pending_interpretation);
    let pending_step = session.cursor.next_step;
    session.interactive_terminal = true;
    pause_ordinary_terminal_entry(&mut session).unwrap();
    let (shown, _) = clock.line(&mut session, "/pace slow").unwrap();
    assert!(shown.contains("4000 毫秒") && shown.contains("仍在等你回应"));
    assert!(clock.held && session.cursor.paused);
    assert_eq!(session.runtime.projection().unwrap(), before);
    assert_eq!(preference::load(&root).unwrap(), Pace::Slow);
    clock.line(&mut session, "/quit").unwrap();
    drop(session);

    let mut session = ProductSession::open(&root, None).unwrap();
    session.interactive_terminal = true;
    assert!(session.cursor.paused);
    let opened = Instant::now() + Duration::from_secs(3600);
    let (_, held) = session.return_opening(&session.banner()).unwrap();
    assert!(held && session.cursor.pending_interpretation);
    let mut clock = Clock::new(opened, held, preference::load(&root).unwrap());
    assert_eq!(clock.next - opened, Duration::from_secs(4));
    assert!(clock.tick(&mut session, clock.next).unwrap().is_none());
    assert_eq!(session.cursor.next_step, pending_step);
    // Resume preserves a protected response and starts a fresh timer, never
    // spending the elapsed time before this process was opened.
    let resumed_at = opened + Duration::from_secs(60);
    clock.line(&mut session, "/resume").unwrap();
    clock.rearm(resumed_at);
    assert!(clock.held);
    assert_eq!(clock.next - resumed_at, Duration::from_secs(4));
    assert!(clock.tick(&mut session, clock.next).unwrap().is_none());
    assert_eq!(session.cursor.next_step, pending_step);
    assert_eq!(session.runtime.projection().unwrap(), before);
    drop(session);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unreadable_or_failed_pace_settings_do_not_change_the_world_or_claim_success() {
    let (root, mut session) = role_tests::life("liv");
    session.interactive_terminal = true;
    let path = root.join(preference::FILE);
    fs::write(&path, r#"{"schema_version":"unknown","pace":"fast"}"#).unwrap();
    assert!(preference::load(&root).is_err());
    let mut clock = fixture(&mut session);
    clock.held = true;
    let before = session.runtime.projection().unwrap();
    let (shown, _) = clock.line(&mut session, "/pace slow").unwrap();
    assert!(shown.contains("4000 毫秒"));
    let saved = fs::read(&path).unwrap();
    let (hint, _) = clock.line(&mut session, "/pace impossible").unwrap();
    assert!(hint.contains(HELP));
    assert_eq!(fs::read(&path).unwrap(), saved);

    // Make atomic replacement fail without permissions assumptions.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let (warning, _) = clock.line(&mut session, "/pace fast").unwrap();
    assert!(warning.contains("未能保存调速") && warning.contains("4000 毫秒"));
    assert!(clock.held && path.is_dir());
    assert_eq!(session.runtime.projection().unwrap(), before);
    assert_eq!(session.cursor.next_step, 0);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}
