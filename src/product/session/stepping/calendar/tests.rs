//! Scripted actor decisions on real offline branches. No live judgments.
use super::{ProductSession, earliest};
use crate::OpenProjection;
use crate::product_demo::{
    EVIDENCE_DIR, PlayEvent, StepStop, consequence_tests, offline, replay_session,
    tests::test_session,
};
use serde_json::{Value, json};
use std::fs;

fn wait(ms: u64) -> Value {
    json!({"kind":"act","action":{"kind":"WAIT","duration_ms":ms}})
}

fn idle() -> Value {
    json!({"kind":"idle"})
}

fn grant(s: &mut ProductSession, expected: &str, decision: Value) -> Value {
    let index = s.cursor.next_step;
    consequence_tests::next_player(decision);
    let frame = s.advance(1).unwrap();
    assert_eq!(frame.stop, StepStop::QuietBound, "{frame:?}");
    assert!(frame.receipts.is_empty(), "{frame:?}");
    assert_eq!(s.cursor.next_step, index + 1);
    let path = s.root.join(EVIDENCE_DIR).join(format!(
        "step-{index:03}-{expected}-ActorIntent.request.json"
    ));
    let request: Value = serde_json::from_slice(
        &fs::read(&path).unwrap_or_else(|_| panic!("missing grant {path:?}")),
    )
    .unwrap();
    let (state, _) = offline::ordered_input(&request).unwrap();
    assert_eq!(state["actor_id"], expected);
    assert!(state["ordinary_play"]["opportunity"].is_object());
    assert!(!request.to_string().contains("availability"));
    Value::Object(state)
}

fn head(s: &ProductSession) -> OpenProjection {
    s.runtime.projection().unwrap()
}

