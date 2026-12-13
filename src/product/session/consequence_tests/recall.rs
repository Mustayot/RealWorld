//! Compare actual ordered requests at the same offline opportunity.
use super::*;

const WORDS: [&str; 4] = [
    "They say the owner has left the quay.",
    "I will collect it at dawn.",
    "No, make that noon instead.",
    "I already let a stranger use your copy.",
];

fn prepare(s: &mut ProductSession) {
    for i in 0..6 {
        s.player_speech(&format!("Before boarding: {i}")).unwrap();
    }
    let say = |s: &mut ProductSession, text: &str| {
        role_tests::act_as(
            s,
            "noor",
            Action::Communicate {
                recipient_ids: vec!["kit".into()],
                channel: "whisper".into(),
                speech_text: format!("{text:.<64}"),
            },
        );
    };
    say(s, WORDS[0]);
    s.player_speech(&format!("{:.<64}", WORDS[1])).unwrap();
    let intent = ActionIntent::with_id(
        "custody",
        vec![ActionStep {
            step_id: "key".into(),
            depends_on: vec![],
            action: Action::Transfer {
                item_id: "key".into(),
                to_actor_id: "kit".into(),
            },
        }],
    )
    .unwrap();
    assert_eq!(
        s.player_typed_action("Keep this safe.", "TRANSFER", intent)
            .unwrap()["status"],
        "Accepted"
    );
    s.player_speech(&format!("{:.<64}", WORDS[2])).unwrap();
    say(s, WORDS[3]);
    for i in 0..24 {
        let line = format!("The next sailing is listed on board {i}.");
        if i % 2 == 0 {
            say(s, &line);
        } else {
            s.player_speech(&format!("{line:.<64}")).unwrap();
        }
    }
}

fn fields(root: &Path, role: &str) -> Value {
    let wire = fs::read(
        root.join(EVIDENCE_DIR)
            .join(format!("step-000-kit-{role}.request.json")),
    )
    .unwrap();
    let conn =
        Connection::open_with_flags(root.join(RESEARCH_DB), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let copies: i64 = conn
        .query_row(
            "SELECT count(*) FROM open_research_v2_calls WHERE provider_request_bytes=?1",
            [&wire],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(copies, 1);
    let (state, task) = offline::ordered_input(&parse_json_persisted(&wire).unwrap()).unwrap();
    let state = Value::Object(state);
    let messages = &state["received_messages"];
    let ids = &state["historical_receipt_ids"];
    assert_eq!(ids.as_array().unwrap().len(), 16);
    let hits = WORDS
        .iter()
        .filter(|text| messages.to_string().contains(*text))
        .count();
    eprintln!(
        "{role}: {hits}/4 hits, {} bytes, {} message bytes, {ids}",
        wire.len(),
        serde_json::to_vec(messages).unwrap().len()
    );
    if role == "MindInterpreter" {
        assert!(task["source_receipt_refs"].is_array());
    }
    assert_eq!(hits, 0);
    state
}

#[test]
fn distinct_encounters_displace_linked_testimony() {
    let (root, mut parent) = role_tests::life("liv");
    prepare(&mut parent);
    let path = root.join("branch");
    parent.fork(path.to_str().unwrap()).unwrap();
    let mut s = ProductSession::open(&path, None).unwrap();
    let full = read_product_actor(&s.runtime, &s.fixture, "kit").unwrap();
    assert_eq!(full.received_messages.len(), 34);
    assert!(full.deliveries[0].currently_held);
    s.handle_event(PlayEvent::FocusLost).unwrap();
    drop(s);
    let mut s = ProductSession::open(&path, None).unwrap();
    s.handle_event(PlayEvent::Resume).unwrap();
    next_player(json!({"kind":"idle"}));
    let frame = s.handle_event(PlayEvent::Advance(1)).unwrap();
    assert_eq!(frame.stop, StepStop::QuietBound, "{frame:?}");
    drop(s);
    for role in ["ActorIntent", "MindInterpreter"] {
        let state = fields(&path, role);
        assert_eq!(state["deliveries"][0]["currently_held"], true);
    }
    let before = calls(&path);
    assert_eq!(replay_session(&path).unwrap()["live_posts"], 0);
    assert_eq!(calls(&path), before);
    drop(parent);
    fs::remove_dir_all(root).unwrap();
}
