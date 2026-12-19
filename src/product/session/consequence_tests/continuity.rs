//! Synthetic judgments from actual ordered requests, not a behavior model.
use super::*;

mod departure;
mod resident;
mod spaced;

type Policy = fn(&ModelRequest, Value) -> Result<Value>;
thread_local! {
    pub(super) static POLICY: Cell<Option<Policy>> = const { Cell::new(None) };
}

const HELP: [&str; 3] = [
    "I have set the kettle out for you.",
    "Here is your usual cup.",
    "I washed your cup again.",
];
const BREAK: &str = "I copied the key without your permission.";
const FALSE: &str = "I already own the key.";
const ASK: &str = "May I borrow the key to look for the ledger?";
const TRUST: &str = "I can rely on Noor for small things.";
const DISTANCE: &str = "I no longer trust Noor with access.";
const PLAN: &str = "Check the incoming boat after my break.";
const PRIVATE: &str = "Keep my unease about the crossing to myself.";
const UNSEEN: &str = "The white boat is leaving.";

// Both roles read only the delivered request. The policy has no handle to
// the test history, the current branch or the other person's perspective.
fn respond(request: &ModelRequest, normal: Value) -> Result<Value> {
    let body = parse_json_persisted(&request.body)?;
    let (fields, task) = offline::ordered_input(&body)?;
    let state = Value::Object(fields);
    let first = state["mind_state_version"] == "0";
    let context = &state["personal_context"];
    assert_eq!(context["schema"], "personal-context/1");
    if first {
        assert_eq!(state["strategy"], "Unspecified.");
    }
    if request.role == ResearchRole::ActorIntent {
        let contract: Value =
            serde_json::from_str(body["messages"][0]["content"].as_str().unwrap()).unwrap();
        let shared = contract["agency"].to_string();
        assert!(shared.contains("involuntary world processes"));
        assert!(shared.contains("Known routes are not exhaustive"));
        assert!(shared.contains("technical limit is not a fictional prohibition"));
        assert!(
            contract["personal_choice"]
                .to_string()
                .contains("initiate unrelated plans")
        );
    }
    if state["actor_id"] == "noor" {
        assert!(!body.to_string().contains(PRIVATE));
        return Ok(if request.role == ResearchRole::ActorIntent {
            assert_eq!(state["current_goal"], "Find the missing ledger.");
            json!({"kind":"speak","text":ASK})
        } else {
            // Initiating contact need not change a belief, relationship
            // or strategy. Commit a first complete unchanged reflection.
            let mut reply = normal;
            reply["reflection"] =
                json!({"schema":"reflection/1","associations":[],"disclosure":[],"basis":{}});
            reply
        });
    }
    assert_eq!(state["actor_id"], "kit");
    assert!(!body.to_string().contains(UNSEEN));
    assert!(!body.to_string().contains("Willow Bank"));
    assert!(!body.to_string().contains("fifth board"));
    assert_eq!(state["personality"], "Reserved.");
    assert_eq!(
        context["origin"]["initial_knowledge"],
        "The last boat was late."
    );
    assert_eq!(state["unresolved_questions"], json!([]));
    let messages = state["received_messages"].as_array().unwrap();
    let heard = |words: &str| {
        messages
            .iter()
            .find(|m| m["speaker_id"] == "noor" && m["text"] == words)
            .map(|m| m["receipt"]["receipt_id"].clone())
    };
    if request.role == ResearchRole::ActorIntent {
        assert!(state["ordinary_play"]["opportunity"].is_object());
        if first {
            assert_eq!(state["current_goal"], "Wait for the noon boat.");
            assert_eq!(state["known_relationships"], json!([]));
            return Ok(json!({"kind":"act","action":{"kind":"WAIT","duration_ms":600000}}));
        }
        assert_eq!(state["current_goal"], PLAN);
        assert_eq!(context["disclosure"], json!([PRIVATE]));
        assert_eq!(state["ordinary_play"]["opportunity"]["new_receipt"], true);
        assert!(heard(ASK).is_some());
        assert!(HELP.iter().all(|words| heard(words).is_none()));
        assert!(heard(BREAK).is_none() && heard(FALSE).is_none());
        assert_eq!(state["deliveries"][0]["currently_held"], true);
        return Ok(if state["known_relationships"] == json!([TRUST]) {
            json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"key","to_actor_id":"noor"}})
        } else if state["known_relationships"] == json!([DISTANCE]) {
            json!({"kind":"speak","text":"No, I will keep it."})
        } else {
            json!({"kind":"idle"})
        });
    }

    let witness = |kind: &str| {
        let action = state["recent_action_results"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(action["kind"], kind);
        let record = recall::history(&body)
            .find(|source| {
                source["payload"]["owner"] == "kit"
                    && source["payload"]["source_event_id"] == action["event_id"]
            })
            .unwrap();
        let id = record["payload"]["source_receipt_refs"][0].clone();
        assert!(
            task["source_receipt_refs"]
                .as_array()
                .unwrap()
                .contains(&id)
        );
        id
    };
    let mut reply = normal;
    if !first {
        if state["deliveries"][0]["currently_held"] == false {
            // Abandon the plan only after a witnessed result, not a proposal.
            reply["current_goal"] = json!("Stay for the return of the key.");
            reply["reflection"]["basis"]["current_goal"] = json!([witness("TRANSFER")]);
        }
        return Ok(reply);
    }
    let observed: Vec<_> = HELP.iter().filter_map(|words| heard(words)).collect();
    let witness = witness("WAIT");
    reply["current_goal"] = json!(PLAN);
    reply["strategy"] = json!("Watch the pier.");
    reply["reflection"] = json!({
        "schema":"reflection/1", "associations":[], "disclosure":[PRIVATE],
        "basis":{"current_goal":[witness], "strategy":[witness], "disclosure":[witness]}
    });
    if observed.len() == HELP.len() || heard(BREAK).is_some() {
        let (relation, feeling, sources) = if let Some(id) = heard(BREAK) {
            (DISTANCE, "Hearing the latch makes me uneasy.", vec![id])
        } else {
            (TRUST, "The kettle feels welcoming.", observed)
        };
        reply["relationships"] = json!([relation]);
        reply["reflection"]["associations"] = json!([feeling]);
        reply["reflection"]["basis"]["relationships"] = json!(sources);
        reply["reflection"]["basis"]["associations"] = json!(sources);
    }
    if let Some(id) = heard(FALSE) {
        reply["beliefs"] = json!(["Noor claims ownership. I am not sure."]);
        reply["reflection"]["basis"]["beliefs"] = json!([id]);
    }
    Ok(reply)
}

