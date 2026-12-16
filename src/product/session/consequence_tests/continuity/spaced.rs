//! Two distinct interpretations, not two strings in a single context.
use super::*;

pub(super) const FAMILIAR: &str = "Noor's offer felt welcome.";
pub(super) const ROUTINE: &str = "Noor has offered to make tea on different occasions.";
const WEATHER: &str = "It is breezy.";
const CORRECTION: &str = "Actually that offer was meant for Liv.";

// Read only the delivered wire, never the branch or the expected outcome.
fn respond(request: &ModelRequest, mut reply: Value) -> Result<Value> {
    let body = parse_json_persisted(&request.body)?;
    let (fields, task) = offline::ordered_input(&body)?;
    let state = Value::Object(fields);
    let decision = request.role == ResearchRole::ActorIntent;
    let first = state["mind_state_version"] == "0";
    if state["actor_id"] == "noor" {
        let wire = body.to_string();
        assert!(!wire.contains(FAMILIAR) && !wire.contains(ROUTINE));
        assert_eq!(state["current_goal"], "Find the missing ledger.");
        return Ok(if !decision {
            reply
        } else if first {
            // Make another opportunity due while Kit waits.
            json!({"kind":"act","action":{"kind":"WAIT","duration_ms":30000}})
        } else {
            json!({"kind":"speak","text":ASK})
        });
    }
    assert_eq!(state["actor_id"], "kit");
    assert_eq!(state["known_relationships"], json!([]));
    assert_eq!(state["personality"], "Reserved.");
    let mut heard = state["received_messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["speaker_id"] == "noor"
                && [HELP[0], HELP[1], WEATHER, CORRECTION, ASK]
                    .iter()
                    .any(|line| m["text"] == *line)
        });
    let message = heard.next().unwrap();
    assert!(heard.next().is_none());
    let text = message["text"].as_str().unwrap();
    if text == ASK {
        assert_eq!(state["mind_state_version"], "2");
        let wire = body.to_string();
        for old in [HELP[0], HELP[1], WEATHER, CORRECTION] {
            assert!(!wire.contains(old));
        }
        if decision {
            assert_eq!(state["deliveries"][0]["currently_held"], true);
            return Ok(if state["known_beliefs"] == json!([ROUTINE]) {
                json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"key","to_actor_id":"noor"}})
            } else {
                json!({"kind":"idle"})
            });
        }
        return Ok(reply);
    }
    if decision {
        return Ok(json!({"kind":"act","action":{"kind":"WAIT","duration_ms":600000}}));
    }

    if first {
        reply["reflection"] =
            json!({"schema":"reflection/1","associations":[],"disclosure":[],"basis":{}});
    }
    if HELP.contains(&text) {
        let id = &message["receipt"]["receipt_id"];
        assert!(task["source_receipt_refs"].as_array().unwrap().contains(id));
        assert!(recall::history(&body).any(|row| {
            let p = &row["payload"];
            p["owner"] == "kit"
                && p["source_receipt_refs"] == json!([id])
                && p["source_event_id"] == message["receipt"]["event_id"]
                && p["permitted_payload"]["claims"] == json!([text])
        }));
        if state["personal_context"]["associations"] == json!([FAMILIAR]) {
            reply["beliefs"] = json!([ROUTINE]);
            reply["reflection"]["basis"]["beliefs"] = json!([id]);
        } else {
            reply["reflection"]["associations"] = json!([FAMILIAR]);
            reply["reflection"]["basis"]["associations"] = json!([id]);
        }
    }
    Ok(reply)
}

#[test]
fn separate_encounters_can_inform_a_new_choice_after_two_cold_returns() {
    POLICY.set(Some(respond));
    let (root, mut parent) = role_tests::life("liv");
    setup(&mut parent);
    for (case, first, second, release) in [
        ("identical", HELP[0], HELP[0], true),
        ("varied", HELP[0], HELP[1], true),
        ("neutral", WEATHER, WEATHER, false),
        ("single", WEATHER, HELP[0], false),
        ("competing", HELP[0], CORRECTION, false),
    ] {
        let path = root.join(case);
        parent.fork(path.to_str().unwrap()).unwrap();
        let mut s = ProductSession::open(&path, None).unwrap();
        let mut ids = Vec::new();
        for (round, words) in [first, second].into_iter().enumerate() {
            tell(&mut s, "kit", words);
            let kit = read_product_actor(&s.runtime, &s.fixture, "kit").unwrap();
            let id = kit
                .received_messages
                .last()
                .unwrap()
                .receipt
                .receipt_id
                .clone();
            assert!(!ids.contains(&id));
            ids.push(id.clone());
            if round == 1 {
                step(&mut s); // Noor waits.
            }
            step(&mut s); // Kit considers only the fresh report.
            let saved = private_state(&s);
            let basis = if !HELP.contains(&words) {
                json!({})
            } else if round == 1 && release {
                json!({"beliefs":[id]})
            } else {
                json!({"associations":[id]})
            };
            assert_eq!(saved["reflection"]["basis"], basis, "{case}: {round}");
            s = cold_return(s, &path, &saved);
        }
        step(&mut s); // Noor asks about the key.
        step(&mut s); // Kit chooses with both old reports displaced.
        let (kit, _) = check_key(&s, release);
        assert_eq!(
            kit.recent_actions.last().unwrap()["kind"],
            if release { "TRANSFER" } else { "WAIT" }
        );
        let (choice, _) = offline::ordered_input(&role_tests::wire(&path, 4, "kit")).unwrap();
        let selected = choice["historical_receipt_ids"].as_array().unwrap();
        assert!(
            ids.iter()
                .all(|id| !selected.iter().any(|receipt| receipt == id))
        );
        assert_eq!(
            choice["known_beliefs"],
            if release { json!([ROUTINE]) } else { json!([]) }
        );
        let after = private_state(&s);
        assert_eq!(after["relationships"], json!([]));
        assert_eq!(after["personality"], "Reserved.");
        assert_eq!(
            after["reflection"]["associations"],
            if !HELP.contains(&first) && !HELP.contains(&second) {
                json!([])
            } else {
                json!([FAMILIAR])
            }
        );
        check_replay(s, &path, 10);
        eprintln!("{case}: reports={ids:?}, transfer={release}, 10 offline role calls");
    }
    drop(parent);
    POLICY.set(None);
    fs::remove_dir_all(root).unwrap();
}
