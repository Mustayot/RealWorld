//! Offline controls use the product interpreter and admission path, not a
//! replacement reducer. Decisions below cannot inspect a branch name.
use super::*;

const INPUT: &str = include_str!("../../../docs/examples/source-review.json");
const SECRET: &str = "The blue mark is hollow.";
const PREDICTION: &str = "All countersigns will return to the quay.";

fn init(label: &str, input: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rw-source-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = root.with_extension("json");
    fs::write(&path, input).unwrap();
    let review = ProductWorldFixture::interpret_source(&path, "early", None).unwrap();
    let accept: Value = serde_json::from_str(&review).unwrap();
    let document =
        ProductWorldFixture::interpret_source(&path, "early", accept["accept"].as_str()).unwrap();
    assert!(!document.contains(PREDICTION));
    fs::write(&path, document).unwrap();
    let fixture = ProductWorldFixture::from_reviewed(&path).unwrap();
    fs::remove_file(&path).unwrap();
    init_fixture(&root, fixture).unwrap();
    root
}

fn holdings(s: &ProductSession) -> Vec<(String, String)> {
    let mut rows: Vec<_> = s
        .runtime
        .projection()
        .unwrap()
        .current_facts
        .into_values()
        .filter(|f| !f.retired && f.predicate == "ownership_transferred")
        .map(|f| (f.subject_ref, f.object.value))
        .collect();
    rows.sort();
    rows
}

const OFFER: &str = "I let the blue countersign fall into Ina's hand.";

fn claim(s: &mut ProductSession, input: &str, targets: &[&str]) -> Value {
    let view = product_player_sources(&s.runtime, &s.fixture).unwrap().view;
    let state = crate::product_view::witnessed_state(&s.runtime, &view, &[]).unwrap();
    let Some(row) = state["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["subject_ref"] == "blue")
    else {
        consequence_tests::next_player(json!({"kind":"idle"}));
        return s.dispatch(input).unwrap();
    };
    let witness = &row["receipt_id"];
    let mut changes = vec![];
    let mut keys = vec![];
    for target in targets {
        keys.push(*target);
        changes.push(
            json!({"op":"fact_assert","op_key":target,"subject_ref":"blue","source_refs":[witness],
            "predicate":"ownership_transferred","object":{"kind":"ref","value":target},
            "qualifiers":{"previous":row["fact_id"],"cause":"the sign falls"}}),
        );
    }
    consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":format!("{input}: the sign falls"),
        "evidence_refs":[witness],"unknowns":[],"changes":changes},
        "player_choice":{"attempt":input,"consequences":keys}}));
    s.dispatch(input).unwrap()
}

#[test]
fn scoped_deadline_and_competing_claims_are_atomic() {
    for (elapsed, duplicate, accepted) in [
        (1000, false, true),
        (1000, true, false),
        (1001, false, false),
    ] {
        let root = init("handoff", INPUT);
        let mut s = ProductSession::open(&root, None).unwrap();
        s.dispatch(&format!("wait {elapsed} ms")).unwrap();
        let before = s.runtime.projection().unwrap();
        let result = claim(
            &mut s,
            OFFER,
            if duplicate { &["ina", "sol"] } else { &["ina"] },
        );
        let expected = if accepted { "ina" } else { "player" };
        assert_eq!(
            holdings(&s),
            [
                ("blue".into(), expected.into()),
                ("green".into(), "ina".into())
            ],
            "{result}"
        );
        let after = s.runtime.projection().unwrap();
        if !accepted {
            assert_eq!(before, after);
        }
        drop(s);
        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["replayed_seq"], after.seq);
        assert!(!replay.to_string().contains(SECRET));
        let reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.runtime.projection().unwrap(), after);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
}

fn npc_handoff() {
    // Existing test-only exchange supplies the next actor-intent reply.
    consequence_tests::next_player(
        json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"green","to_actor_id":"sol"}}),
    );
}

