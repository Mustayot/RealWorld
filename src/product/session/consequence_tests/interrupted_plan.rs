//! Scripted offline policy. Only the actual actor request drives the choice.
use super::*;

thread_local! {
    pub(super) static FOLLOW: Cell<bool> = const { Cell::new(false) };
}

const REQUEST: &str = "Please check in at the lobby.";
const REPORT: &str = "I'm here to check in.";

pub(super) fn decide(request: &ModelRequest) -> Result<Value> {
    let (fields, _) = offline::ordered_input(&parse_json_persisted(&request.body)?)?;
    let state = Value::Object(fields);
    let ordinary = &state["ordinary_play"];
    let last = state["recent_action_results"].as_array().unwrap().last();
    let Some(action) = last else {
        return Ok(json!({"kind":"idle"}));
    };
    let due = &ordinary["opportunity"]["previous_due_ms"];
    let now = &ordinary["sim_time_ms"];
    let requested = state["received_messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["speaker_id"] == "npc-b" && m["text"] == REQUEST);
    Ok(
        match (state["actor_id"].as_str(), action["kind"].as_str()) {
            (Some("npc-b"), Some("WAIT"))
                if action["result"]["duration_ms"] == 30_000 && now == due =>
            {
                json!({"kind":"speak","text":REQUEST})
            }
            (Some("npc-c"), Some("WAIT"))
                if requested
                    && action["result"]["duration_ms"] == 120_000
                    && ordinary["opportunity"]["new_receipt"] == true
                    && now.as_u64() < due.as_u64() =>
            {
                json!({"kind":"act","action":{"kind":"MOVE","destination_id":"loc-commons"}})
            }
            (Some("npc-c"), Some("MOVE"))
                if requested
                    && action["result"]["destination_id"] == "loc-commons"
                    && now == due =>
            {
                json!({"kind":"speak","text":REPORT})
            }
            _ => json!({"kind":"idle"}),
        },
    )
}

fn step(s: &mut ProductSession, id: &str, decision: Option<Value>) -> (PlayerFrame, Value) {
    let index = s.cursor.next_step;
    if let Some(decision) = decision {
        next_player(decision);
    } else {
        FOLLOW.set(true);
    }
    let frame = s.handle_event(PlayEvent::Advance(1)).unwrap();
    let request = role_tests::wire(&s.root, index, id);
    let (fields, _) = offline::ordered_input(&request).unwrap();
    assert_eq!(fields["actor_id"], id);
    assert!(!request.to_string().contains("availability"));
    (frame, Value::Object(fields))
}

#[test]
fn an_interrupted_wait_and_arrival_survive_cold_forks() {
    let (root, mut s) = tests::test_session("pending-trip");
    let start = s.runtime.projection().unwrap().sim_time_ms;
    let idle = json!({"kind":"idle"});
    let wait = |ms: u64| json!({"kind":"act","action":{"kind":"WAIT","duration_ms":ms}});
    for (id, decision) in [
        ("npc-a", idle.clone()),
        ("npc-b", wait(30_000)),
        ("npc-c", wait(120_000)),
        ("npc-d", wait(90_000)),
        ("npc-e", idle.clone()),
    ] {
        assert_eq!(
            step(&mut s, id, Some(decision)).0.stop,
            StepStop::QuietBound
        );
    }
    let scheduled = |s: &ProductSession, id: &str| {
        let view = s.npc_material(id).unwrap().0.view;
        let action = view.recent_actions.last().unwrap().clone();
        (
            action.clone(),
            view.recent_action_receipts
                .iter()
                .find(|r| r.event_id == action["event_id"])
                .unwrap()
                .receipt_id
                .clone(),
        )
    };
    let (short, short_id) = scheduled(&s, "npc-b");
    let (long, long_id) = scheduled(&s, "npc-c");
    let (remote, remote_id) = scheduled(&s, "npc-d");
    s.handle_event(PlayEvent::FocusLost).unwrap();
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    assert_eq!(
        s.handle_event(PlayEvent::Advance(1)).unwrap().stop,
        StepStop::Paused
    );
    s.handle_event(PlayEvent::Resume).unwrap();
    let silent = root.join("silent");
    s.fork(silent.to_str().unwrap()).unwrap();
    let waiting = root.join("waiting");
    s.fork(waiting.to_str().unwrap()).unwrap();
    drop(s);
    let contains = |state: &Value, id: &str| {
        state["historical_receipt_ids"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == id)
    };
    for path in [&root, &waiting] {
        let mut s = ProductSession::open(path, None).unwrap();
        if path == &waiting {
            // Idle has the same 30s receipt as a deliberate wait, but no pending plan.
            assert!(
                s.npc_material("npc-a")
                    .unwrap()
                    .0
                    .view
                    .recent_actions
                    .is_empty()
            );
            assert!(
                product_actor_sources(&s.runtime, &s.fixture, "npc-b")
                    .unwrap()
                    .view
                    .recent_actions
                    .is_empty()
            );
        }
        let (frame, b) = step(&mut s, "npc-b", None);
        assert_eq!(b["recent_action_results"], json!([short]));
        assert!(contains(&b, &short_id) && !contains(&b, &long_id));
        assert_eq!(frame.stop, StepStop::QuietBound);
        let (frame, c) = step(&mut s, "npc-c", None);
        assert_eq!(c["recent_action_results"], json!([long]));
        assert!(contains(&c, &long_id) && !contains(&c, &short_id));
        assert_eq!(frame.stop, StepStop::QuietBound);
        assert!(!s.handle_line("/look").contains(REQUEST));
        let (arrival, arrival_id) = scheduled(&s, "npc-c");
        assert_eq!(arrival["kind"], "MOVE");
        assert_eq!(arrival["sim_time_ms"], start + 30_000);
        let at_lobby = root.join("arrived");
        let resume = if path == &waiting {
            s.fork(at_lobby.to_str().unwrap()).unwrap();
            &at_lobby
        } else {
            path
        };
        drop(s);
        let mut s = ProductSession::open(resume, None).unwrap();
        step(&mut s, "npc-b", Some(idle.clone()));
        let (_, d) = step(&mut s, "npc-d", Some(idle.clone()));
        assert_eq!(d["recent_action_results"], json!([remote]));
        assert!(contains(&d, &remote_id) && !contains(&d, &arrival_id));
        assert!(!d.to_string().contains(REQUEST));
        let (frame, c) = step(&mut s, "npc-c", None);
        assert_eq!(
            c["recent_action_results"].as_array().unwrap().last(),
            Some(&arrival)
        );
        assert!(contains(&c, &arrival_id) && !contains(&c, &remote_id));
        assert_eq!(frame.stop, StepStop::Visible);
        assert!(frame.text.contains(REPORT) && !frame.text.contains(REQUEST));
        let head = s.runtime.projection().unwrap();
        assert_eq!(head.sim_time_ms, start + 90_000);
        assert_eq!(s.runtime.replay_offline().unwrap(), head);
        assert_eq!(s.host.http_response_count().unwrap(), 0);
    }
    // Suppress the request, not the original wait. No off-screen summons,
    // relocation or report is produced just because a timer expires.
    let mut s = ProductSession::open(&silent, None).unwrap();
    step(&mut s, "npc-b", Some(idle.clone()));
    step(&mut s, "npc-d", Some(idle));
    let (frame, c) = step(&mut s, "npc-c", None);
    assert_eq!(c["recent_action_results"], json!([long]));
    assert_eq!(c["ordinary_play"]["opportunity"]["new_receipt"], false);
    assert_eq!(c["ordinary_play"]["sim_time_ms"], start + 120_000);
    assert_eq!(frame.stop, StepStop::QuietBound);
    assert_eq!(
        s.npc_material("npc-c").unwrap().1["current_location"],
        "loc-mirror"
    );
    assert!(!s.handle_line("/look").contains(REPORT));
    assert_eq!(
        s.runtime.replay_offline().unwrap(),
        s.runtime.projection().unwrap()
    );
    drop(s);
    fs::remove_dir_all(root).unwrap();
}
