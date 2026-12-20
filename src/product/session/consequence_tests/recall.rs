//! Compare actual ordered requests at the same offline opportunity.
use super::*;

thread_local! {
    pub(super) static CITE: Cell<bool> = const { Cell::new(false) };
    pub(super) static ACT: Cell<bool> = const { Cell::new(false) };
    pub(in crate::product_demo) static BASELINE: Cell<bool> = const { Cell::new(false) };
}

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
                speech_text: text.into(),
            },
        );
    };
    // Two pre-handoff receipts also carry reviewed origin provenance.
    // Compensate its 76 encoded bytes (history + escaped dynamic state)
    // with 19 fewer bytes of padding each, not by dropping any metadata.
    say(s, &format!("{:.<45}", WORDS[0]));
    s.player_speech(&format!("{:.<45}", WORDS[1])).unwrap();
    give_key(s);
    s.player_speech(&format!("{:.<64}", WORDS[2])).unwrap();
    say(s, &format!("{:.<64}", WORDS[3]));
    for i in 0..24 {
        let line = format!("The next sailing is listed on board {i}.");
        if i % 2 == 0 {
            say(s, &format!("{line:.<64}"));
        } else {
            s.player_speech(&format!("{line:.<64}")).unwrap();
        }
    }
}

fn fields(root: &Path, role: &str, transferred: bool, branch: &str) -> usize {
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
    let body = parse_json_persisted(&wire).unwrap();
    let (state, task) = offline::ordered_input(&body).unwrap();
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
    for row in messages.as_array().unwrap() {
        let receipt = &row["receipt"];
        let id = &receipt["receipt_id"];
        assert!(ids.as_array().unwrap().contains(id));
        if role == "MindInterpreter" {
            assert!(task["source_receipt_refs"].as_array().unwrap().contains(id));
        }
        assert!(history(&body).any(|source| {
            let p = &source["payload"];
            p["source_receipt_refs"] == json!([id])
                && p["owner"] == "kit"
                && p["fork_origin"]["branch_id"] == branch
                && p["source_event_id"] == receipt["event_id"]
                && p["source_event_digest"] == receipt["event_digest"]
                && p["permitted_payload"]["claims"] == json!([row["text"]])
        }));
    }
    if role == "ActorIntent" && !BASELINE.get() {
        assert_eq!(decide(&body).unwrap()["kind"], "act");
        for mutation in ["drop", "swap", "wrong-person"] {
            let mut changed = state.clone();
            let rows = changed["received_messages"].as_array_mut().unwrap();
            match mutation {
                "drop" => {
                    rows.remove(2);
                }
                "swap" => rows[2]["receipt"] = rows[1]["receipt"].clone(),
                _ => rows[2]["speaker_id"] = json!("noor"),
            }
            assert!(!supported(&changed, &body));
        }
    }
    assert_eq!(hits, if BASELINE.get() { 0 } else { 4 });
    assert_eq!(
        state["deliveries"][0]["currently_held"],
        !(transferred && role == "MindInterpreter")
    );
    wire.len()
}

#[test]
fn distinct_encounters_displace_linked_testimony() {
    let (root, mut parent) = role_tests::life("liv");
    prepare(&mut parent);
    let mut sizes = Vec::new();
    for (name, baseline, transfer) in [
        ("plain", true, false),
        ("focus", false, false),
        ("choice", false, true),
    ] {
        BASELINE.set(baseline);
        let path = root.join(name);
        parent.fork(path.to_str().unwrap()).unwrap();
        let mut s = ProductSession::open(&path, None).unwrap();
        let full = read_product_actor(&s.runtime, &s.fixture, "kit").unwrap();
        assert_eq!(full.received_messages.len(), 34);
        assert!(full.deliveries[0].currently_held);
        s.handle_event(PlayEvent::FocusLost).unwrap();
        drop(s);
        let mut s = ProductSession::open(&path, None).unwrap();
        s.handle_event(PlayEvent::Resume).unwrap();
        let branch = s.meta.branch_id.clone();
        if baseline || transfer {
            ACT.set(true);
        } else {
            next_player(json!({"kind":"idle"}));
        }
        let frame = s.handle_event(PlayEvent::Advance(1)).unwrap();
        assert_eq!(
            frame.stop,
            if transfer {
                StepStop::Visible
            } else {
                StepStop::QuietBound
            },
            "{frame:?}"
        );
        assert!(!frame.text.contains(WORDS[3]));
        assert_eq!(frame.receipts.len(), usize::from(transfer));
        let player = read_product_player(&s.runtime, &s.fixture).unwrap();
        assert!(
            !player
                .received_messages
                .iter()
                .any(|m| m.text.starts_with(WORDS[3]))
        );
        if transfer {
            let key = player
                .deliveries
                .iter()
                .find(|d| d.item_id == "key" && d.currently_held)
                .unwrap();
            assert_eq!(frame.receipts, [key.receipt.receipt_id.clone()]);
        }
        assert_eq!(
            s.runtime.replay_offline().unwrap(),
            s.runtime.projection().unwrap()
        );
        drop(s);
        sizes.push(
            ["ActorIntent", "MindInterpreter"].map(|role| fields(&path, role, transfer, &branch)),
        );
        let before = calls(&path);
        assert_eq!(before.as_array().unwrap().len(), 2);
        assert_eq!(replay_session(&path).unwrap()["live_posts"], 0);
        assert_eq!(calls(&path), before);
    }
    assert_eq!(sizes[0], sizes[1]);
    assert_eq!(sizes[2][0], sizes[0][0]);
    assert!(
        read_product_actor(&parent.runtime, &parent.fixture, "kit")
            .unwrap()
            .deliveries[0]
            .currently_held
    );
    drop(parent);
    fs::remove_dir_all(root).unwrap();
}