#[test]
fn equal_waits_across_rooms_overlap_and_idle_cast_never_polls() {
    let (root, mut s) = test_session("shared-time");
    let start = head(&s).sim_time_ms;
    // Two rooms and three standbys. Compare the fixed policy at the same origin.
    let fixed = root.join("fixed");
    s.fork(fixed.to_str().unwrap()).unwrap();
    for id in ["npc-a", "npc-b"] {
        grant(&mut s, id, wait(30_000));
    }
    for id in ["npc-c", "npc-d", "npc-e"] {
        grant(&mut s, id, idle());
    }
    let state = head(&s);
    assert_eq!(state.sim_time_ms, start);
    for roster in [
        vec!["npc-a", "npc-b"],
        vec!["npc-e", "npc-d", "npc-c", "npc-b", "npc-a"],
    ] {
        let (time, _, who) = earliest(&state, roster, &Default::default()).unwrap();
        assert_eq!((time, who), (start + 30_000, "npc-a"));
    }
    grant(&mut s, "npc-a", idle());
    grant(&mut s, "npc-b", idle());
    assert_eq!(head(&s).sim_time_ms, start + 30_000);
    let cost = s.status().unwrap()["call_settlement"]["reservations"].clone();
    // Standby does not spend a model request per actor or per time unit.
    for _ in 0..3 {
        assert_eq!(s.advance(1).unwrap().stop, StepStop::QuietBound);
    }
    assert_eq!(head(&s).sim_time_ms, start + 120_000);
    assert_eq!(s.cursor.next_step, 7);
    assert_eq!(s.status().unwrap()["call_settlement"]["reservations"], cost);
    assert_eq!(head(&s), s.runtime.replay_offline().unwrap());
    let mut control = ProductSession::open(&fixed, None).unwrap();
    for id in ["npc-a", "npc-b"] {
        consequence_tests::next_player(wait(30_000));
        control.run_decisions(Some(id)).unwrap();
    }
    assert_eq!(head(&control).sim_time_ms, start + 60_000);
    for id in ["npc-c", "npc-d", "npc-e"] {
        consequence_tests::next_player(idle());
        control.run_decisions(Some(id)).unwrap();
    }
    let fixed_cost = control.status().unwrap()["call_settlement"]["reservations"].clone();
    assert_eq!(head(&control).sim_time_ms, start + 150_000);
    assert_eq!((cost.as_u64(), fixed_cost.as_u64()), (Some(14), Some(10)));
    assert!(head(&control).availability.is_empty());
    eprintln!(
        "scheduled: 5 grants + 2 due in 30000 ms, {cost} role reservations; quiet +90000 ms: 0 additional; fixed: 2 waits in 60000 ms, 3 standbys +90000 ms, {fixed_cost} role reservations total"
    );
    drop(control);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_local_message_can_interrupt_a_plan_without_waking_other_rooms() {
    let (root, mut s) = test_session("independent-lives");
    let start = head(&s).sim_time_ms;
    for (id, decision) in [
        ("npc-a", idle()),
        ("npc-b", wait(30_000)),
        ("npc-c", wait(120_000)),
        ("npc-d", wait(90_000)),
        ("npc-e", idle()),
    ] {
        grant(&mut s, id, decision);
    }
    let control = root.join("no-notice");
    s.fork(control.to_str().unwrap()).unwrap();
    let utterance = "Meet at the shelves after thirty seconds.";
    let state = grant(&mut s, "npc-b", json!({"kind":"speak","text":utterance}));
    assert_eq!(state["ordinary_play"]["sim_time_ms"], start + 30_000);
    assert_eq!(
        head(&s).availability["npc-c"].notice_ms,
        Some(start + 30_000)
    );
    assert!(head(&s).availability["npc-d"].notice_ms.is_none());
    let next = grant(&mut s, "npc-c", wait(30_000));
    assert!(next.to_string().contains(utterance));
    assert_eq!(
        next["ordinary_play"]["opportunity"]["previous_due_ms"],
        start + 120_000
    );
    assert_eq!(next["ordinary_play"]["opportunity"]["new_receipt"], true);
    grant(&mut s, "npc-b", idle());
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    let action = grant(
        &mut s,
        "npc-c",
        json!({"kind":"act","action":{"kind":"MOVE","destination_id":"loc-archive"}}),
    );
    assert_eq!(action["ordinary_play"]["sim_time_ms"], start + 60_000);
    assert!(head(&s).current_facts.values().any(|f| !f.retired
        && f.predicate == "position_changed"
        && f.subject_ref == "npc-c"
        && f.object.value == "loc-archive"));
    assert!(!s.handle_line("/look").contains(utterance));
    let unaffected = grant(&mut s, "npc-d", idle());
    assert_eq!(unaffected["ordinary_play"]["sim_time_ms"], start + 90_000);
    assert!(!unaffected.to_string().contains(utterance));
    assert_eq!(head(&s), s.runtime.replay_offline().unwrap());
    let mut other = ProductSession::open(&control, None).unwrap();
    grant(&mut other, "npc-b", idle());
    grant(&mut other, "npc-d", idle());
    let uninformed = grant(&mut other, "npc-c", idle());
    assert_eq!(uninformed["ordinary_play"]["sim_time_ms"], start + 120_000);
    assert!(!uninformed.to_string().contains(utterance));
    assert!(
        !replay_session(&control)
            .unwrap()
            .to_string()
            .contains(utterance)
    );
    drop(other);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_clock_commit_does_not_consume_a_grant_even_after_pause_or_fork() {
    let (root, mut s) = test_session("clock-cut");
    let start = head(&s).sim_time_ms;
    for id in ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"] {
        grant(&mut s, id, if id == "npc-c" { wait(77) } else { idle() });
    }
    let old = head(&s);
    assert_eq!(s.next_opportunity().unwrap().as_deref(), Some("npc-c"));
    let cut = head(&s);
    assert_eq!(cut.sim_time_ms, start + 77);
    assert_eq!(cut.seq, old.seq + 1);
    assert_eq!(cut.availability, old.availability);
    assert_eq!(cut.knowledge_receipts, old.knowledge_receipts);
    assert_eq!(
        s.runtime
            .advance_product_clock(&old, start + 100)
            .unwrap_err()
            .code(),
        "STALE_READ_SET"
    );
    s.handle_event(PlayEvent::FocusLost).unwrap();
    assert_eq!(
        s.runtime
            .advance_product_clock(&cut, start + 100)
            .unwrap_err()
            .code(),
        "WRITER_NOT_ACTIVE"
    );
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    assert_eq!(s.advance(1).unwrap().stop, StepStop::Paused);
    assert_eq!(head(&s), cut);
    s.handle_event(PlayEvent::Resume).unwrap();
    let branch = root.join("at-cut");
    s.fork(branch.to_str().unwrap()).unwrap();
    let mut other = ProductSession::open(&branch, None).unwrap();
    for life in [&mut s, &mut other] {
        assert_eq!(head(life).availability, cut.availability);
        grant(life, "npc-c", idle());
        assert_eq!(head(life).sim_time_ms, start + 77);
        let reservations = life.status().unwrap()["call_settlement"]["reservations"].clone();
        life.advance(1).unwrap();
        assert_eq!(head(life).sim_time_ms, start + 30_077);
        assert_eq!(head(life), life.runtime.replay_offline().unwrap());
        assert_eq!(
            life.status().unwrap()["call_settlement"]["reservations"],
            reservations
        );
    }
    drop(other);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_abstention_yields_the_frontier_without_inventing_speech() {
    let (root, mut s) = test_session("abstention");
    let before = s.runtime.projection().unwrap();
    consequence_tests::next_player(json!({"kind":"clarify","text":"Which branch?"}));
    s.advance(1).unwrap();
    let after = s.runtime.projection().unwrap();
    assert_eq!(after.sim_time_ms, before.sim_time_ms);
    assert_eq!(after.utterances, before.utterances);
    assert!(after.availability["npc-a"].due_ms.is_none());
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    assert_eq!(s.next_opportunity().unwrap().as_deref(), Some("npc-b"));
    assert_eq!(s.runtime.replay_offline().unwrap(), after);
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeated_receipts_coalesce_and_cannot_starve_other_due_people() {
    let (root, mut s) = test_session("notice-fairness");
    let start = head(&s).sim_time_ms;
    grant(&mut s, "npc-a", wait(3_000));
    for i in 1..=3 {
        s.player_speech(&format!("Update {i}.")).unwrap();
    }
    // Notifications at the same instant cannot bypass four previously
    // unserved people or buy three separate decisions for the archivist.
    for id in ["npc-b", "npc-c", "npc-d", "npc-e"] {
        grant(&mut s, id, idle());
    }
    let view = grant(&mut s, "npc-a", idle());
    for i in 1..=3 {
        assert!(view.to_string().contains(&format!("Update {i}.")));
    }
    assert_eq!(head(&s).sim_time_ms, start);
    assert_eq!(
        view["ordinary_play"]["opportunity"]["previous_due_ms"],
        start + 3_000
    );
    assert!(head(&s).availability["npc-a"].notice_ms.is_none());
    s.advance(1).unwrap();
    assert_eq!(s.cursor.next_step, 6);
    assert_eq!(head(&s).sim_time_ms, start + 30_000);
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn explicit_player_time_cannot_keep_postponing_the_initial_grants() {
    let (root, mut s) = test_session("initial-debt");
    grant(&mut s, "npc-a", wait(10));
    for id in ["npc-b", "npc-c", "npc-d", "npc-e"] {
        // When the player takes longer than the archivist's next plan each
        // time, the unserved actors must not keep acquiring a newer due time.
        s.dispatch("wait 50 ms").unwrap();
        assert_eq!(s.next_opportunity().unwrap().as_deref(), Some(id));
        grant(&mut s, id, wait(10));
    }
    assert_eq!(s.next_opportunity().unwrap().as_deref(), Some("npc-a"));
    assert_eq!(head(&s), s.runtime.replay_offline().unwrap());
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_verified_no_change_proposal_yields_without_signaling_a_failure() {
    let (root, mut s) = test_session("declined");
    let before = head(&s);
    for (actor, proposal) in [
        (
            "npc-a",
            json!({"disposition":"reject","reason_code":"MODEL_UNCERTAIN",
          "reasoning_summary":"Not enough information","evidence_refs":[],"unknowns":[],"changes":[]}),
        ),
        (
            "npc-b",
            json!({"disposition":"clarify","safe_question":"Which shelf?",
          "reasoning_summary":"Missing detail","evidence_refs":[],"unknowns":[],"changes":[]}),
        ),
    ] {
        grant(
            &mut s,
            actor,
            json!({"kind":"open_proposal","open_proposal":proposal}),
        );
        assert!(head(&s).availability[actor].due_ms.is_none());
    }
    let after = head(&s);
    // Each deliberate decline has one private yield and the ordinary
    // interpreter's own private mind record. Neither creates a witness.
    assert_eq!(after.seq, before.seq + 4);
    assert_eq!(after.availability["npc-a"].served, before.seq + 1);
    assert_eq!(after.availability["npc-b"].served, before.seq + 3);
    assert_eq!(after.sim_time_ms, before.sim_time_ms);
    assert_eq!(after.utterances, before.utterances);
    for (id, receipt) in &after.knowledge_receipts {
        if !before.knowledge_receipts.contains_key(id) {
            assert!(matches!(receipt.observer_id.as_str(), "npc-a" | "npc-b"));
        }
    }
    assert_eq!(after.current_facts, before.current_facts);
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    assert_eq!(head(&s), after);
    // Offline replay also attaches the terminal proposal jobs from the
    // audit ledger, whereas projection() returns only the event state.
    let mut expected = after;
    for line in fs::read_to_string(root.join(crate::product_demo::TRACE_FILE))
        .unwrap()
        .lines()
    {
        let row: Value = serde_json::from_str(line).unwrap();
        if row["kind"] == "product_actor_step" {
            let summary = &row["summary"];
            let status = match summary["identity"]["actor_id"].as_str().unwrap() {
                "npc-a" => "rejected",
                "npc-b" => "clarified",
                other => panic!("unexpected actor {other}"),
            };
            let job = summary["authority"]["open_job_id"].as_str().unwrap();
            expected
                .pending_jobs
                .insert(job.to_owned(), status.to_owned());
        }
    }
    assert_eq!(expected.pending_jobs.len(), 2);
    assert_eq!(s.runtime.replay_offline().unwrap(), expected);
    assert_eq!(s.next_opportunity().unwrap().as_deref(), Some("npc-c"));
    drop(s);
    fs::remove_dir_all(root).unwrap();
}
