//! Compare the same ordinary turn under different reviewed role bindings.
use super::*;
mod asides;

const FERRY: &str = include_str!("../../../docs/examples/ferry-roles.json");

pub(super) fn life(role: &str) -> (PathBuf, ProductSession) {
    life_from(role, FERRY)
}

fn life_from(role: &str, source: &str) -> (PathBuf, ProductSession) {
    let path = std::env::temp_dir().join(format!(
        "rw-role-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let doc = path.with_extension("json");
    fs::write(&doc, source).unwrap();
    let review = ProductWorldFixture::interpret_source(&doc, "dawn", None).unwrap();
    let review: Value = serde_json::from_str(&review).unwrap();
    let origin =
        ProductWorldFixture::interpret_source(&doc, "dawn", review["accept"].as_str()).unwrap();
    fs::write(&doc, origin).unwrap();
    let fixture = ProductWorldFixture::reviewed_entry(&doc, Some(role)).unwrap();
    fs::remove_file(doc).unwrap();
    init_fixture(&path, fixture).unwrap();
    let s = ProductSession::open(&path, None).unwrap();
    (path, s)
}

pub(super) fn wire(root: &Path, step: usize, id: &str) -> Value {
    read_json(
        &root
            .join(EVIDENCE_DIR)
            .join(format!("step-{step:03}-{id}-ActorIntent.request.json")),
    )
    .unwrap()
}

#[test]
fn ordinary_reviewed_handoff_does_not_guess_names_or_unheld_items() {
    let mut namesakes: Value = serde_json::from_str(FERRY).unwrap();
    namesakes["entries"][0]["actors"][2]["name"] = json!("Noor");
    let namesakes = namesakes.to_string();
    for (role, input, attempt) in [
        ("liv", FERRY, "把Iron key交给noor"),
        ("liv", FERRY, "把Iron key交给Noor以后"),
        ("noor", FERRY, "把Iron key交给Kit"),
        ("liv", FERRY, "如果可以，把Iron key交给Noor"),
        ("liv", namesakes.as_str(), "把Iron key交给Noor"),
    ] {
        let (root, mut s) = life_from(role, input);
        let before = s.runtime.projection().unwrap();
        let out = s.dispatch(attempt).unwrap();
        assert_eq!(out["decision"]["kind"], "idle", "{attempt}: {out}");
        assert_eq!(s.runtime.projection().unwrap(), before, "{attempt}");
        drop(s);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn one_body_one_controller_and_no_inherited_intent() {
    for (role, other, keeper) in [("liv", "noor", "player"), ("noor", "liv", "liv")] {
        let (root, mut s) = life(role);
        let start = s.runtime.projection().unwrap();
        assert_eq!(s.fixture.npc_ids(), [other, "kit"]);
        assert!(s.fixture.npc_profile("player").is_none());
        assert!(s.fixture.npc_profile(role).is_none());
        assert_eq!(s.banner()["player_role"]["id"], role);
        assert_ne!(s.banner()["player_identity"], role);
        assert!(ProductSession::open(&root, None).is_err());
        let bodies = start
            .entities
            .values()
            .filter(|e| e.semantic_kind == "actor" && e.active)
            .collect::<Vec<_>>();
        assert_eq!(bodies.len(), 3);
        assert_eq!(bodies.iter().filter(|e| e.label == "player").count(), 1);
        assert!(!bodies.iter().any(|e| e.label == role));
        let facts = |predicate: &str| {
            start
                .current_facts
                .values()
                .filter(|f| !f.retired && f.predicate == predicate)
                .map(|f| (f.subject_ref.as_str(), f.object.value.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(facts("ownership_transferred"), [("key", keeper)]);
        let positions = facts("position_changed");
        assert_eq!(positions.len(), 3);
        assert!(positions.contains(&("player", "pier")));
        for id in ["player", role, "nobody"] {
            assert!(read_product_actor(&s.runtime, &s.fixture, id).is_err());
            assert!(
                validate_product_communication(
                    &s.runtime,
                    &s.fixture,
                    "player",
                    "speech",
                    &[id.into()]
                )
                .is_err()
            );
        }
        let (memory, error, window) = s.handle_console_line("/recall");
        assert!(error.is_none() && matches!(window, ResponseWindow::Unchanged));
        assert_eq!(memory.contains("Noor was my apprentice"), role == "liv");
        assert_eq!(memory.contains("Liv taught me"), role == "noor");
        for hidden in [
            "Willow Bank",
            "fifth board",
            "first morning here",
            "Take the dawn crossing alone",
        ] {
            assert!(!memory.contains(hidden));
        }
        assert!(s.dispatch("/recall kit").is_err());
        assert_eq!(s.runtime.projection().unwrap(), start);
        assert_eq!(s.cursor.next_step, 0);
        let hunch = "I wonder if Willow Bank might be worth a visit.";
        s.dispatch(hunch).unwrap();
        let player = wire(&root, 0, "player");
        let (fields, _) = offline::ordered_input(&player).unwrap();
        assert_eq!(fields["player_intent"]["original_text"], hunch);
        assert_eq!(fields["actor_id"], "player");
        assert!(!fields.contains_key("current_goal"));
        assert!(!player.to_string().contains("now docks at Willow Bank"));
        assert!(!player.to_string().contains("Take the dawn crossing alone"));
        assert!(player.to_string().contains("not a choice"));
        assert_eq!(s.runtime.projection().unwrap(), start);
        let words = "I will stay ashore.";
        let speech = s.dispatch(&format!("/say {words}")).unwrap();
        assert_eq!(speech["recipients"], json!([other, "kit"]));
        for (step, id) in [(1, "kit"), (2, other)] {
            let actor = read_product_actor(&s.runtime, &s.fixture, id).unwrap();
            assert_eq!(
                actor
                    .received_messages
                    .iter()
                    .filter(|m| m.speaker_id == "player" && m.text == words)
                    .count(),
                1
            );
            s.dispatch("/step").unwrap();
            let request = wire(&root, step, id).to_string();
            assert!(request.contains(words));
            assert!(!request.contains("Willow Bank"));
            assert_eq!(request.contains("Liv taught me"), id == "noor");
            assert_eq!(
                request.contains("reviewed:rumor:quoted:effective-ms:0:attributed-to:player"),
                id == "noor"
            );
            assert_eq!(
                request.contains("reviewed:rumor:news:effective-ms:0:attributed-to:player"),
                id == "liv"
            );
            assert_eq!(request.contains("fifth board"), id == "liv");
            assert_eq!(request.contains("first morning here"), id == "kit");
        }
        assert!(s.runtime.mind_state("player").unwrap().is_none());
        assert!(s.runtime.mind_state(role).unwrap().is_none());
        assert!(s.runtime.mind_state(other).unwrap().is_some());
        drop(s);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn identity_claims_or_an_old_habit_cannot_respond_for_the_player() {
    let (root, mut s) = life("liv");
    let before = s.runtime.projection().unwrap();
    for response in [
        json!({"kind":"idle","actor_id":"noor"}),
        json!({"kind":"idle","player_role":"kit"}),
        json!({"kind":"speak","text":"I promise to take the ferry."}),
        json!({"kind":"act","action":{"kind":"MOVE","destination_id":"loft"}}),
    ] {
        consequence_tests::next_player(response);
        let result = s.dispatch("I consider the weather.").unwrap();
        assert!(result["model_failure"]["error"].is_string(), "{result}");
        assert_eq!(s.runtime.projection().unwrap(), before);
    }
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn recognition_follows_private_history_and_an_interrupted_answer_stays_uncommitted() {
    let (root, mut s) = life("liv");
    for (speaker, words) in [("Kit", "ferry queue"), ("Noor", "check my tide table")] {
        consequence_tests::compare_recognition();
        let frame = s.advance(1).unwrap();
        assert_eq!(frame.stop, StepStop::Visible);
        assert!(
            frame.text.contains(speaker) && frame.text.contains(words),
            "{}",
            frame.text
        );
        assert_eq!(frame.receipts.len(), 1);
    }
    let view = read_product_player(&s.runtime, &s.fixture).unwrap();
    assert_eq!(
        view.received_messages
            .iter()
            .map(|m| m.speaker_id.as_str())
            .collect::<Vec<_>>(),
        ["kit", "noor"]
    );
    let before = s.runtime.projection().unwrap();
    consequence_tests::next_player(json!({"kind":"speak","text":"This must not arrive."}));
    consequence_tests::pause_after_capture(s.pause_signal());
    assert_eq!(s.advance(1).unwrap().stop, StepStop::Paused);
    assert_eq!(s.runtime.projection().unwrap(), before);
    drop(s);
    let mut cold = ProductSession::open(&root, None).unwrap();
    assert_eq!(cold.runtime.projection().unwrap(), before);
    assert!(!cold.handle_line("/recall").contains("must not arrive"));
    assert_eq!(cold.cursor.next_step, 3);
    assert!(cold.status().unwrap()["call_settlement"]["unsettled"] == true);
    drop(cold);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn clarification_and_a_question_are_not_answers_across_a_break() {
    let (root, mut s) = life("liv");
    assert!(!s.scene().unwrap().pending);
    consequence_tests::compare_recognition();
    assert_eq!(s.advance(1).unwrap().stop, StepStop::Visible);
    let before = s.runtime.projection().unwrap();
    for command in ["/look", "/recall", "/pause", "/resume", "/quit"] {
        let (_, error, effect) = s.handle_console_line(command);
        assert!(error.is_none() && matches!(effect, ResponseWindow::Unchanged));
        assert_eq!(s.runtime.projection().unwrap(), before);
    }
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    assert!(s.scene().unwrap().pending);
    s.dispatch("/resume").unwrap();
    s.dispatch("/say Not today.").unwrap();
    assert!(!s.scene().unwrap().pending);
    let after = s.runtime.projection().unwrap();
    assert_eq!(after.seq, before.seq + 1);
    assert_eq!(
        after
            .utterances
            .values()
            .filter(|u| u.exact_text == "Not today." && u.speaker_ref == "player")
            .count(),
        1
    );
    consequence_tests::next_player(json!({"kind":"clarify","text":"Which stair?"}));
    let (_, error, effect) = s.handle_console_line("I examine the stairs.");
    assert!(error.is_none() && matches!(effect, ResponseWindow::Await));
    s.dispatch("/quit").unwrap();
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    s.dispatch("/resume").unwrap();
    assert!(s.scene().unwrap().pending);
    assert_eq!(s.runtime.projection().unwrap(), after);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

pub(super) fn act_as(s: &mut ProductSession, id: &str, action: Action) {
    let seq = s.runtime.projection().unwrap().seq;
    let intent = ActionIntent::with_id(
        format!("turn-{seq}"),
        vec![ActionStep {
            step_id: "one".into(),
            depends_on: vec![],
            action,
        }],
    )
    .unwrap();
    let outcome = s
        .runtime
        .product_submit_actor_action(
            AuthContext::Npc(id.into()),
            "Morning by the ferry",
            intent,
            None,
        )
        .unwrap();
    assert!(outcome.event.is_some());
}

#[test]
fn the_same_pier_is_not_the_same_audience() {
    let source = FERRY.replace("\"name\": \"Kit\"", "\"name\": \"Noora\"");
    for (role, other) in [("liv", "noor"), ("noor", "liv")] {
        let (root, mut s) = life_from(role, &source);
        let opening = s.opening(&s.banner()).unwrap().0;
        assert_eq!(opening.contains("Iron key"), role == "liv", "{opening}");
        assert!(!opening.contains("Willow Bank") && !opening.contains("fifth board"));
        let start = s.runtime.projection().unwrap().seq;
        let mut say = |speaker: &str, listener: &str, channel: &str, text: &str| {
            let recipients = vec![listener.to_owned()];
            validate_product_communication(&s.runtime, &s.fixture, speaker, channel, &recipients)
                .unwrap();
            act_as(
                &mut s,
                speaker,
                Action::Communicate {
                    recipient_ids: recipients,
                    channel: channel.into(),
                    speech_text: text.into(),
                },
            );
        };
        say(other, "player", "speech", "The notice says 08:15, I think.");
        for _ in 0..2 {
            say(
                "kit",
                if role == "liv" { "player" } else { "liv" },
                "whisper",
                "The fare is 17.",
            );
        }
        say(
            "kit",
            "player",
            "speech",
            "Correction: 08:50. Can you confirm?",
        );
        let before_move = s.runtime.projection().unwrap().seq;
        act_as(
            &mut s,
            "kit",
            Action::Move {
                destination_id: "loft".into(),
            },
        );
        let quiet = s.new_observations(before_move).unwrap();
        assert_eq!(quiet.stop, StepStop::QuietBound);
        assert!(quiet.receipts.is_empty() && !quiet.text.contains("Noora"));
        let delta = s.new_observations(start).unwrap();
        assert_eq!(delta.receipts.len(), if role == "liv" { 4 } else { 2 });
        let view = s.handle_line("/look");
        let speaker = if role == "liv" { "Noor" } else { "Liv" };
        assert!(
            view.contains(&format!("{speaker}说：「The notice says 08:15, I think.」")),
            "{view}"
        );
        assert_eq!(
            view.matches("Noora低声对你说：「The fare is 17.」").count(),
            if role == "liv" { 2 } else { 0 }
        );
        assert!(view.contains("Noora说：「Correction: 08:50. Can you confirm?」"));
        assert!(view.find("08:15").unwrap() < view.find("08:50").unwrap());
        assert!(view.contains("A bell hangs over the steps.") && view.contains("是否回应"));
        for hidden in [
            "A skylight",
            "Willow Bank",
            "fifth board",
            "first morning here",
            "动作",
            "MOVE",
            "player_identity",
            "open-event-",
            "fact-",
            "COMMUNICATE",
        ] {
            assert!(!view.contains(hidden), "{view}");
        }
        let history = s.runtime.projection().unwrap();
        let observation = s.handle_event(PlayEvent::Observe).unwrap();
        assert_eq!(observation.text, view);
        assert_eq!(observation.receipts, delta.receipts);
        let (evidence, error, window) = s.handle_console_line("/evidence");
        assert!(error.is_none() && matches!(window, ResponseWindow::Unchanged));
        assert!(delta.receipts.iter().all(|r| evidence.contains(r)));
        s.dispatch("/quit").unwrap();
        drop(s);
        let mut cold = ProductSession::open(&root, None).unwrap();
        assert_eq!(cold.handle_line("/look"), view);
        assert_eq!(cold.runtime.projection().unwrap(), history);
        cold.dispatch("/resume").unwrap();
        let moved = cold.handle_event(PlayEvent::Submit("go upstairs")).unwrap();
        assert!(
            moved.text.contains("Bell Loft") && moved.text.contains("A skylight"),
            "{}",
            moved.text
        );
        assert!(!moved.text.contains("08:50") && !moved.text.contains("Noora"));
        drop(cold);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn inherited_custody_does_not_depend_on_the_starting_room() {
    for role in ["liv", "noor"] {
        let (root, mut s) = life(role);
        let child = root.join("fork");
        let expected = s.scene().unwrap().held;
        assert_eq!(expected.len(), usize::from(role == "liv"));
        s.dispatch("go upstairs").unwrap();
        assert_eq!(s.scene().unwrap().held, expected);
        s.fork(child.to_str().unwrap()).unwrap();
        drop(s);
        for dir in [&root, &child] {
            let mut cold = ProductSession::open(dir, None).unwrap();
            let scene = cold.scene().unwrap();
            assert_eq!(scene.location.as_deref(), Some("Bell Loft"));
            assert_eq!(scene.held, expected);
            assert_eq!(
                cold.handle_line("/look").matches("Iron key").count(),
                expected.len()
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_bounded_quiet_advance_preserves_the_displayed_response_hold() {
    for held in [false, true] {
        let (root, mut s) = life("liv");
        let mut awaiting = false;
        if held {
            consequence_tests::compare_recognition();
            let (_, error, effect) = s.handle_console_line("/step");
            assert!(error.is_none());
            effect.apply(&mut awaiting);
            assert!(awaiting);
        }
        for line in ["/step", "/wait", "/look", "/pause", "/resume"] {
            let (text, error, effect) = s.handle_console_line(line);
            assert!(error.is_none(), "{text}");
            effect.apply(&mut awaiting);
            assert_eq!(awaiting, held, "{line}: {text}");
            assert_eq!(s.scene().unwrap().pending, held);
            if line != "/pause" {
                assert_eq!(text.contains("是否回应"), held, "{line}: {text}");
            }
        }
        assert!(
            s.runtime
                .projection()
                .unwrap()
                .utterances
                .values()
                .all(|u| u.speaker_ref != "player")
        );
        drop(s);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_cast_holder_gets_only_known_cutoffs_but_both_laws_apply() {
    let charter = "The key may change hands only through 1100 ms inclusive.";
    for known in [false, true] {
        let mut input: Value = serde_json::from_str(FERRY).unwrap();
        input["source"] = json!(format!("{}\n{charter}", input["source"].as_str().unwrap()));
        input["entries"][0]["units"][0]["deadline"] = json!({"law":"key-limit","through_ms":1100});
        input["assertions"].as_array_mut().unwrap().push(json!({
            "statement":{"id":"key-limit","kind":"law","text":charter,"scope":"public","effective_ms":0},
            "evidence":{"assertion":"key-limit","slot":"key-limit","line":12,"revealed_ms":if known{0}else{5000},"learned_ms":if known{0}else{300},"via":"Public record."},
            "decision":"keep","until_ms":null
        }));
        let (root, mut s) = life_from("noor", &input.to_string());
        let start = s.runtime.projection().unwrap().sim_time_ms;
        consequence_tests::next_player(json!({"kind":"idle"}));
        s.advance(1).unwrap();
        consequence_tests::next_player(
            json!({"kind":"act","action":{"kind":"WAIT","duration_ms":10_000}}),
        );
        s.advance(1).unwrap();
        consequence_tests::next_player(
            json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"key","to_actor_id":"kit"}}),
        );
        s.advance(1).unwrap();
        let end = s.runtime.projection().unwrap();
        assert_eq!(end.sim_time_ms, start + if known { 1_000 } else { 10_000 });
        assert!(end.current_facts.values().any(|f| !f.retired
            && f.predicate == "ownership_transferred"
            && f.subject_ref == "key"
            && f.object.value == if known { "kit" } else { "liv" }));
        let view = wire(&root, 2, "liv").to_string();
        assert_eq!(view.contains(charter), known);
        assert!(!view.contains("custody-through:") && !view.contains("Willow Bank"));
        assert_eq!(s.runtime.replay_offline().unwrap(), end);
        drop(s);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn forked_speaker_keeps_only_their_own_branch_of_the_conversation() {
    let (root, mut parent) = life("liv");
    let sibling = root.join("sibling");
    let corrected = root.join("corrected");
    let nested = root.join("nested");
    act_as(
        &mut parent,
        "kit",
        Action::Communicate {
            recipient_ids: vec!["noor".into()],
            channel: "whisper".into(),
            speech_text: "Hidden fare".into(),
        },
    );
    let words = "We sailed on Monday.";
    consequence_tests::next_player(json!({
        "kind":"act", "action":{"kind":"COMMUNICATE","recipient_ids":["noor"],
            "channel":"whisper","speech_text":words},
        "player_choice":{"speech":words,"channel":"whisper","listeners":["noor"]}
    }));
    let original = parent
        .dispatch(&format!("I whisper “{words}” to Noor."))
        .unwrap();
    assert_eq!(
        original["authority"]["authority_status"], "accepted",
        "{original}"
    );
    let line = format!("你对Noor低声说：「{words}」");
    let before = parent.handle_line("/look");
    assert!(
        before.contains(&line) && !before.contains("Hidden fare"),
        "{before}"
    );
    let original_ref = parent.scene_evidence().unwrap()["evidence"][0].clone();
    parent
        .dispatch(&format!("/fork {}", sibling.display()))
        .unwrap();
    let correction = "Correction: it was Tuesday.";
    let other = "I am unsure.";
    parent.dispatch(&format!("/say {correction}")).unwrap();
    parent
        .dispatch(&format!("/fork {}", corrected.display()))
        .unwrap();
    let parent_ref = parent.scene_evidence().unwrap()["evidence"][1].clone();
    let parent_state = parent.runtime.projection().unwrap();
    drop(parent);

    let mut fork = ProductSession::open(&sibling, None).unwrap();
    assert_eq!(fork.handle_line("/look"), before);
    assert!(fork.opening(&fork.banner()).unwrap().0.contains(&line));
    fork.dispatch(&format!("/say {other}")).unwrap();
    // Separate branches reuse local numbers. Even the receipt ID can collide.
    assert_eq!(fork.scene_evidence().unwrap()["evidence"][1], parent_ref);
    fork.dispatch(&format!("/fork {}", nested.display()))
        .unwrap();
    drop(fork);

    for (path, expected, absent) in [
        (&root, correction, other),
        (&corrected, correction, other),
        (&sibling, other, correction),
        (&nested, other, correction),
    ] {
        let replay = replay_session(path).unwrap();
        assert_eq!(replay["live_posts"], 0);
        let mut cold = ProductSession::open(path, None).unwrap();
        let state = cold.runtime.projection().unwrap();
        if path == &root {
            assert_eq!(state, parent_state);
        }
        let look = cold.handle_line("/look");
        assert_eq!(look.matches(&line).count(), 1, "{look}");
        assert_eq!(look.matches(expected).count(), 1);
        assert!(look.find(&line).unwrap() < look.find(expected).unwrap());
        assert!(!look.contains(absent) && !look.contains("Hidden fare"));
        let evidence = cold.scene_evidence().unwrap();
        assert_eq!(evidence["evidence"], json!([original_ref, parent_ref]));
        assert!(
            cold.new_observations(state.seq)
                .unwrap()
                .receipts
                .is_empty()
        );
        for actor in ["kit", "noor"] {
            let view = read_product_actor(&cold.runtime, &cold.fixture, actor).unwrap();
            let heard = |text| view.received_messages.iter().any(|m| m.text == text);
            assert_eq!(heard(words), actor == "noor");
            assert!(heard(expected) && !heard(absent));
        }
        assert_eq!(cold.runtime.projection().unwrap(), state);
        assert_eq!(cold.runtime.replay_offline().unwrap(), state);
        drop(cold);
        assert_eq!(replay_session(path).unwrap(), replay);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn forked_speaker_does_not_invent_order_or_release_a_response_hold() {
    let (root, mut parent) = life("liv");
    let child = root.join("child");
    act_as(
        &mut parent,
        "kit",
        Action::Communicate {
            recipient_ids: vec!["player".into()],
            channel: "whisper".into(),
            speech_text: "Will you take my shift?".into(),
        },
    );
    let say = |id: &str, channel: &str, depends_on: Vec<String>| ActionStep {
        step_id: id.into(),
        depends_on,
        action: Action::Communicate {
            recipient_ids: vec!["noor".into()],
            channel: channel.into(),
            speech_text: "The tide is rising.".into(),
        },
    };
    let pair = ActionIntent::with_id(
        "tide",
        vec![
            say("first", "speech", vec![]),
            say("second", "whisper", vec!["first".into()]),
        ],
    )
    .unwrap();
    parent
        .runtime
        .product_submit_actor_action(AuthContext::Player, "Tide", pair, None)
        .unwrap()
        .event
        .unwrap();
    assert!(!parent.scene().unwrap().observations[1].order_unknown);
    parent.fork(child.to_str().unwrap()).unwrap();
    drop(parent);

    let mut fork = ProductSession::open(&child, None).unwrap();
    let before = fork.runtime.projection().unwrap();
    let scene = fork.scene().unwrap();
    assert!(scene.pending);
    assert_eq!(scene.observations.len(), 2);
    assert!(scene.observations[1].order_unknown);
    let look = fork.handle_line("/look");
    assert!(look.contains("Kit低声对你说：「Will you take my shift?」"));
    assert!(look.contains("你对Noor说：「The tide is rising.」"));
    assert!(look.contains("你对Noor低声说：「The tide is rising.」"));
    assert!(look.contains("先后次序无法确认") && look.contains("是否回应"));
    let inputs = product_player_sources(&fork.runtime, &fork.fixture)
        .unwrap()
        .view;
    assert!(inputs.recent_actions.is_empty());
    assert!(
        !inputs
            .historical_receipt_ids
            .contains(&scene.observations[1].receipt.receipt_id)
    );
    assert_eq!(fork.runtime.replay_offline().unwrap(), before);
    drop(fork);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn focused_look_keeps_the_current_scene_and_full_history_is_explicit() {
    let (root, mut s) = life("liv");
    for i in 1..=8 {
        s.player_speech(&format!("Log entry {i:02}.")).unwrap();
    }
    let question = "Will you take the crossing?";
    act_as(
        &mut s,
        "noor",
        Action::Communicate {
            recipient_ids: vec!["player".into()],
            channel: "whisper".into(),
            speech_text: question.into(),
        },
    );
    let branch = root.join("inspection");
    s.fork(branch.to_str().unwrap()).unwrap();
    drop(s);

    let mut child = ProductSession::open(&branch, None).unwrap();
    let before = child.status().unwrap();
    let head = child.runtime.projection().unwrap();
    let focused = child.handle_line("/look");
    let full = child.handle_line("/look all");
    for scene in [&focused, &full] {
        assert!(scene.contains("你在 South Pier。"), "{scene}");
        assert!(scene.contains("Iron key"), "{scene}");
        assert!(
            scene.contains(question) && scene.contains("是否回应"),
            "{scene}"
        );
    }
    assert!(focused.contains("/look all"), "{focused}");
    for i in 1..=8 {
        let entry = format!("Log entry {i:02}.");
        assert_eq!(focused.contains(&entry), i >= 5, "{focused}");
        assert_eq!(full.matches(&entry).count(), 1, "{full}");
    }
    let api = child.handle_event(PlayEvent::Observe).unwrap();
    assert_eq!(api.text, full);
    assert_eq!(api.receipts.len(), 9);
    assert_eq!(
        child.dispatch("/look").unwrap(),
        child.dispatch("/look all").unwrap()
    );
    assert_eq!(child.status().unwrap(), before);
    assert_eq!(child.runtime.projection().unwrap(), head);
    drop(child);
    let replay = replay_session(&branch).unwrap();
    assert_eq!(replay["replayed_seq"], head.seq);
    assert_eq!(replay["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_offline_cold_whisper_reaches_one_listener_and_not_its_sibling() {
    let (root, mut original) = life("liv");
    let branch = root.join("different choice");
    original.fork(branch.to_str().unwrap()).unwrap();
    let original_head = original.runtime.projection().unwrap();
    drop(original);

    let mut session = ProductSession::open(&branch, None).unwrap();
    let before = session.runtime.projection().unwrap();
    let status = session.status().unwrap();
    for (line, code) in [
        ("/whisper Noor no delimiter", "INVALID_SCHEMA"),
        ("/whisper | missing name", "INVALID_SCHEMA"),
        ("/whisper Noor | ", "INVALID_SCHEMA"),
        ("/whisper noor | internal ID", "INVALID_PRODUCT_AUDIENCE"),
        (
            "/whisper Absent Guest | not here",
            "INVALID_PRODUCT_AUDIENCE",
        ),
        (
            "/whisper Liv | not another listener",
            "INVALID_PRODUCT_AUDIENCE",
        ),
    ] {
        assert_eq!(session.dispatch(line).unwrap_err().code(), code);
    }
    session.command_stream = true;
    assert_eq!(
        session
            .dispatch("/whisper Noor | not machine input")
            .unwrap_err()
            .code(),
        "UNSUPPORTED"
    );
    session.command_stream = false;
    assert_eq!(session.runtime.projection().unwrap(), before);
    assert_eq!(session.status().unwrap(), status);

    let words = "Wait by the bell. | Keep this between us.";
    let sent = session
        .dispatch(&format!("/whisper Noor | {words}"))
        .unwrap();
    assert_eq!(sent["recipients"], serde_json::json!(["noor"]));
    assert_eq!(sent["status"], "Accepted");
    let event = session.runtime.events().unwrap().pop().unwrap();
    assert_eq!(sent["event_id"], event.event_id);
    let witnesses: Vec<_> = event
        .visibility_receipt_observers
        .values()
        .map(String::as_str)
        .collect();
    assert_eq!(witnesses.len(), 2);
    assert!(witnesses.contains(&"player") && witnesses.contains(&"noor"));
    assert_eq!(session.cursor.next_step, 0);
    session.quit().unwrap();
    let after = session.runtime.projection().unwrap();
    drop(session);

    let mut cold = ProductSession::open(&branch, None).unwrap();
    let found = cold.handle_line("/look find Wait by the bell.");
    assert!(
        found.contains(&format!("你对Noor低声说：「{words}」")),
        "{found}"
    );
    let target = read_product_actor(&cold.runtime, &cold.fixture, "noor").unwrap();
    let bystander = read_product_actor(&cold.runtime, &cold.fixture, "kit").unwrap();
    assert!(
        target
            .received_messages
            .iter()
            .any(|msg| msg.text == words && msg.channel == "whisper" && msg.speaker_id == "player")
    );
    assert!(
        !bystander
            .received_messages
            .iter()
            .any(|msg| msg.text == words)
    );
    assert_eq!(cold.runtime.replay_offline().unwrap(), after);
    drop(cold);
    let mut other = ProductSession::open(&root, None).unwrap();
    assert!(!other.handle_line("/look all").contains(words));
    assert_eq!(other.runtime.replay_offline().unwrap(), original_head);
    drop(other);
    for save in [&root, &branch] {
        assert_eq!(replay_session(save).unwrap()["live_posts"], 0);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_local_namesake_blocks_a_whisper_until_only_one_is_in_range() {
    let source = FERRY.replace("\"name\": \"Kit\"", "\"name\": \"Noor\"");
    let (root, mut session) = life_from("liv", &source);
    let before = session.runtime.projection().unwrap();
    let (result, error, _) = session.handle_console_line("/whisper Noor | To whom?");
    assert_eq!(error.unwrap().code(), "INVALID_PRODUCT_AUDIENCE");
    assert!(
        !result.contains("Noor") && !result.contains("Kit"),
        "{result}"
    );
    assert_eq!(session.runtime.projection().unwrap(), before);

    // The former namesake still exists, but is outside the already
    // authorized local audience and must not participate in selection.
    act_as(
        &mut session,
        "kit",
        Action::Move {
            destination_id: "loft".into(),
        },
    );
    let sent = session.dispatch("/whisper Noor | Please wait.").unwrap();
    assert_eq!(sent["recipients"], serde_json::json!(["noor"]));
    act_as(
        &mut session,
        "noor",
        Action::Move {
            destination_id: "loft".into(),
        },
    );
    let isolated = session.runtime.projection().unwrap();
    assert_eq!(
        session
            .dispatch("/whisper Noor | Can you hear me?")
            .unwrap_err()
            .code(),
        "INVALID_PRODUCT_AUDIENCE"
    );
    assert_eq!(session.runtime.projection().unwrap(), isolated);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_same_words_in_an_inherited_claim_and_a_heard_statement_keep_separate_authority() {
    use crate::product_view::product_actor_sources;

    // This exact text already occurs as Liv's authorized pre-entry context.
    // Telling someone those words later is an independent present event.
    const WORDS: &str = "Noor was my apprentice for three winters.";
    let (root, mut parent) = life("liv");
    let unspoken = root.join("before disclosure");
    let heard = root.join("after disclosure");
    parent.fork(unspoken.to_str().unwrap()).unwrap();
    let before = parent.runtime.projection().unwrap();
    assert!(parent.handle_line("/recall").contains(WORDS));
    let (ordinary, err, _) = parent.handle_console_line(&format!("/whisper Kit | {WORDS}"));
    assert!(err.is_none() && ordinary.contains(WORDS), "{ordinary}");
    let spoken = parent.runtime.projection().unwrap();
    let event = parent.runtime.events().unwrap().pop().unwrap();
    assert_eq!(event.seq, before.seq + 1);
    assert_eq!(spoken.current_facts, before.current_facts);
    assert_eq!(spoken.sim_time_ms, before.sim_time_ms);
    assert_eq!(event.normalized_changes.len(), 1);
    assert_eq!(event.normalized_changes[0].op, "utterance_record");
    parent.fork(heard.to_str().unwrap()).unwrap();
    parent.quit().unwrap();
    drop(parent);

    for (path, expected, inherited) in [
        (&root, true, false),
        (&unspoken, false, false),
        (&heard, true, true),
    ] {
        let mut cold = ProductSession::open(path, None).unwrap();
        assert!(cold.handle_line("/recall").contains(WORDS));
        assert_eq!(cold.handle_line("/look all").contains(WORDS), expected);
        let projection = cold.runtime.projection().unwrap();
        for (actor, permitted) in [("kit", expected), ("noor", false)] {
            let sources = product_actor_sources(&cold.runtime, &cold.fixture, actor).unwrap();
            let messages: Vec<_> = sources
                .view
                .received_messages
                .iter()
                .filter(|m| m.text == WORDS)
                .collect();
            assert_eq!(messages.len(), usize::from(permitted), "{actor}");
            let matching: Vec<_> = sources
                .scoped_sources
                .iter()
                .filter(|s| s.payload.to_string().contains(WORDS))
                .collect();
            assert_eq!(matching.len(), usize::from(permitted), "{actor}");
            if permitted {
                let [message] = messages.as_slice() else {
                    unreachable!();
                };
                let [source] = matching.as_slice() else {
                    unreachable!();
                };
                assert_eq!(message.channel, "whisper");
                assert_eq!(message.speaker_id, "player");
                assert_eq!(message.receipt.event_id, event.event_id);
                assert_eq!(source.payload["source_event_id"], event.event_id);
                assert_eq!(
                    source.payload["open_head"]["head_digest"],
                    projection.head_digest
                );
                assert_eq!(source.branch_origin, projection.branch_id);
                assert!(source.visible_to("kit") && !source.visible_to("noor"));
                assert_eq!(
                    source.kind,
                    if inherited {
                        "scoped_fork_retrieval"
                    } else {
                        "scoped_retrieval"
                    }
                );
                assert_eq!(
                    source.payload["source_receipt_refs"][0],
                    message.receipt.receipt_id
                );
                assert!(
                    !source
                        .payload
                        .to_string()
                        .contains("We shared the dawn watch.")
                );
            }
            assert!(sources.view.deliveries.is_empty());
        }
        assert_eq!(cold.runtime.replay_offline().unwrap(), projection);
        drop(cold);
        assert_eq!(replay_session(path).unwrap()["live_posts"], 0);
    }
    fs::remove_dir_all(root).unwrap();
}