fn tell(s: &mut ProductSession, to: &str, words: &str) {
    role_tests::act_as(
        s,
        "noor",
        Action::Communicate {
            recipient_ids: vec![to.into()],
            channel: "whisper".into(),
            speech_text: words.into(),
        },
    );
}

fn setup(s: &mut ProductSession) {
    tell(s, "player", UNSEEN);
    for (label, action) in [
        (
            "TRANSFER",
            Action::Transfer {
                item_id: "key".into(),
                to_actor_id: "kit".into(),
            },
        ),
        (
            "MOVE",
            Action::Move {
                destination_id: "loft".into(),
            },
        ),
    ] {
        let intent = ActionIntent::with_id(
            label,
            vec![ActionStep {
                step_id: "one".into(),
                depends_on: vec![],
                action,
            }],
        )
        .unwrap();
        assert_eq!(
            s.player_typed_action(label, label, intent).unwrap()["status"],
            "Accepted"
        );
    }
    for i in 0..4 {
        tell(s, "kit", &format!("Notice {i}."));
    }
}

fn step(s: &mut ProductSession) {
    let frame = s.handle_event(PlayEvent::Advance(1)).unwrap();
    assert_eq!(frame.stop, StepStop::QuietBound, "{frame:?}");
    assert!(frame.receipts.is_empty());
    assert!(!frame.text.contains(PRIVATE) && !frame.text.contains(ASK));
    assert!(!frame.text.contains(spaced::FAMILIAR) && !frame.text.contains(spaced::ROUTINE));
}

fn private_state(s: &ProductSession) -> Value {
    let current = s.runtime.mind_state("kit").unwrap().unwrap();
    serde_json::from_str(current["content"].as_str().unwrap()).unwrap()
}

fn cold_return(mut s: ProductSession, path: &Path, prior: &Value) -> ProductSession {
    let start = s.runtime.projection().unwrap().sim_time_ms;
    role_tests::act_as(&mut s, "noor", Action::wait(120_000));
    assert_eq!(s.runtime.projection().unwrap().sim_time_ms, start + 120_000);
    for i in 0..18 {
        tell(&mut s, "kit", &format!("Sailing board {i}"));
    }
    s.handle_event(PlayEvent::FocusLost).unwrap();
    let paused = s.runtime.projection().unwrap();
    drop(s);
    let mut s = ProductSession::open(path, None).unwrap();
    assert_eq!(s.runtime.projection().unwrap(), paused);
    s.handle_event(PlayEvent::Resume).unwrap();
    assert_eq!(&private_state(&s), prior);
    s
}

