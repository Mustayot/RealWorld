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