pub(in crate::product_demo) fn history(body: &Value) -> impl Iterator<Item = Value> + '_ {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "system")
        .flat_map(|m| m["content"].as_str().unwrap().lines())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| row["record_type"] == "authorized_source")
}

// Scripted trust control: decline to release the key on hearsay alone.
// Require both statements by the same person and the other person's
// first-hand admission. Never infer possession from any of their words.
fn supported(state: &Value, body: &Value) -> bool {
    let messages = state["received_messages"].as_array().unwrap();
    let mut rows = messages.iter();
    for (word, speaker, channel) in [
        (WORDS[1], "player", "speech"),
        (WORDS[2], "player", "speech"),
        (WORDS[3], "noor", "whisper"),
    ] {
        let Some(row) = rows.find(|m| {
            m["speaker_id"] == speaker
                && m["channel"] == channel
                && m["text"].as_str().unwrap().starts_with(word)
        }) else {
            return false;
        };
        let r = &row["receipt"];
        if !history(body).any(|source| {
            let p = &source["payload"];
            p["owner"] == state["actor_id"]
                && p["source_receipt_refs"] == json!([r["receipt_id"]])
                && p["source_event_id"] == r["event_id"]
                && p["permitted_payload"]["claims"] == json!([row["text"]])
        }) {
            return false;
        }
    }
    state["deliveries"].as_array().is_some_and(|d| {
        d.iter()
            .any(|r| r["item_id"] == "key" && r["currently_held"] == true)
    })
}

pub(super) fn decide(body: &Value) -> Result<Value> {
    let (state, _) = offline::ordered_input(body)?;
    Ok(if supported(&Value::Object(state), body) {
        json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"key","to_actor_id":"player"}})
    } else {
        json!({"kind":"idle"})
    })
}

