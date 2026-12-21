//! The same ordinary choice on two branches changes who has the testimony.
use super::*;

fn crossing(extra: &str) -> (PathBuf, ProductSession) {
    let mut source: Value = serde_json::from_str(FERRY).unwrap();
    let actors = source["entries"][0]["actors"].as_array_mut().unwrap();
    for (id, name) in [("rider", extra), ("guest", "Una")] {
        actors.push(json!({
            "id":id, "name":name, "location":"pier", "role":"passenger",
            "profile":{"goal":"Wait here.", "knowledge":"The bell is near.", "disposition":"Quiet."}
        }));
    }
    life_from("liv", &source.to_string())
}

#[test]
fn choosing_different_confidants_survives_departure_and_two_cold_returns() {
    let (root, mut original) = crossing("Mai Lee");
    let branch = root.join("another way");
    original
        .dispatch(&format!("/fork {}", branch.display()))
        .unwrap();
    let words = "Meet  upstairs. | Take the long way.";
    original.dispatch("/quit").unwrap();
    drop(original);

    for (save, name, included, excluded) in [
        (&root, "Kit", "kit", "rider"),
        (&branch, "Mai Lee", "rider", "kit"),
    ] {
        let mut s = ProductSession::open(save, None).unwrap();
        s.dispatch("/resume").unwrap();
        let prior = s.runtime.projection().unwrap().seq;
        let result = s
            .dispatch(&format!(r#"/aside "Noor" "{name}" | {words}"#))
            .unwrap();
        assert_eq!(result["recipients"], json!(["noor", included]));
        assert_eq!(result["status"], "Accepted");
        assert_eq!(s.runtime.projection().unwrap().seq, prior + 1);
        let event = s.runtime.events().unwrap().pop().unwrap();
        assert_eq!(result["event_id"], event.event_id);
        let witnesses = event
            .visibility_receipt_observers
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(witnesses.len(), 3);
        for id in ["player", "noor", included] {
            assert!(witnesses.contains(&id));
        }
        assert_eq!(s.cursor.next_step, 0);
        s.dispatch("go Bell Loft").unwrap();
        assert_eq!(
            read_product_player(&s.runtime, &s.fixture)
                .unwrap()
                .location_id
                .as_deref(),
            Some("loft")
        );
        s.quit().unwrap();
        let moved = s.runtime.projection().unwrap();
        drop(s);
        for _ in 0..2 {
            let mut cold = ProductSession::open(save, None).unwrap();
            let found = cold.handle_line("/look find upstairs.");
            assert!(
                found.contains(&format!("你对Noor、{name}低声说：「{words}」")),
                "{found}"
            );
            for (id, intended) in [
                ("noor", true),
                (included, true),
                (excluded, false),
                ("guest", false),
            ] {
                let actor = read_product_actor(&cold.runtime, &cold.fixture, id).unwrap();
                let received: Vec<_> = actor
                    .received_messages
                    .iter()
                    .filter(|msg| msg.text == words)
                    .collect();
                assert_eq!(received.len(), usize::from(intended), "{id}");
                if intended {
                    assert_eq!(received[0].receipt.event_id, event.event_id);
                    assert_eq!(received[0].channel, "whisper");
                    assert_eq!(received[0].speaker_id, "player");
                }
            }
            cold.resume().unwrap();
            assert_eq!(
                cold.dispatch(r#"/aside "Noor" "Kit" | Still there?"#)
                    .unwrap_err()
                    .code(),
                "INVALID_PRODUCT_AUDIENCE"
            );
            cold.quit().unwrap();
            assert_eq!(cold.runtime.replay_offline().unwrap(), moved);
        }
        assert_eq!(replay_session(save).unwrap()["live_posts"], 0);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_partial_or_ambiguous_audience_never_sends() {
    let (root, mut s) = crossing("Noor");
    let prior = s.runtime.projection().unwrap();
    let status = s.status().unwrap();
    for names in [
        r#""Kit" "Noor""#,
        r#""Kit" "Kit""#,
        r#""Kit" "guest""#,
        r#""Kit" "Liv""#,
        r#""Kit" "Una" "Absent""#,
    ] {
        let (reply, err, _) = s.handle_console_line(&format!("/aside {names} | Wait."));
        assert_eq!(err.unwrap().code(), "INVALID_PRODUCT_AUDIENCE");
        assert!(!reply.contains("Kit") && !reply.contains("Noor") && !reply.contains("Wait."));
    }
    for line in [
        r#"/aside "Kit" "Una" |"#,
        r#"/aside "Kit" | Wait."#,
        r#"/aside "Kit""Una" | Wait."#,
        r#"/aside "Kit" "Una" or "Noor" | Wait."#,
        r#"/aside Kit Una | Wait."#,
    ] {
        assert_eq!(s.dispatch(line).unwrap_err().code(), "INVALID_SCHEMA");
    }
    let command = r#"/aside "Kit" "Una" | Wait."#;
    s.command_stream = true;
    assert_eq!(s.dispatch(command).unwrap_err().code(), "UNSUPPORTED");
    s.command_stream = false;
    s.player_silent_control = true;
    assert_eq!(s.dispatch(command).unwrap_err().code(), "UNSUPPORTED");
    s.player_silent_control = false;
    assert_eq!(s.runtime.projection().unwrap(), prior);
    assert_eq!(s.status().unwrap(), status);
    s.pause().unwrap();
    assert_eq!(s.dispatch(command).unwrap_err().code(), "WRITER_NOT_ACTIVE");
    drop(s);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_private_reply_follows_the_heard_speaker_not_a_namesake_after_departure() {
    let (root, mut s) = crossing("Noor");
    let other = root.join("left-the-pier");
    let tell = |session: &mut ProductSession, who: &str, listener: &str, words: &str| {
        act_as(
            session,
            who,
            Action::Communicate {
                recipient_ids: vec![listener.into()],
                channel: "whisper".into(),
                speech_text: words.into(),
            },
        );
    };
    tell(&mut s, "noor", "player", "The rope is wet.");
    tell(&mut s, "noor", "player", "The rope is wet.");
    tell(&mut s, "rider", "player", "Watch the tide.");
    tell(&mut s, "noor", "player", "Stay here.");
    tell(&mut s, "rider", "player", "Stay here.");
    tell(&mut s, "rider", "kit", "Between us.");
    s.dispatch("/say My own words.").unwrap();
    s.fork(other.to_str().unwrap()).unwrap();
    s.quit().unwrap();
    drop(s);

    let mut away = ProductSession::open(&other, None).unwrap();
    away.dispatch("go Bell Loft").unwrap();
    act_as(
        &mut away,
        "rider",
        Action::Move {
            destination_id: "loft".into(),
        },
    );
    let before = away.runtime.projection().unwrap();
    // Only rider is here, but proximity must never break a tie in who
    // actually spoke, nor redirect a reply meant for Noor back at the pier.
    for words in [
        "Stay here.",
        "The rope is wet.",
        "Between us.",
        "My own words.",
        "Watch the",
    ] {
        assert_eq!(
            away.dispatch(&format!("/reply {words} | Later."))
                .unwrap_err()
                .code(),
            "INVALID_PRODUCT_AUDIENCE"
        );
    }
    assert_eq!(away.runtime.projection().unwrap(), before);
    assert_eq!(
        away.dispatch("/reply Watch the tide. | At the loft.")
            .unwrap()["recipients"],
        json!(["rider"])
    );
    away.quit().unwrap();
    drop(away);

    let mut stay = ProductSession::open(&root, None).unwrap();
    stay.resume().unwrap();
    assert_eq!(
        stay.dispatch("/whisper Noor | Not by name.")
            .unwrap_err()
            .code(),
        "INVALID_PRODUCT_AUDIENCE"
    );
    assert_eq!(
        stay.dispatch("/reply The rope is wet. | Bring it inside.")
            .unwrap()["recipients"],
        json!(["noor"])
    );
    stay.quit().unwrap();
    drop(stay);
    for (save, expected, reply) in [
        (&root, "noor", "Bring it inside."),
        (&other, "rider", "At the loft."),
    ] {
        let cold = ProductSession::open(save, None).unwrap();
        for actor in ["noor", "rider", "kit"] {
            let view = read_product_actor(&cold.runtime, &cold.fixture, actor).unwrap();
            let heard = view
                .received_messages
                .iter()
                .any(|m| m.speaker_id == "player" && m.channel == "whisper" && m.text == reply);
            assert_eq!(heard, actor == expected, "{actor}: {reply}");
        }
        assert_eq!(replay_session(save).unwrap()["live_posts"], 0);
    }
    fs::remove_dir_all(root).unwrap();
}