#[test]
fn lost_and_reported_causes_do_not_schedule_a_replacement() {
    let parent = init("siblings", INPUT);
    let mut origin = ProductSession::open(&parent, None).unwrap();
    let start = origin.runtime.projection().unwrap();
    let mut snapshots = Vec::new();
    // Repeat both outcomes under different names. No arm label is supplied
    // to either policy. The history oracle reads authoritative facts separately.
    for (name, removed, report) in [
        ("north", false, false),
        ("east", true, false),
        ("west", false, true),
        ("south", true, true),
    ] {
        let root = parent.join(name);
        origin.fork(root.to_str().unwrap()).unwrap();
        let mut s = ProductSession::open(&root, None).unwrap();
        if removed {
            claim(&mut s, "I drop the blue sign into Sol's hands.", &["sol"]);
        }
        if report {
            s.player_speech("I already gave Sol the blue countersign.")
                .unwrap();
        }
        drop(s);
        let mut s = ProductSession::open(&root, None).unwrap();
        let before = s.runtime.projection().unwrap().seq;
        let response = claim(&mut s, OFFER, &["ina"]);
        assert_eq!(
            s.runtime.projection().unwrap().seq,
            before + u64::from(!removed),
            "{response}"
        );
        npc_handoff();
        s.dispatch("/step").unwrap();
        let expected = if removed { "sol" } else { "ina" };
        assert_eq!(
            holdings(&s),
            [
                ("blue".into(), expected.into()),
                ("green".into(), "sol".into())
            ]
        );
        let ina = read_product_actor(&s.runtime, &s.fixture, "ina").unwrap();
        assert_eq!(
            ina.received_messages
                .iter()
                .any(|m| m.text.contains("already gave")),
            report
        );
        assert_eq!(
            ina.deliveries
                .iter()
                .any(|d| d.item_id == "blue" && d.currently_held),
            !removed
        );
        // Continue beyond the material. No scheduled recovery of the prediction.
        let end = holdings(&s);
        s.dispatch("wait 12000 ms").unwrap();
        assert_eq!(holdings(&s), end);
        drop(s);
        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert!(!replay.to_string().contains(SECRET));
        let cold = ProductSession::open(&root, None).unwrap();
        assert_eq!(holdings(&cold), end);
        snapshots.push(end);
    }
    assert_eq!(snapshots[0], snapshots[2]);
    assert_eq!(snapshots[1], snapshots[3]);
    assert_ne!(snapshots[0], snapshots[1]);
    assert_eq!(origin.runtime.projection().unwrap(), start);
    drop(origin);
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn late_source_truth_reaches_only_the_witness_then_the_actual_listener() {
    let mut reordered: Value = serde_json::from_str(INPUT).unwrap();
    let mut lines: Vec<_> = reordered["source"].as_str().unwrap().lines().collect();
    lines.swap(7, 8);
    reordered["source"] = json!(lines.join("\n"));
    for claim in reordered["assertions"].as_array_mut().unwrap() {
        let n = &mut claim["evidence"]["line"];
        if n == 8 {
            *n = json!(9);
        } else if n == 9 {
            *n = json!(8);
        }
    }
    for text in [INPUT, &reordered.to_string()] {
        let root = init("disclosure", text);
        let mut s = ProductSession::open(&root, None).unwrap();
        s.dispatch("What can I see?").unwrap();
        let wire = |step: usize, actor: &str| {
            fs::read_to_string(
                root.join(EVIDENCE_DIR)
                    .join(format!("step-{step:03}-{actor}-ActorIntent.request.json")),
            )
            .unwrap()
        };
        assert!(!wire(0, "player").contains(SECRET));
        assert!(
            !fs::read_to_string(root.join("world.json"))
                .unwrap()
                .contains(SECRET)
        );
        consequence_tests::next_player(json!({"kind":"speak","text":SECRET}));
        s.dispatch("/step").unwrap();
        let informed = wire(1, "ina");
        assert!(informed.contains(SECRET) && informed.contains("drilled the inner cavity"));
        assert!(!informed.contains("Blue may be cracked."));
        consequence_tests::next_player(json!({"kind":"idle"}));
        s.dispatch("/step").unwrap();
        let outsider = wire(2, "sol");
        assert!(outsider.contains("Blue may be cracked."));
        assert!(!outsider.contains(SECRET));
        s.dispatch("What did I hear?").unwrap();
        let heard = wire(3, "player");
        assert!(heard.contains(SECRET));
        assert!(!heard.contains("drilled the inner cavity"));
        for wire in [heard, informed, outsider] {
            assert!(!wire.contains(PREDICTION));
            assert!(!wire.contains("through 3000"));
            assert!(!wire.contains("custody-through:"));
        }
        drop(s);
        let replay = replay_session(&root).unwrap();
        let player = &replay["player_view"]["received_messages"][0];
        assert_eq!(player["speaker_id"], "ina");
        assert_eq!(player["text"], SECRET);
        assert!(player["receipt"]["receipt_id"].is_string());
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn later_knowledge_is_not_a_trigger_but_the_law_already_applies() {
    let mut input: Value = serde_json::from_str(INPUT).unwrap();
    let law = &mut input["assertions"][3]["evidence"];
    law["learned_ms"] = json!(900);
    law["revealed_ms"] = json!(5000);
    law["via"] = json!("The charter was unsealed in the hall.");
    for (elapsed, ok) in [(1000, true), (1001, false)] {
        let root = init("hidden", &input.to_string());
        let mut s = ProductSession::open(&root, None).unwrap();
        s.dispatch(&format!("wait {elapsed} ms")).unwrap();
        npc_handoff();
        s.dispatch("/step").unwrap();
        let wire = fs::read_to_string(
            root.join(EVIDENCE_DIR)
                .join("step-000-ina-ActorIntent.request.json"),
        )
        .unwrap();
        assert!(!wire.contains("through 1500") && !wire.contains("unsealed"));
        assert_eq!(holdings(&s)[1].1, if ok { "sol" } else { "ina" });
        drop(s);
        let replay = replay_session(&root).unwrap();
        assert!(!replay.to_string().contains("through 1500"));
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn ordinary_npc_wait_requires_the_elapsed_time_path() {
    for typed in [true, false] {
        let root = init("clock", INPUT);
        let mut s = ProductSession::open(&root, None).unwrap();
        let before = s.runtime.projection().unwrap();
        let source = "position:ina:quay";
        let wait = if typed {
            json!({"kind":"act","action":{"kind":"WAIT","duration_ms":1001}})
        } else {
            json!({"kind":"open_proposal","open_proposal":{
            "disposition":"propose","reasoning_summary":"Wait for a moment.",
            "evidence_refs":[source],"unknowns":[],"changes":[{
                "op":"action_wait","op_key":"pause","actor_ref":"ina",
                "duration_ms":1001,"source_refs":[source]
            }]}})
        };
        consequence_tests::next_player(wait);
        let outcome = s.run_decisions(Some("ina")).unwrap();
        let after = s.runtime.projection().unwrap();
        if typed {
            assert_eq!(after.sim_time_ms, before.sim_time_ms + 1001, "{outcome}");
        } else {
            assert_eq!(
                outcome["actor_outcomes"][0]["error"], "UNAUTHORIZED_ACTION_FACT",
                "{outcome}"
            );
            assert_eq!(after, before);
        }
        drop(s);
        let reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.runtime.projection().unwrap(), after);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn only_a_known_deadline_interrupts_a_standing_plan_at_the_inclusive_boundary() {
    for known in [true, false] {
        let mut input: Value = serde_json::from_str(INPUT).unwrap();
        if !known {
            let evidence = &mut input["assertions"][3]["evidence"];
            evidence["learned_ms"] = json!(900);
            evidence["revealed_ms"] = json!(5000);
            evidence["via"] = json!("The charter was unsealed in the hall.");
        }
        let root = init("calendar-law", &input.to_string());
        let mut s = ProductSession::open(&root, None).unwrap();
        let start = s.runtime.projection().unwrap().sim_time_ms;
        consequence_tests::next_player(
            json!({"kind":"act","action":{"kind":"WAIT","duration_ms":10_000}}),
        );
        s.advance(1).unwrap();
        consequence_tests::next_player(json!({"kind":"idle"}));
        s.advance(1).unwrap();
        s.handle_event(PlayEvent::InputStarted).unwrap();
        drop(s);
        let mut s = ProductSession::open(&root, None).unwrap();
        assert_eq!(s.advance(5).unwrap().stop, StepStop::Paused);
        assert_eq!(s.runtime.projection().unwrap().sim_time_ms, start);
        s.handle_event(PlayEvent::Resume).unwrap();
        npc_handoff();
        s.advance(1).unwrap();
        let post = s.runtime.projection().unwrap();
        assert_eq!(post.sim_time_ms, start + if known { 1_000 } else { 10_000 });
        assert_eq!(holdings(&s)[1].1, if known { "sol" } else { "ina" });
        assert_eq!(s.runtime.replay_offline().unwrap(), post);
        let wire = fs::read_to_string(
            root.join(EVIDENCE_DIR)
                .join("step-002-ina-ActorIntent.request.json"),
        )
        .unwrap();
        assert_eq!(wire.contains("through 1500"), known);
        assert!(!wire.contains("custody-through:"));
        drop(s);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_place_cue_only_changes_the_players_own_receipt_selection() {
    let root = init("places", INPUT);
    let mut s = ProductSession::open(&root, None).unwrap();
    let notice = |text: &str| {
        consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
            "disposition":"propose","reasoning_summary":"A survey found a landing.",
            "evidence_refs":["entity:location:quay"],"unknowns":[],
            "changes":[{"op":"entity_create","op_key":"bank","local_ref":"$bank",
                "semantic_kind":"location","label":"Moon Bank","profile_text":text,
                "source_refs":["entity:location:quay"]}]}}));
    };
    notice("Only Ina saw the brass gate.");
    s.dispatch("/step").unwrap();
    notice("Vale saw a clay arch.");
    s.dispatch("I follow the shoreline.").unwrap();
    for _ in 0..17 {
        s.dispatch("wait 1 ms").unwrap();
    }
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    let head = s.runtime.projection().unwrap();
    let places: Vec<_> = head
        .entities
        .values()
        .filter(|e| e.label == "Moon Bank")
        .collect();
    assert_eq!(places.len(), 2);
    let original = product_player_sources(&s.runtime, &s.fixture).unwrap().view;
    let selected = |input| {
        crate::product_view::player_sources(&s.runtime, &s.fixture, Some(input))
            .unwrap()
            .view
    };
    let untouched = selected("I inspect the clay arch.");
    assert_eq!(json!(untouched), json!(original));
    let cued = selected("Where is Moon Bank?");
    let recalled: Vec<_> = cued
        .historical_receipt_ids
        .iter()
        .filter(|id| !original.historical_receipt_ids.contains(id))
        .collect();
    assert_eq!(recalled.len(), 1);
    assert_eq!(cued.historical_receipt_ids.len(), 16);
    assert_eq!(cued.reachable_location_ids, original.reachable_location_ids);
    assert_eq!(cued.public_material, original.public_material);
    let receipt = &head.knowledge_receipts[recalled[0]];
    assert_eq!(receipt.observer_id, "player");
    assert!(receipt.permitted_payload.contains("clay arch"));
    assert!(!receipt.permitted_payload.contains("brass gate"));
    consequence_tests::next_player(json!({"kind":"idle"}));
    s.dispatch("Where is Moon Bank?").unwrap();
    let wire = fs::read_to_string(
        root.join(EVIDENCE_DIR)
            .join("step-002-player-ActorIntent.request.json"),
    )
    .unwrap();
    assert!(wire.contains("clay arch"));
    assert!(!wire.contains("brass gate"));
    assert_eq!(s.runtime.projection().unwrap(), head);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

// The player and Ina independently give up custody. A second checkpoint
// must not erase either giver's evidence or turn a report into a transfer.
#[test]
fn forked_givers_keep_their_own_handoffs_not_a_report_or_a_later_disposition() {
    let root = init("giver", INPUT);
    let mut origin = ProductSession::open(&root, None).unwrap();
    let original = origin.runtime.projection().unwrap();
    let report = "I gave the blue countersign to Sol.";
    for (branch, give, say) in [
        ("a", false, false),
        ("b", true, false),
        ("c", false, true),
        ("d", true, true),
    ] {
        let path = root.join(branch);
        origin.fork(path.to_str().unwrap()).unwrap();
        let mut s = ProductSession::open(&path, None).unwrap();
        if give {
            claim(&mut s, OFFER, &["ina"]);
        }
        if say {
            s.player_speech(report).unwrap();
        }
        npc_handoff();
        s.dispatch("/step").unwrap();
        let expected = s.handle_line("/look");
        assert_eq!(expected.contains("转归Ina持有"), give, "{expected}");
        assert_eq!(expected.contains(report), say);
        let evidence = s.scene_evidence().unwrap();
        let anchor = s.runtime.projection().unwrap();
        let checkpoint = path.join("after");
        s.fork(checkpoint.to_str().unwrap()).unwrap();
        drop(s);
        let mut child = ProductSession::open(&checkpoint, None).unwrap();
        assert_eq!(child.handle_line("/look"), expected);
        assert_eq!(child.scene_evidence().unwrap(), evidence);
        let baseline_player = product_player_sources(&child.runtime, &child.fixture).unwrap();
        let baseline_ina = product_actor_sources(&child.runtime, &child.fixture, "ina").unwrap();
        let step = child.cursor.next_step;
        child.dispatch("Which countersigns did I pass on?").unwrap();
        for actor in ["ina", "sol"] {
            consequence_tests::next_player(
                json!({"kind":"act","action":{"kind":"WAIT","duration_ms":1}}),
            );
            child.run_decisions(Some(actor)).unwrap();
        }
        let player = role_tests::wire(&checkpoint, step, "player");
        let ina = role_tests::wire(&checkpoint, step + 1, "ina");
        let sol = role_tests::wire(&checkpoint, step + 2, "sol");
        check_giver(
            &player,
            "blue",
            "ina",
            give,
            &anchor,
            &baseline_player.view.historical_receipt_ids,
        );
        check_giver(
            &ina,
            "green",
            "sol",
            true,
            &anchor,
            &baseline_ina.view.historical_receipt_ids,
        );
        // Sol gets only the green delivery. Neither the attempted method
        // nor a different pair's report or handoff travels with it.
        let (outsider, _) = offline::ordered_input(&sol).unwrap();
        assert_eq!(outsider["deliveries"].as_array().unwrap().len(), 1);
        assert_eq!(outsider["deliveries"][0]["item_id"], "green");
        assert!(outsider["received_messages"].as_array().unwrap().is_empty());
        for private in [report, SECRET, "the sign falls", PREDICTION] {
            assert!(!sol.to_string().contains(private));
        }
        assert!(!player.to_string().contains(SECRET));
        assert!(!ina.to_string().contains("the sign falls"));
        let (fields, _) = offline::ordered_input(&ina).unwrap();
        assert_eq!(
            fields["received_messages"].to_string().contains(report),
            say
        );
        assert_eq!(
            fields["ordinary_play"]["facts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["subject_ref"] == "blue"),
            give
        );
        if give {
            // An unwitnessed onward transfer must not change the giver's
            // account, even in a descendant whose anchor has retired it.
            role_tests::act_as(
                &mut child,
                "ina",
                Action::Transfer {
                    item_id: "blue".into(),
                    to_actor_id: "sol".into(),
                },
            );
            assert_eq!(
                holdings(&child),
                [
                    ("blue".into(), "sol".into()),
                    ("green".into(), "sol".into())
                ]
            );
            let after_question = child.handle_line("/look");
            assert!(after_question.contains(&expected));
            let later = path.join("later");
            child.fork(later.to_str().unwrap()).unwrap();
            let mut cold = ProductSession::open(&later, None).unwrap();
            assert_eq!(cold.handle_line("/look"), after_question);
            assert_eq!(cold.scene_evidence().unwrap(), evidence);
            let step = cold.cursor.next_step;
            cold.dispatch("Which countersigns did I pass on?").unwrap();
            check_giver(
                &role_tests::wire(&later, step, "player"),
                "blue",
                "ina",
                true,
                &anchor,
                &baseline_player.view.historical_receipt_ids,
            );
            drop(cold);
            assert_eq!(replay_session(&later).unwrap()["live_posts"], 0);
        }
        drop(child);
        assert_eq!(replay_session(&checkpoint).unwrap()["live_posts"], 0);
    }
    assert_eq!(origin.runtime.projection().unwrap(), original);
    drop(origin);
    fs::remove_dir_all(root).unwrap();
}

fn check_giver(
    wire: &Value,
    item: &str,
    to: &str,
    gave: bool,
    anchor: &crate::OpenProjection,
    comparison: &[String],
) {
    let (state, _) = offline::ordered_input(wire).unwrap();
    assert_eq!(
        state["ordinary_play"]["facts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["subject_ref"] == item),
        !gave
    );
    let mut receipts = vec![];
    for source in consequence_tests::recall::history(wire) {
        let p = &source["payload"];
        let Some(claims) = p["permitted_payload"]["claims"].as_array() else {
            continue;
        };
        for claim in claims {
            let Some(fact) = claim
                .as_str()
                .and_then(|text| serde_json::from_str::<crate::OpenFact>(text).ok())
            else {
                continue;
            };
            if fact.predicate == "ownership_transferred" && fact.object.value != state["actor_id"] {
                assert_eq!(fact.subject_ref, item);
                assert_eq!(fact.object.value, to);
                assert!(!fact.retired);
                assert_eq!(p["owner"], state["actor_id"]);
                assert_eq!(p["schema"], "g2.scoped.fork-retrieval/1");
                let id = &p["source_receipt_refs"][0];
                assert!(
                    state["historical_receipt_ids"]
                        .as_array()
                        .unwrap()
                        .contains(id)
                );
                let id = id.as_str().unwrap();
                let original = &anchor.knowledge_receipts[id];
                assert_eq!(original.observer_id, state["actor_id"]);
                assert_eq!(original.source_event_ref, p["source_event_id"]);
                assert_eq!(
                    serde_json::from_str::<Value>(&original.permitted_payload).unwrap(),
                    p["permitted_payload"]
                );
                assert!(!comparison.iter().any(|r| r == id));
                receipts.push(id.to_owned());
            }
        }
    }
    assert_eq!(
        receipts.len(),
        usize::from(gave),
        "{} missing {item} handoff history",
        state["actor_id"]
    );
}

#[test]
fn quoting_the_exact_handoff_in_the_same_event_is_not_authorship() {
    let root = init("quotation", INPUT);
    let mut origin = ProductSession::open(&root, None).unwrap();
    let parallel = root.join("parallel");
    origin.fork(parallel.to_str().unwrap()).unwrap();
    let give = Action::Transfer {
        item_id: "green".into(),
        to_actor_id: "sol".into(),
    };
    // Obtain the exact assertion bytes, including their host-assigned ID.
    role_tests::act_as(&mut origin, "ina", give.clone());
    let event = origin.runtime.events().unwrap().pop().unwrap();
    let claim = crate::canonical_json(&event.normalized_changes[0].data).unwrap();
    let words = String::from_utf8(claim).unwrap();
    drop(origin);

    let mut s = ProductSession::open(&parallel, None).unwrap();
    let pair = ActionIntent::with_id(
        "paired",
        vec![
            ActionStep {
                step_id: "one".into(),
                depends_on: vec![],
                action: give,
            },
            ActionStep {
                step_id: "two".into(),
                depends_on: vec!["one".into()],
                action: Action::Communicate {
                    recipient_ids: vec!["player".into()],
                    channel: "speech".into(),
                    speech_text: words.clone(),
                },
            },
        ],
    )
    .unwrap();
    let accepted = s
        .runtime
        .product_submit_actor_action(
            AuthContext::Npc("ina".into()),
            "Read back the receipt",
            pair,
            None,
        )
        .unwrap()
        .event
        .unwrap();
    let actual = s.runtime.events().unwrap().pop().unwrap();
    assert_eq!(accepted.event_id, actual.event_id);
    assert_eq!(
        actual.normalized_changes[0].data,
        event.normalized_changes[0].data
    );
    let child = root.join("heard");
    s.fork(child.to_str().unwrap()).unwrap();
    drop(s);
    let mut cold = ProductSession::open(&child, None).unwrap();
    let look = cold.handle_line("/look");
    assert!(look.contains(&format!("Ina说：「{words}」")), "{look}");
    assert!(!look.contains("转归Sol持有"));
    let evidence = cold.scene_evidence().unwrap();
    assert_eq!(evidence["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(evidence["evidence"][0]["facts"], json!([]));
    assert!(cold.scene().unwrap().pending);
    drop(cold);
    fs::remove_dir_all(root).unwrap();
}

const QUESTION: &str = "Should I pass the green sign to Sol?";

// A single offline decision rule over the delivered wire. The responder
// sees no branch name, test outcome or producer-side history.
pub(super) fn answer_at_cutoff(request: &ModelRequest) -> Result<Value> {
    let body = parse_json_persisted(&request.body)?;
    let (fields, _) = offline::ordered_input(&body)?;
    let state = Value::Object(fields);
    assert_eq!(state["actor_id"], "ina");
    let asked = state["recent_action_results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| {
            a["kind"] == "COMMUNICATE"
                && a["result"]["text"] == QUESTION
                && a["result"]["listener_refs"] == json!(["player"])
        });
    let yes = state["received_messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["speaker_id"] == "player" && m["text"] == "Yes.");
    eprintln!("own question={asked}, affirmative reply={yes}");
    Ok(if asked && yes {
        json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"green","to_actor_id":"sol"}})
    } else {
        json!({"kind":"idle"})
    })
}

#[test]
fn a_pending_speakers_question_survives_a_fork_at_the_cutoff() {
    let root = init("answer", INPUT);
    let mut s = ProductSession::open(&root, None).unwrap();
    let start = s.runtime.projection().unwrap().sim_time_ms;
    consequence_tests::next_player(json!({"kind":"speak","text":QUESTION}));
    let first = s.advance(1).unwrap();
    assert_eq!(first.stop, StepStop::Visible);
    assert!(first.text.contains(QUESTION));
    consequence_tests::next_player(json!({"kind":"idle"}));
    s.dispatch("/silent").unwrap();
    assert!(s.scene().unwrap().pending);
    let due = start + 1_000;
    assert_eq!(
        s.runtime.projection().unwrap().availability["ina"].due_ms,
        Some(due)
    );
    s.handle_event(PlayEvent::FocusLost).unwrap();
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    assert_eq!(s.advance(1).unwrap().stop, StepStop::Paused);
    s.handle_event(PlayEvent::Resume).unwrap();
    let anchor = s.runtime.projection().unwrap();
    let expected = s.npc_material("ina").unwrap().0.view.recent_actions;
    assert_eq!(expected.len(), 1);
    let event_id = &expected[0]["event_id"];
    let receipt = anchor
        .knowledge_receipts
        .values()
        .find(|r| r.observer_id == "ina" && r.source_event_ref == *event_id)
        .unwrap();
    let child = root.join("child");
    let declined = root.join("declined");
    let silent = root.join("silent");
    for path in [&child, &declined, &silent] {
        s.fork(path.to_str().unwrap()).unwrap();
    }
    drop(s);
    let cutoff = root.join("at-cutoff");
    for (path, answer) in [
        (&root, Some("Yes.")),
        (&declined, Some("No.")),
        (&silent, None),
        (&child, Some("Yes.")),
        (&cutoff, Some("Yes.")),
    ] {
        let mut s = ProductSession::open(path, None).unwrap();
        assert_eq!(
            s.runtime.projection().unwrap().sim_time_ms,
            if path == &cutoff { due } else { start }
        );
        assert!(s.opening(&s.banner()).unwrap().1);
        if path != &root {
            let control = product_actor_sources(&s.runtime, &s.fixture, "ina").unwrap();
            assert!(control.view.recent_actions.is_empty());
            assert!(
                !control
                    .view
                    .historical_receipt_ids
                    .contains(&receipt.receipt_id)
            );
        }
        if let Some(words) = answer {
            if path != &cutoff {
                s.dispatch("wait 1000 ms").unwrap();
            }
            if path == &child {
                s.fork(cutoff.to_str().unwrap()).unwrap();
            }
            s.dispatch(&format!("/say {words}")).unwrap();
        }
        let step = s.cursor.next_step;
        consequence_tests::CHECK_REPLY.set(true);
        let result = s.dispatch("/silent").unwrap();
        assert_eq!(result["stop"], "QuietBound", "{result:?}");
        assert_eq!(s.scene().unwrap().pending, answer.is_none());
        let post = s.runtime.projection().unwrap();
        assert_eq!(post.sim_time_ms, due);
        assert_eq!(s.cursor.next_step, step + 1);
        let released = answer == Some("Yes.");
        assert_eq!(holdings(&s)[1].1, if released { "sol" } else { "ina" });
        check_question_wire(
            &role_tests::wire(path, step, "ina"),
            &expected,
            &receipt.receipt_id,
            (path != &root).then_some(post.branch_id.as_str()),
            due,
            answer.is_some(),
        );
        if released {
            // Sol is entitled to the delivery, not the question or answer.
            consequence_tests::next_player(json!({"kind":"idle"}));
            s.advance(1).unwrap();
            let outside = role_tests::wire(path, step + 1, "sol");
            let (fields, _) = offline::ordered_input(&outside).unwrap();
            assert_eq!(fields["deliveries"].as_array().unwrap().len(), 1);
            assert_eq!(fields["deliveries"][0]["item_id"], "green");
            assert!(fields["received_messages"].as_array().unwrap().is_empty());
            assert!(!outside.to_string().contains(QUESTION));
            assert_eq!(s.runtime.projection().unwrap().sim_time_ms, due);
        }
        let head = s.runtime.projection().unwrap();
        assert_eq!(head, s.runtime.replay_offline().unwrap());
        drop(s);
        assert_eq!(replay_session(path).unwrap()["live_posts"], 0);
        let cold = ProductSession::open(path, None).unwrap();
        assert_eq!(cold.runtime.projection().unwrap(), head);
        assert_eq!(holdings(&cold)[1].1, if released { "sol" } else { "ina" });
    }
    check_quoted_question(&root, &declined);
    fs::remove_dir_all(root).unwrap();
}

fn check_question_wire(
    wire: &Value,
    expected: &[Value],
    receipt_id: &str,
    branch: Option<&str>,
    due: u64,
    answered: bool,
) {
    let (state, _) = offline::ordered_input(wire).unwrap();
    assert_eq!(state["recent_action_results"], json!(expected));
    assert_eq!(
        state["ordinary_play"]["opportunity"]["new_receipt"],
        answered
    );
    assert_eq!(
        state["ordinary_play"]["opportunity"]["previous_due_ms"],
        due
    );
    assert!(consequence_tests::recall::history(wire).any(|r| {
        let payload = &r["payload"];
        payload["owner"] == "ina"
            && payload["source_event_id"] == expected[0]["event_id"]
            && payload["source_receipt_refs"] == json!([receipt_id])
            && (branch.is_none_or(|id| payload["fork_origin"]["branch_id"] == id))
    }));
}

fn check_quoted_question(root: &Path, declined: &Path) {
    // After Ina's later idle grant the old question is not recoverable
    // as the latest action. Hearing someone quote it cannot resurrect it.
    let mut s = ProductSession::open(declined, None).unwrap();
    s.player_speech(QUESTION).unwrap();
    let quote = root.join("quote");
    s.fork(quote.to_str().unwrap()).unwrap();
    drop(s);
    let mut other = ProductSession::open(&quote, None).unwrap();
    other.player_speech("Yes.").unwrap();
    let step = other.cursor.next_step;
    consequence_tests::CHECK_REPLY.set(true);
    other.advance(1).unwrap();
    let (fields, _) = offline::ordered_input(&role_tests::wire(&quote, step, "ina")).unwrap();
    assert!(
        fields["recent_action_results"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        fields["received_messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["speaker_id"] == "player" && m["text"] == QUESTION)
    );
    assert_eq!(holdings(&other)[1].1, "ina");
    drop(other);
}

#[test]
fn a_witnessed_place_keeps_its_description_in_the_current_scene() {
    let root = init("scene-description", INPUT);
    let mut s = ProductSession::open(&root, None).unwrap();
    let start = root.join("before-discovery");
    s.fork(start.to_str().unwrap()).unwrap();

    let source = "entity:location:quay";
    let label = "Moon Bank";
    let private = "Ina saw a hidden brass gate.";
    let description = "Wet steps lead to a stone bench.";
    consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":"A survey found a landing.",
        "evidence_refs":[source],"unknowns":[],
        "changes":[{"op":"entity_create","op_key":"bank","local_ref":"$bank",
            "semantic_kind":"location","label":label,"profile_text":private,
            "source_refs":[source]}]}}));
    s.run_decisions(Some("ina")).unwrap();
    role_tests::act_as(
        &mut s,
        "ina",
        Action::Move {
            destination_id: "garden".into(),
        },
    );
    assert!(
        s.runtime
            .projection()
            .unwrap()
            .current_facts
            .values()
            .any(|fact| {
                !fact.retired
                    && fact.subject_ref == "ina"
                    && fact.predicate == "position_changed"
                    && fact.object.value == "garden"
            })
    );

    let view = product_player_sources(&s.runtime, &s.fixture).unwrap().view;
    let state = crate::product_view::witnessed_state(&s.runtime, &view, &[]).unwrap();
    let position = state["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|fact| fact["predicate"] == "position_changed" && fact["subject_ref"] == "player")
        .unwrap();
    let receipt = &position["receipt_id"];
    let attempt = "I walk out to the newly discovered Moon Bank.";
    let cause = "The bank lies just beyond the quay.";
    consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":format!("{attempt}: {cause}"),
        "evidence_refs":[receipt],"unknowns":[],
        "changes":[{"op":"entity_create","op_key":"discover","local_ref":"$bank",
            "semantic_kind":"location","label":label,"profile_text":description,
            "source_refs":[receipt]},
            {"op":"fact_assert","op_key":"arrive","subject_ref":"player","predicate":"position_changed",
            "object":{"kind":"ref","value":"$bank"},"source_refs":[receipt],
            "qualifiers":{"previous":position["fact_id"],"cause":cause}}]},
            "player_choice":{"attempt":attempt,"consequences":["discover","arrive"]}}));
    let arrival = s.handle_line(attempt);
    assert_eq!(arrival.matches(description).count(), 1, "{arrival}");
    assert!(!arrival.contains(private), "{arrival}");
    assert!(!arrival.contains("从这里可通往"), "{arrival}");
    assert_eq!(
        s.runtime
            .projection()
            .unwrap()
            .entities
            .values()
            .filter(|e| e.label == label)
            .count(),
        2
    );
    let child = root.join("after-discovery");
    s.fork(child.to_str().unwrap()).unwrap();

    // Depart the newly discovered location, with the same ordinary guarded
    // proposal path and a different output from the synthetic responder.
    let view = product_player_sources(&s.runtime, &s.fixture).unwrap().view;
    let state = crate::product_view::witnessed_state(&s.runtime, &view, &[]).unwrap();
    let position = state["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|fact| fact["predicate"] == "position_changed" && fact["subject_ref"] == "player")
        .unwrap();
    let receipt = &position["receipt_id"];
    let attempt = "I retrace my steps back to the quay.";
    let cause = "I turn back beside the stone bench.";
    consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":format!("{attempt}: {cause}"),
        "evidence_refs":[receipt],"unknowns":[],
        "changes":[{"op":"fact_assert","op_key":"return","subject_ref":"player",
            "predicate":"position_changed","object":{"kind":"ref","value":"quay"},
            "source_refs":[receipt],"qualifiers":{"previous":position["fact_id"],"cause":cause}}]},
        "player_choice":{"attempt":attempt,"consequences":["return"]}}));
    s.handle_line(attempt);
    assert_eq!(s.scene().unwrap().location.as_deref(), Some("Chart House"));
    let returned = root.join("after-departure");
    s.fork(returned.to_str().unwrap()).unwrap();
    drop(s);

    let mut s = ProductSession::open(&start, None).unwrap();
    let before = s.opening(&s.banner()).unwrap().0;
    assert!(
        !before.contains(label) && !before.contains(description),
        "{before}"
    );
    let no_match = s.handle_line(&format!("/look find {description}"));
    assert!(no_match.contains("没有匹配的见闻。"), "{no_match}");
    drop(s);
    let expected = format!("你在 {label}。{description}");
    {
        let mut s = ProductSession::open(&child, None).unwrap();
        let head = s.runtime.projection().unwrap();
        let opening = s.opening(&s.banner()).unwrap().0;
        let look = s.handle_line("/look");
        for text in [opening, look] {
            assert!(text.lines().any(|line| line == expected), "{text}");
            assert!(!text.contains(private), "{text}");
        }
        assert_eq!(s.runtime.projection().unwrap(), head);
        drop(s);
        let replay = replay_session(&child).unwrap();
        assert_eq!(replay["replayed_seq"], head.seq);
        assert_eq!(replay["live_posts"], 0);
    }
    for path in [&root, &returned] {
        let mut cold = ProductSession::open(path, None).unwrap();
        let head = cold.runtime.projection().unwrap();
        let look = cold.handle_line("/look find 你到了 Moon Bank。");
        assert!(look.contains("你到了 Moon Bank。"), "{look}");
        assert!(
            !look.contains(private) && !look.starts_with(&expected),
            "{look}"
        );
        assert!(
            !look
                .lines()
                .any(|line| line.starts_with("从这里可通往") && line.contains(label))
        );
        // After departure, the landmark is history, not the current scene.
        // Query by its original details, not just the surviving place name.
        let landmark = cold.handle_line(&format!("/look find {description}"));
        let entry = format!("{label}：{description}");
        assert_eq!(
            landmark.lines().filter(|line| *line == entry).count(),
            1,
            "matching discovery for fork={}: {landmark}",
            path == &returned,
        );
        assert!(
            landmark.starts_with("你在 Chart House。")
                && landmark
                    .lines()
                    .any(|line| line == "从这里可通往 Salt Garden。")
                && !landmark.contains(private),
            "{landmark}"
        );
        let unseen = cold.handle_line("/look find 你到了 Salt Garden。");
        assert!(unseen.contains("没有匹配的见闻。"), "{unseen}");
        assert_eq!(cold.runtime.replay_offline().unwrap(), head);
        drop(cold);
        assert_eq!(replay_session(path).unwrap()["live_posts"], 0);
    }

    let mut cold = ProductSession::open(&root, None).unwrap();
    let scene = cold.scene().unwrap();
    let known = scene
        .observations
        .iter()
        .find(|o| {
            o.details.iter().any(|d| {
                matches!(d, crate::product_view::scene::Detail::Entity {label, description: desc}
            if label == "Moon Bank" && desc == description)
            })
        })
        .unwrap()
        .receipt
        .receipt_id
        .clone();
    let before = cold.runtime.projection().unwrap();
    let place = before
        .entities
        .values()
        .find(|e| e.label == label && e.profile_text == description)
        .unwrap();
    let view = product_player_sources(&cold.runtime, &cold.fixture)
        .unwrap()
        .view;
    let state = crate::product_view::witnessed_state(&cold.runtime, &view, &[]).unwrap();
    let position = state["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["subject_ref"] == "player" && f["predicate"] == "position_changed")
        .unwrap();
    let receipt = &position["receipt_id"];
    let attempt = "I walk back to Moon Bank.";
    let cause = "I follow the same stone steps back to the bench.";
    consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":format!("{attempt}: {cause}"),
        "evidence_refs":[receipt, known],"unknowns":[],
        "changes":[{"op":"fact_assert","op_key":"revisit","subject_ref":"player",
            "predicate":"position_changed","object":{"kind":"ref","value":place.entity_id},
            "source_refs":[receipt, known],"qualifiers":{"previous":position["fact_id"],"cause":cause}}]},
        "player_choice":{"attempt":attempt,"consequences":["revisit"]}}));
    let revisit = cold.handle_line(attempt);
    assert_eq!(
        cold.scene().unwrap().location.as_deref(),
        Some(label),
        "{revisit}"
    );
    let after = cold.runtime.projection().unwrap();
    assert_eq!(after.seq, before.seq + 1);
    let look = cold.handle_line("/look");
    assert!(look.contains(description), "{look}");
    assert!(revisit.contains(description), "{revisit}");
    assert_eq!(revisit.matches(description).count(), 1);
    assert_eq!(cold.runtime.projection().unwrap(), after);

    let attempt = "I check the footing and the direction of the notice.";
    consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":"The landing is wet and the notice points to it.",
        "evidence_refs":[known, receipt],"unknowns":[],
        "changes":[
            {"op":"fact_assert","op_key":"footing","subject_ref":place.entity_id,
             "predicate":"footing","object":{"kind":"text","value":"wet stone"},
             "source_refs":[known],"qualifiers":{}},
            {"op":"fact_assert","op_key":"notice","subject_ref":"quay",
             "predicate":"notice_points_to","object":{"kind":"ref","value":place.entity_id},
             "source_refs":[receipt,known],"qualifiers":{}}
        ]},
        "player_choice":{"attempt":attempt,"consequences":["footing","notice"]}}));
    let changes = cold.handle_line(attempt);
    let changed = cold.runtime.projection().unwrap();
    assert_eq!(changed.seq, after.seq + 1, "{changes}");
    let expected = [
        "Moon Bank的footing：wet stone",
        "Chart House的notice points to：Moon Bank",
    ];
    for line in expected {
        assert!(changes.lines().any(|text| text == line), "{changes}");
    }
    assert!(!changes.contains(&place.entity_id), "{changes}");
    assert!(!changes.contains(private), "{changes}");
    cold.quit().unwrap();
    drop(cold);

    let mut reopened = ProductSession::open(&root, None).unwrap();
    let look = reopened.handle_line("/look all");
    for line in expected {
        assert_eq!(
            look.lines().filter(|text| *text == line).count(),
            1,
            "{look}"
        );
    }
    assert!(!look.contains(private), "{look}");
    assert_eq!(reopened.runtime.replay_offline().unwrap(), changed);
    drop(reopened);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_cold_visit_remembers_a_discovered_place_without_listing_it_as_an_exit() {
    let root = init("remembered-places", INPUT);
    let mut s = ProductSession::open(&root, None).unwrap();
    let earlier_fork = root.join("before-discovery");
    s.fork(earlier_fork.to_str().unwrap()).unwrap();

    let public = "Willow Landing";
    let other = "Unseen Inlet";
    let description = "A stone bell stands by the water.";
    let notice = |label: &str, profile: &str| {
        consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
            "disposition":"propose","reasoning_summary":"A survey found a landing.",
            "evidence_refs":["entity:location:quay"],"unknowns":[],
            "changes":[{"op":"entity_create","op_key":"landing","local_ref":"$landing",
                "semantic_kind":"location","label":label,"profile_text":profile,
                "source_refs":["entity:location:quay"]}]}}));
    };
    notice(other, "Ina notices a sheet of slate.");
    s.dispatch("/step").unwrap();
    notice(public, description);
    let discovery = s.handle_line("I look down the shoreline for a landing.");
    assert!(discovery.contains(description), "{discovery}");
    for _ in 0..6 {
        s.dispatch("wait 1 ms").unwrap();
    }
    assert!(
        s.runtime
            .projection()
            .unwrap()
            .entities
            .values()
            .any(|e| e.label == other)
    );

    let later_fork = root.join("after-discovery");
    s.fork(later_fork.to_str().unwrap()).unwrap();
    drop(s);

    let line = format!("你记得这些地名（不代表有路可达）：{public}。");
    for (path, saw_landing) in [(&root, true), (&later_fork, true), (&earlier_fork, false)] {
        let mut cold = ProductSession::open(path, None).unwrap();
        let before = cold.runtime.projection().unwrap();
        let opening = cold.opening(&cold.banner()).unwrap().0;
        let look = cold.handle_line("/look");
        for text in [opening, look] {
            assert_eq!(text.lines().any(|row| row == line), saw_landing, "{text}");
            assert!(
                !text.contains(other) && !text.contains(description),
                "{text}"
            );
            assert!(
                !text
                    .lines()
                    .any(|row| row.starts_with("从这里可通往") && row.contains(public)),
                "{text}"
            );
        }
        let record = format!("{public}：{description}");
        for query in [format!("/look find {description}"), "/look all".into()] {
            let lookup = cold.handle_line(&query);
            assert_eq!(
                lookup.lines().filter(|line| *line == record).count(),
                usize::from(saw_landing),
                "{query}: {lookup}"
            );
        }
        assert_eq!(cold.runtime.projection().unwrap(), before);
        drop(cold);
        let replay = replay_session(path).unwrap();
        assert_eq!(replay["replayed_seq"], before.seq);
        assert_eq!(replay["live_posts"], 0);
    }
    fs::remove_dir_all(root).unwrap();
}