// The interpreter may cite a subset of the current manifest. The text
// carries neither the content of the outstanding promise nor a reminder.
pub(super) fn cite(body: &Value, mut normal: Value) -> Result<Value> {
    let (state, _) = offline::ordered_input(body)?;
    normal["unresolved_questions"] = json!(["Is it still possible?"]);
    normal["source_receipt_refs"] = Value::Array(
        state["received_messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["speaker_id"] == "player")
            .map(|m| m["receipt"]["receipt_id"].clone())
            .collect(),
    );
    assert_eq!(normal["source_receipt_refs"].as_array().unwrap().len(), 2);
    Ok(normal)
}

#[test]
fn returning_speaker_and_open_question_recover_different_pairs_without_a_delivery() {
    check_return(None);
}

#[test]
fn a_repeated_revision_keeps_the_original_and_the_latest_occurrence() {
    check_return(Some("speech"));
}

#[test]
fn matching_words_over_different_channels_are_distinct_testimony() {
    check_return(Some("whisper"));
}

fn check_return(repetition: Option<&str>) {
    let (root, mut s) = role_tests::life("liv");
    for (i, line) in ["I will mend your old compass.", "Actually only its strap."]
        .into_iter()
        .enumerate()
    {
        let intent = ActionIntent::with_id(
            format!("quiet-{i}"),
            vec![ActionStep {
                step_id: "tell".into(),
                depends_on: vec![],
                action: Action::Communicate {
                    recipient_ids: vec!["kit".into()],
                    channel: "whisper".into(),
                    speech_text: line.into(),
                },
            }],
        )
        .unwrap();
        assert_eq!(
            s.player_typed_action(line, "COMMUNICATE", intent).unwrap()["status"],
            "Accepted"
        );
    }
    let speak = |s: &mut ProductSession, channel: &str, line: &str| {
        role_tests::act_as(
            s,
            "noor",
            Action::Communicate {
                recipient_ids: vec!["kit".into()],
                channel: channel.into(),
                speech_text: line.into(),
            },
        )
    };
    speak(&mut s, "speech", "I heard the workshop shut.");
    speak(&mut s, "speech", "It was the smaller shop.");
    if let Some(channel) = repetition {
        speak(&mut s, channel, "It was the smaller shop.");
    }
    let earlier = read_product_actor(&s.runtime, &s.fixture, "kit").unwrap();
    let testimony: Vec<_> = earlier
        .received_messages
        .iter()
        .filter(|m| m.speaker_id == "noor")
        .collect();
    assert_eq!(testimony.len(), 2 + usize::from(repetition.is_some()));
    let first = usize::from(repetition == Some("whisper"));
    let pair = [testimony[first], testimony.last().copied().unwrap()];
    CITE.set(true);
    next_player(json!({"kind":"idle"}));
    assert_eq!(s.advance(1).unwrap().stop, StepStop::QuietBound);
    for i in 0..20 {
        s.player_speech(&format!("Ticket number {i}.")).unwrap();
    }
    speak(&mut s, "speech", "Good morning.");
    s.handle_event(PlayEvent::FocusLost).unwrap();
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    s.handle_event(PlayEvent::Resume).unwrap();
    let plain = product_actor_sources(&s.runtime, &s.fixture, "kit").unwrap();
    assert!(
        plain
            .view
            .received_messages
            .iter()
            .all(|m| m.text.starts_with("Ticket") || m.text == "Good morning.")
    );
    for _ in 0..2 {
        next_player(json!({"kind":"idle"}));
        assert_eq!(s.advance(1).unwrap().stop, StepStop::QuietBound);
    }
    for role in ["ActorIntent", "MindInterpreter"] {
        let wire = |id: &str| {
            fs::read_to_string(
                root.join(EVIDENCE_DIR)
                    .join(format!("step-{id}-{role}.request.json")),
            )
            .unwrap()
        };
        let bystander = wire("001-noor");
        assert!(
            !bystander.contains("compass")
                && !bystander.contains("strap")
                && !bystander.contains("Is it still possible?")
        );
        let kit = wire("002-kit");
        let (fields, _) =
            offline::ordered_input(&parse_json_persisted(kit.as_bytes()).unwrap()).unwrap();
        let messages = fields["received_messages"].as_array().unwrap();
        let observed: Vec<_> = messages
            .iter()
            .filter(|m| m["speaker_id"] == "noor" && m["text"] != "Good morning.")
            .cloned()
            .collect();
        eprintln!(
            "{role} {repetition:?}: {} bytes, {} earlier statements",
            kit.len(),
            observed.len()
        );
        assert_eq!(json!(observed), json!(pair), "{role}");
        assert_eq!(
            fields["historical_receipt_ids"].as_array().unwrap().len(),
            16
        );
        let text = fields["received_messages"].to_string();
        assert!(
            text.contains("compass")
                && text.contains("strap")
                && (repetition == Some("whisper") || text.contains("workshop"))
                && text.contains("smaller shop"),
            "{text}"
        );
        assert_eq!(fields["known_relationships"], json!([]));
    }
    drop(s);
    let before = calls(&root);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    assert_eq!(calls(&root), before);
    fs::remove_dir_all(root).unwrap();
}

const OWN_OFFER: &str = "I can stay after closing to review the docket.";
const OWN_FOLLOWUP: &str = "You can still take me up on my offer.";

thread_local! {
    static OWN_STAGE: Cell<u8> = const { Cell::new(0) };
    static CITE_OWN: Cell<bool> = const { Cell::new(false) };
}

fn own_offer_receipt(body: &Value, fields: &serde_json::Map<String, Value>) -> Option<String> {
    let action = fields["recent_action_results"]
        .as_array()?
        .iter()
        .find(|a| a["kind"] == "COMMUNICATE" && a["result"]["text"] == OWN_OFFER)?;
    history(body).find_map(|source| {
        let p = &source["payload"];
        if p["owner"] == "npc-a" && p["source_event_id"] == action["event_id"] {
            p["source_receipt_refs"][0].as_str().map(str::to_owned)
        } else {
            None
        }
    })
}

fn own_offer_policy(request: &ModelRequest, mut normal: Value) -> Result<Value> {
    let body = parse_json_persisted(&request.body)?;
    let (fields, task) = offline::ordered_input(&body)?;
    if fields["actor_id"] != "npc-a" {
        return Ok(if request.role == ResearchRole::ActorIntent {
            json!({"kind":"idle"})
        } else {
            normal
        });
    }
    let stage = OWN_STAGE.get();
    let receipt = own_offer_receipt(&body, &fields);
    if request.role == ResearchRole::ActorIntent {
        return Ok(match stage {
            0 => json!({"kind":"speak","text":OWN_OFFER}),
            1 => json!({"kind":"act","action":{"kind":"WAIT","duration_ms":30000}}),
            _ if receipt.is_some() => json!({"kind":"speak","text":OWN_FOLLOWUP}),
            _ => json!({"kind":"idle"}),
        });
    }
    if stage < 2 {
        let offered = receipt.expect("accepted own speech is available before message pressure");
        let refs = task["source_receipt_refs"].as_array().unwrap();
        assert!(refs.contains(&json!(offered)));
        let citation = if CITE_OWN.get() {
            json!(offered)
        } else {
            refs.iter()
                .find(|id| id.as_str() != Some(offered.as_str()))
                .unwrap()
                .clone()
        };
        normal["unresolved_questions"] = json!(["Is the arrangement still needed?"]);
        normal["source_receipt_refs"] = json!([citation]);
    }
    Ok(normal)
}

#[test]
fn a_cited_own_offer_can_inform_an_ordinary_cold_return() {
    for cited in [false, true] {
        CITE_OWN.set(cited);
        OWN_STAGE.set(0);
        super::continuity::POLICY.set(Some(own_offer_policy));
        let (root, mut s) = tests::test_session("own-offer-continuity");
        let (opening_offer, error, _) = s.handle_console_line("/step");
        assert!(error.is_none() && opening_offer.contains(OWN_OFFER));
        let offered = s
            .runtime
            .events()
            .unwrap()
            .into_iter()
            .find(|event| {
                event.actor_ref_or_none.as_deref() == Some("npc-a")
                    && event
                        .normalized_changes
                        .iter()
                        .any(|change| change.data["exact_text"] == OWN_OFFER)
            })
            .unwrap();
        let (receipt, _) = offered
            .visibility_receipt_observers
            .iter()
            .find(|(_, actor)| actor.as_str() == "npc-a")
            .unwrap();
        OWN_STAGE.set(1);
        for _ in 0..5 {
            assert_eq!(s.advance(1).unwrap().stop, StepStop::QuietBound);
        }
        let recent = s.npc_material("npc-a").unwrap().0.view.recent_actions;
        assert_eq!(recent.last().unwrap()["kind"], "WAIT");
        let mind = s.runtime.mind_state("npc-a").unwrap().unwrap();
        let content = parse_json_persisted(mind["content"].as_str().unwrap().as_bytes()).unwrap();
        assert!(
            mind["source_receipt_refs"]
                .as_array()
                .unwrap()
                .contains(&json!(receipt))
        );
        assert_eq!(content["source_receipt_refs"].as_array().unwrap().len(), 1);
        assert_eq!(content["source_receipt_refs"][0] == receipt.as_str(), cited);
        for index in 0..20 {
            let (text, error, _) = s.handle_console_line(&format!("/say Docket number {index}."));
            assert!(error.is_none(), "{text}");
        }
        s.dispatch("/pause").unwrap();
        s.dispatch("/quit").unwrap();
        let before = s.runtime.projection().unwrap();
        drop(s);

        OWN_STAGE.set(2);
        let mut s = ProductSession::open(&root, None).unwrap();
        assert_eq!(s.advance(1).unwrap().stop, StepStop::Paused);
        assert_eq!(s.runtime.projection().unwrap(), before);
        s.dispatch("/resume").unwrap();
        let step = s.cursor.next_step;
        let (text, error, _) = s.handle_console_line("/step");
        super::continuity::POLICY.set(None);
        assert!(error.is_none());
        assert_eq!(text.contains(OWN_FOLLOWUP), cited, "{text}");
        let request = role_tests::wire(&root, step, "npc-a");
        let (fields, _) = offline::ordered_input(&request).unwrap();
        assert_eq!(fields["actor_id"], "npc-a");
        let ids = fields["historical_receipt_ids"].as_array().unwrap();
        assert_eq!(ids.len(), 16);
        assert_eq!(ids.contains(&json!(receipt)), cited);
        assert_eq!(
            own_offer_receipt(&request, &fields).as_ref(),
            cited.then_some(receipt)
        );
        assert_eq!(
            s.runtime
                .projection()
                .unwrap()
                .utterances
                .values()
                .filter(|u| u.speaker_ref == "npc-a" && u.exact_text == OWN_FOLLOWUP)
                .count(),
            usize::from(cited)
        );
        s.dispatch("/quit").unwrap();
        drop(s);
        assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
        fs::remove_dir_all(root).unwrap();
    }
}

fn give_key(s: &mut ProductSession) {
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
}

// Keep the policy and possession fixed. A second greeting or a nearby
// voice must not erase the testimony before Kit gets a chance to act.
#[test]
fn a_return_encounter_outlasts_the_first_greeting_but_not_another_absence() {
    let (root, mut parent) = role_tests::life("liv");
    let tell = |s: &mut ProductSession, text: &str| {
        role_tests::act_as(
            s,
            "noor",
            Action::Communicate {
                recipient_ids: vec!["kit".into()],
                channel: "whisper".into(),
                speech_text: text.into(),
            },
        );
    };
    give_key(&mut parent);
    // Keep the two player statements outside the custody neighborhood.
    for i in 0..4 {
        tell(&mut parent, &format!("Boarding group {i}."));
    }
    for line in &WORDS[1..3] {
        parent.dispatch(&format!("/say {line}")).unwrap();
    }
    for i in 0..20 {
        tell(&mut parent, &format!("Crossing {i} has left."));
    }
    for (arm, greetings, intervening, transfer) in [
        ("single", 1, 0, true),
        ("follow-up", 2, 0, true),
        ("interrupted", 1, 7, true),
        ("absent", 0, 0, false),
        ("aged", 1, 8, false),
    ] {
        let path = root.join(arm);
        parent.fork(path.to_str().unwrap()).unwrap();
        let mut s = ProductSession::open(&path, None).unwrap();
        if intervening == 0 {
            tell(&mut s, WORDS[3]);
        }
        for line in ["Good morning.", "It is windy."].iter().take(greetings) {
            s.dispatch(&format!("/say {line}")).unwrap();
        }
        for i in 1..intervening {
            tell(&mut s, &format!("The bell rang {i} times."));
        }
        if intervening > 0 {
            tell(&mut s, WORDS[3]);
        }
        s.handle_event(PlayEvent::FocusLost).unwrap();
        drop(s);
        let mut s = ProductSession::open(&path, None).unwrap();
        s.handle_event(PlayEvent::Resume).unwrap();
        let plain = product_actor_sources(&s.runtime, &s.fixture, "kit").unwrap();
        assert!(
            !plain
                .view
                .received_messages
                .iter()
                .any(|m| WORDS[1..3].contains(&m.text.as_str()))
        );
        ACT.set(true);
        let frame = s.handle_event(PlayEvent::Advance(1)).unwrap();
        assert_eq!(
            frame.stop,
            if transfer {
                StepStop::Visible
            } else {
                StepStop::QuietBound
            },
            "{arm}: {frame:?}"
        );
        assert!(!frame.text.contains(WORDS[3]));
        let player = read_product_player(&s.runtime, &s.fixture).unwrap();
        let returned: Vec<_> = player
            .deliveries
            .iter()
            .filter(|d| d.item_id == "key" && d.currently_held)
            .map(|d| d.receipt.receipt_id.clone())
            .collect();
        assert_eq!(returned.len(), usize::from(transfer));
        assert_eq!(frame.receipts, returned);
        for role in ["ActorIntent", "MindInterpreter"] {
            let wire = fs::read(
                path.join(EVIDENCE_DIR)
                    .join(format!("step-000-kit-{role}.request.json")),
            )
            .unwrap();
            let body = parse_json_persisted(&wire).unwrap();
            let (state, _) = offline::ordered_input(&body).unwrap();
            let messages = state["received_messages"].as_array().unwrap();
            assert_eq!(
                state["historical_receipt_ids"].as_array().unwrap().len(),
                16
            );
            for line in &WORDS[1..3] {
                assert_eq!(
                    messages
                        .iter()
                        .any(|m| m["speaker_id"] == "player" && m["text"] == *line),
                    transfer,
                    "{arm} {role}"
                );
            }
            eprintln!("{arm} {role}: {} bytes", wire.len());
        }
        assert_eq!(
            s.runtime.replay_offline().unwrap(),
            s.runtime.projection().unwrap()
        );
        drop(s);
        let before = calls(&path);
        assert_eq!(replay_session(&path).unwrap()["live_posts"], 0);
        assert_eq!(calls(&path), before);
    }
    drop(parent);
    fs::remove_dir_all(root).unwrap();
}