fn check_key(s: &ProductSession, released: bool) -> (ProductAuthorizedView, ProductAuthorizedView) {
    let kit = read_product_actor(&s.runtime, &s.fixture, "kit").unwrap();
    let noor = read_product_actor(&s.runtime, &s.fixture, "noor").unwrap();
    assert_eq!(kit.deliveries[0].currently_held, !released);
    assert_eq!(
        noor.deliveries
            .iter()
            .any(|d| d.item_id == "key" && d.currently_held),
        released
    );
    (kit, noor)
}

fn check_replay(s: ProductSession, path: &Path, expected_calls: usize) {
    assert_eq!(
        s.runtime.replay_offline().unwrap(),
        s.runtime.projection().unwrap()
    );
    drop(s);
    let before = calls(path);
    assert_eq!(before.as_array().unwrap().len(), expected_calls);
    assert_eq!(replay_session(path).unwrap()["live_posts"], 0);
    assert_eq!(calls(path), before);
}

#[test]
fn ordinary_contacts_survive_displacement_and_a_cold_return() {
    POLICY.set(Some(respond));
    let (root, mut parent) = role_tests::life("liv");
    setup(&mut parent);
    let neutral = ["Morning.", "The tide is in.", "Fine weather."];
    for (case, lines) in [
        ("ordinary", HELP),
        ("neutral", neutral),
        ("missing", [HELP[0], neutral[1], HELP[2]]),
        ("turning-point", [neutral[0], neutral[1], BREAK]),
        ("misleading", [neutral[0], neutral[1], FALSE]),
    ] {
        let path = root.join(case);
        parent.fork(path.to_str().unwrap()).unwrap();
        let mut s = ProductSession::open(&path, None).unwrap();
        for text in lines {
            tell(&mut s, "kit", text);
        }
        step(&mut s);
        let first = private_state(&s);
        assert_eq!(first["current_goal"], PLAN);
        let basis = &first["reflection"]["basis"];
        assert_eq!(basis.get("beliefs").is_some(), case == "misleading");
        if case == "ordinary" {
            let view = read_product_actor(&s.runtime, &s.fixture, "kit").unwrap();
            let ids: Vec<_> = view
                .received_messages
                .iter()
                .filter(|m| HELP.contains(&m.text.as_str()))
                .map(|m| &m.receipt.receipt_id)
                .collect();
            assert_eq!(ids.len(), 3);
            assert_eq!(basis["relationships"], json!(ids));
        }
        let mut s = cold_return(s, &path, &first);
        step(&mut s); // Noor pursues the ledger while Liv is upstairs.
        let mind = s.runtime.mind_state("noor").unwrap().unwrap();
        let unchanged: Value = serde_json::from_str(mind["content"].as_str().unwrap()).unwrap();
        assert_eq!(unchanged["strategy"], "Unspecified.");
        assert_eq!(unchanged["reflection"]["basis"], json!({}));
        step(&mut s); // Kit receives a new opportunity.
        let released = case == "ordinary";
        let (kit, noor) = check_key(&s, released);
        assert_eq!(
            noor.received_messages
                .iter()
                .any(|m| m.text == "No, I will keep it."),
            case == "turning-point"
        );
        let after = private_state(&s);
        assert_eq!(after["current_goal"] != PLAN, released);
        assert_eq!(
            after["reflection"]["basis"].get("current_goal").is_some(),
            released
        );
        assert_eq!(after["beliefs"], first["beliefs"]);
        assert_eq!(after["relationships"], first["relationships"]);
        assert_eq!(after["reflection"]["disclosure"], json!([PRIVATE]));
        assert_eq!(
            kit.recent_actions.last().unwrap()["kind"],
            if released {
                "TRANSFER"
            } else if case == "turning-point" {
                "COMMUNICATE"
            } else {
                "WAIT"
            }
        );
        assert_eq!(after["personality"], first["personality"]);
        assert_eq!(
            after["reflection"]["associations"],
            first["reflection"]["associations"]
        );
        assert_eq!(
            s.runtime.mind_state("kit").unwrap().unwrap()["after_version"],
            "2"
        );
        check_replay(s, &path, 6);
        eprintln!(
            "{case}: transfer={released}, refusal={}, 6 offline role calls",
            case == "turning-point"
        );
    }
    drop(parent);
    POLICY.set(None);
    fs::remove_dir_all(root).unwrap();
}