// A characterization of ordinary offline decisions, not a prescription for
// how long travel should take. Neither responder receives a branch name.
#[test]
fn departure_clock_common_checkpoint() {
    let parent = init("departure", INPUT);
    let mut origin = ProductSession::open(&parent, None).unwrap();
    // The early entry starts at source time 500 ms, not at the simulation clock's seed.
    let initial_sim = origin.runtime.projection().unwrap().sim_time_ms;
    let deadline_elapsed = 1500 - 500;
    origin.dispatch("wait 999 ms").unwrap();
    let start = origin.runtime.projection().unwrap();
    assert_eq!(start.sim_time_ms.checked_sub(initial_sim), Some(999));
    let attempt = "go Salt Garden";
    for (name, decision) in [("one", "act"), ("two", "open_proposal"), ("three", "stay")] {
        let root = parent.join(name);
        let fork = origin.fork(root.to_str().unwrap()).unwrap();
        assert_eq!(fork["common_history_open_head_digest"], start.head_digest);
        let mut s = ProductSession::open(&root, None).unwrap();
        let before = s.runtime.projection().unwrap();
        assert_eq!(before.sim_time_ms, start.sim_time_ms);
        let view = product_player_sources(&s.runtime, &s.fixture).unwrap().view;
        assert_eq!(view.location_id.as_deref(), Some("quay"));
        assert!(view.reachable_location_ids.iter().any(|id| id == "garden"));
        if decision != "stay" {
            let reply = if decision == "act" {
                json!({"kind":"act","action":{"kind":"MOVE","destination_id":"garden"}})
            } else {
                let state = crate::product_view::witnessed_state(&s.runtime, &view, &[]).unwrap();
                let position = state["facts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| {
                        row["subject_ref"] == "player" && row["predicate"] == "position_changed"
                    })
                    .unwrap();
                let receipt = position["receipt_id"].as_str().unwrap();
                assert_eq!(before.knowledge_receipts[receipt].observer_id, "player");
                let cause = "The route from the Chart House to the Salt Garden is open.";
                json!({"kind":"open_proposal","open_proposal":{
                    "disposition":"propose","reasoning_summary":format!("{attempt}: {cause}"),
                    "evidence_refs":[receipt],"unknowns":[],
                    "changes":[{"op":"fact_assert","op_key":"walk","subject_ref":"player",
                        "predicate":"position_changed","object":{"kind":"ref","value":"garden"},
                        "source_refs":[receipt],"qualifiers":{"previous":position["fact_id"],"cause":cause}}]},
                    "player_choice":{"attempt":attempt,"consequences":["walk"]}})
            };
            consequence_tests::next_player(reply);
            let out = s.dispatch(attempt).unwrap();
            assert_eq!(out["decision"]["kind"], decision, "{out}");
        }
        let arrival = s.runtime.projection().unwrap();
        let player = read_product_player(&s.runtime, &s.fixture).unwrap();
        let destination = if decision == "stay" { "quay" } else { "garden" };
        assert_eq!(player.location_id.as_deref(), Some(destination));
        let elapsed = arrival.sim_time_ms.checked_sub(start.sim_time_ms).unwrap();
        let since_entry = arrival.sim_time_ms.checked_sub(initial_sim).unwrap();
        let timely = since_entry <= deadline_elapsed;
        if decision == "stay" {
            assert_eq!(arrival, before);
        } else {
            assert_eq!(arrival.seq, before.seq + 1);
        }
        assert_eq!(holdings(&s)[1].1, "ina");
        npc_handoff();
        let outcome = s.run_decisions(Some("ina")).unwrap();
        let handoff = &outcome["actor_outcomes"][0];
        assert_eq!(handoff["actor_id"], "ina");
        assert_eq!(
            handoff["decision"]["action"]["kind"], "TRANSFER",
            "{handoff}"
        );
        let after = s.runtime.projection().unwrap();
        eprintln!(
            "{decision}: elapsed={elapsed} ms, timely={timely}, custody={:?}",
            holdings(&s)
        );
        assert_eq!(
            holdings(&s),
            [
                ("blue".into(), "player".into()),
                ("green".into(), if timely { "sol" } else { "ina" }.into())
            ],
            "{outcome}"
        );
        let sol = read_product_actor(&s.runtime, &s.fixture, "sol").unwrap();
        assert_eq!(
            sol.deliveries
                .iter()
                .any(|d| d.currently_held && d.item_id == "green"),
            timely
        );
        assert!(
            !read_product_player(&s.runtime, &s.fixture)
                .unwrap()
                .deliveries
                .iter()
                .any(|d| d.item_id == "green")
        );
        drop(s);
        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["replayed_seq"], after.seq);
        assert!(!replay.to_string().contains(SECRET));
        let cold = ProductSession::open(&root, None).unwrap();
        assert_eq!(cold.runtime.projection().unwrap(), after);
    }
    assert_eq!(origin.runtime.projection().unwrap(), start);
    drop(origin);
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn a_cold_player_can_use_a_previously_witnessed_named_artifact() {
    const LABEL: &str = "slate gauge";
    const USABLE: &str = "Its straight edge is good for aligning charts.";
    const CRACKED: &str = "Its curved edge is chipped.";
    const UNSEEN: &str = "It lies in Ina's closed case.";
    let root = init("artifact-use", INPUT);
    let mut session = ProductSession::open(&root, None).unwrap();
    let sibling = root.join("before-find");
    session.fork(sibling.to_str().unwrap()).unwrap();
    let position = "entity:location:quay";
    for (step, description) in [("bench", USABLE), ("drawer", CRACKED), ("case", UNSEEN)] {
        let line = format!("Check the {step} for measuring equipment.");
        let change = json!({
            "op":"entity_create", "op_key":"find", "local_ref":"$gauge",
            "semantic_kind":"artifact", "label":LABEL, "profile_text":description,
            "source_refs":[position]
        });
        let mut reply = json!({"kind":"open_proposal", "open_proposal":{
            "disposition":"propose", "reasoning_summary":"A gauge is there.",
            "evidence_refs":[position], "unknowns":[], "changes":[change]
        }});
        if step == "case" {
            consequence_tests::next_player(reply);
            session.run_decisions(Some("ina")).unwrap();
        } else {
            reply["player_choice"] = json!({"attempt":line,"consequences":["find"]});
            consequence_tests::next_player(reply);
            session.handle_line(&line);
        }
        assert!(
            session
                .runtime
                .projection()
                .unwrap()
                .entities
                .values()
                .any(|entity| { entity.label == LABEL && entity.profile_text == description })
        );
    }
    // Fork after the pure discoveries, but before either history uses the tool.
    let discovered = session.runtime.projection().unwrap();
    let child = root.join("after-find");
    session.fork(child.to_str().unwrap()).unwrap();
    session.quit().unwrap();
    drop(session);

    // Exact waits fill the same bounded ordinary window as unrelated play.
    // Neither they nor a cold reopen tell the model where to find the gauge.
    for (path, witnessed) in [(&root, true), (&sibling, false), (&child, true)] {
        let mut s = ProductSession::open(path, None).unwrap();
        s.handle_line("/resume");
        for _ in 0..18 {
            s.dispatch("wait 1 ms").unwrap();
        }
        s.quit().unwrap();
        let prefix = s.runtime.projection().unwrap();
        drop(s);
        let mut cold = ProductSession::open(path, None).unwrap();
        assert_eq!(cold.runtime.projection().unwrap(), prefix);
        cold.handle_line("/resume");

        // Explicit history should show the same individually witnessed discoveries
        // before use on either side of a post-discovery fork, never a namesake
        // someone else found. Finding the object did not transfer it to us.
        for query in ["/look all", "/look find slate gauge"] {
            let history = cold.handle_line(query);
            for description in [USABLE, CRACKED] {
                let entry = format!("{LABEL}：{description}");
                assert_eq!(
                    history.lines().filter(|line| *line == entry).count(),
                    usize::from(witnessed),
                    "{query}, post-discovery fork={}, {history}",
                    path == &child,
                );
            }
            assert!(!history.contains(UNSEEN), "{history}");
        }
        assert_eq!(cold.runtime.projection().unwrap(), prefix);

        let attempted = "I align the coastal charts using the straight-edged slate gauge.";
        let probe = |s: &mut ProductSession, input| {
            let index = s.cursor.next_step;
            consequence_tests::next_player(json!({"kind":"idle"}));
            s.handle_line(input);
            role_tests::wire(path, index, "player")
        };
        let records = |body: &Value| -> Vec<(String, crate::OpenEntity)> {
            consequence_tests::recall::history(body)
                .flat_map(|record| {
                    let p = &record["payload"];
                    let receipt = p["source_receipt_refs"][0].as_str().map(str::to_owned);
                    p["permitted_payload"]["claims"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|claim| {
                            serde_json::from_str::<crate::OpenEntity>(claim.as_str()?).ok()
                        })
                        .filter(|entity| entity.label == LABEL)
                        .filter_map(move |entity| Some((receipt.clone()?, entity)))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        assert!(records(&probe(&mut cold, "I look at the survey charts.")).is_empty());
        let wire = probe(&mut cold, attempted);
        let matches = records(&wire);
        assert_eq!(
            matches.len(),
            if witnessed { 2 } else { 0 },
            "same exact-name attempt after cold return, witnessed={witnessed}, candidates={matches:?}"
        );
        assert_eq!(cold.runtime.projection().unwrap(), prefix);
        if !witnessed {
            let look = cold.handle_line("/look find slate gauge");
            assert!(look.contains("没有匹配"), "{look}");
            continue;
        }
        assert!(
            matches
                .iter()
                .any(|(_, entity)| entity.profile_text == CRACKED)
        );
        let (receipt, gauge) = matches
            .iter()
            .find(|(_, entity)| entity.profile_text == USABLE)
            .unwrap();
        assert!(
            !matches
                .iter()
                .any(|(_, entity)| entity.profile_text == UNSEEN)
        );
        if path == &child {
            let original = &discovered.knowledge_receipts[receipt];
            assert_eq!(original.observer_id, "player");
            let permitted: Value = serde_json::from_str(&original.permitted_payload).unwrap();
            assert_eq!(permitted["claims"].as_array().unwrap().len(), 1);
            let fork_origin = cold.runtime.branch_origin().unwrap().unwrap();
            assert!(consequence_tests::recall::history(&wire).any(|row| {
                let p = &row["payload"];
                p["schema"] == "g2.scoped.fork-retrieval/1"
                    && p["source_receipt_refs"] == json!([receipt])
                    && p["source_event_id"] == original.source_event_ref
                    && p["permitted_payload"] == permitted
                    && p["fork_origin"] == fork_origin
            }));
        }
        consequence_tests::next_player(json!({"kind":"open_proposal", "open_proposal":{
            "disposition":"propose", "reasoning_summary":"The straight edge aligns two charts.",
            "evidence_refs":[receipt], "unknowns":[], "changes":[{
                "op":"fact_assert", "op_key":"align", "subject_ref":"player",
                "predicate":"aligned_charts_with", "object":{"kind":"ref","value":gauge.entity_id},
                "source_refs":[receipt], "qualifiers":{}
            }, {
                "op":"fact_assert", "op_key":"mark", "subject_ref":gauge.entity_id,
                "predicate":"chalk_mark", "object":{"kind":"text","value":"chart edge"},
                "source_refs":[receipt], "qualifiers":{}
            }]}, "player_choice":{"attempt":attempted,"consequences":["align","mark"]}
        }));
        let result = cold.handle_line(attempted);
        let after = cold.runtime.projection().unwrap();
        assert_eq!(after.seq, prefix.seq + 1, "{result}");
        assert!(after.current_facts.values().any(|fact| !fact.retired
            && fact.predicate == "aligned_charts_with"
            && fact.object.value == gauge.entity_id));
        cold.quit().unwrap();
        drop(cold);
        assert_eq!(replay_session(path).unwrap()["live_posts"], 0);
        let mut again = ProductSession::open(path, None).unwrap();
        let scene = again.scene().unwrap();
        let other = after
            .entities
            .values()
            .find(|e| e.profile_text == UNSEEN)
            .unwrap();
        assert_eq!(scene.historical_name(&other.entity_id, after.seq), None);
        assert_eq!(scene.historical_name(&gauge.entity_id, 0), None);
        assert_eq!(scene.historical_place(&gauge.entity_id, after.seq), None);
        assert!(!scene.remembered_places.iter().any(|name| name == LABEL));
        let observation = again.handle_line("/look find aligned charts with");
        let target = format!("你的aligned charts with：{LABEL}");
        let subject = format!("{LABEL}的chalk mark：chart edge");
        assert!(
            observation.lines().any(|line| line == target),
            "{observation}"
        );
        let found = again.handle_line("/look find slate gauge");
        for line in [target, subject] {
            assert_eq!(
                found.lines().filter(|text| *text == line).count(),
                1,
                "{found}"
            );
        }
        assert!(!found.contains(UNSEEN), "{found}");
        assert!(!found.contains(&gauge.entity_id), "{found}");
        assert_eq!(again.runtime.replay_offline().unwrap(), after);
    }
    fs::remove_dir_all(root).unwrap();
}
