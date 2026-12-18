//! Ordinary departure control, with the same public opening as the player menu.
//! This verifies mechanisms, not whether a real person or model chooses well.
use super::*;

fn decide(request: &ModelRequest, normal: Value) -> Result<Value> {
    if request.role != ResearchRole::ActorIntent {
        return Ok(normal);
    }
    let (fields, _) = offline::ordered_input(&parse_json_persisted(&request.body)?)?;
    let state = Value::Object(fields);
    let held = state["deliveries"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|d| {
            d["item_id"] == "key"
                && d["currently_held"] == true
                && d["receipt"]["receipt_id"].is_string()
        });
    let ordinary = &state["ordinary_play"];
    let last = state["recent_action_results"].as_array().unwrap().last();
    let actor = state["actor_id"].as_str().unwrap();
    let at = state["current_location"].as_str().unwrap();
    let transfer = |to| {
        json!({"kind":"act","action":{
            "kind":"TRANSFER","item_id":"key","to_actor_id":to
        }})
    };
    let chosen = match (actor, at) {
        ("noor", "pier") if held => transfer("kit"),
        ("kit", "pier") if state["mind_state_version"] == "0" => {
            json!({"kind":"act","action":{"kind":"WAIT","duration_ms":10_000}})
        }
        ("kit", "pier") if last.is_some_and(|a| a["kind"] == "WAIT") => {
            json!({"kind":"act","action":{"kind":"MOVE","destination_id":"loft"}})
        }
        ("kit", "loft")
            if held
                && last.is_some_and(|a| a["kind"] == "MOVE")
                && ordinary["opportunity"]["previous_due_ms"] == ordinary["sim_time_ms"]
                && ordinary["listeners"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r == "player") =>
        {
            transfer("player")
        }
        _ => json!({"kind":"idle"}),
    };
    Ok(chosen)
}

fn tick(s: &mut ProductSession, id: &str) -> (PlayerFrame, Value) {
    let index = s.cursor.next_step;
    let frame = s.handle_event(PlayEvent::Advance(1)).unwrap();
    let (fields, _) = offline::ordered_input(&role_tests::wire(&s.root, index, id)).unwrap();
    assert_eq!(fields["actor_id"], id);
    (frame, Value::Object(fields))
}

fn holding(s: &ProductSession) -> String {
    s.runtime
        .projection()
        .unwrap()
        .current_facts
        .into_values()
        .find(|f| !f.retired && f.subject_ref == "key" && f.predicate == "ownership_transferred")
        .unwrap()
        .object
        .value
}

#[test]
fn departure_preserves_an_offscreen_cause_and_a_separate_itinerary() {
    // This is the same ordinary origin binding as entering "Liv" in visit.
    let origin = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ferry-dawn.json");
    let root = std::env::temp_dir().join(format!(
        "rw-departure-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let fixture = ProductWorldFixture::reviewed_entry(&origin, Some("liv")).unwrap();
    init_fixture(&root, fixture).unwrap();
    let mut source = ProductSession::open(&root, None).unwrap();
    source.handle_event(PlayEvent::Resume).unwrap();
    let common = source.runtime.projection().unwrap();
    for arm in ["stay", "leave", "interfere"] {
        let path = root.join(arm);
        let fork = source
            .dispatch(&format!("/fork {}", path.display()))
            .unwrap();
        assert_eq!(fork["common_history_open_head_digest"], common.head_digest);
    }
    source.quit().unwrap();
    drop(source);

    for (arm, depart, supply) in [
        ("stay", false, true),
        ("leave", true, true),
        ("interfere", true, false),
    ] {
        let path = root.join(arm);
        POLICY.set(None);
        let mut s = ProductSession::open(&path, None).unwrap();
        assert_eq!(
            s.runtime.projection().unwrap().sim_time_ms,
            common.sim_time_ms
        );
        s.handle_event(PlayEvent::Resume).unwrap();
        if supply {
            let out = s.handle_line("把Iron key交给Noor");
            assert!(out.contains("转归Noor持有"), "{out}");
        }
        if depart {
            let out = s.handle_line("go Bell Loft");
            assert!(out.contains("Bell Loft"), "{out}");
        }

        POLICY.set(Some(decide));
        let (_, initial) = tick(&mut s, "kit");
        assert_eq!(initial["current_goal"], "Wait for the noon boat.");
        let (report, cause) = tick(&mut s, "noor");
        assert_eq!(cause["current_goal"], "Find the missing ledger.");
        assert_eq!(cause["current_location"], "pier");
        assert_eq!(
            cause["deliveries"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|d| d["item_id"] == "key" && d["currently_held"] == true)
            }),
            supply
        );
        assert_eq!(holding(&s), if supply { "kit" } else { "player" });
        // The origin action happened before any inquiry. Leaving did not
        // permit the player to hear it or learn Kit's new ownership.
        if depart {
            assert!(report.receipts.is_empty(), "{arm}: {report:?}");
            assert!(!s.handle_line("/look").contains("转归Kit持有"));
        }
        let (_, follow) = tick(&mut s, "kit");
        assert_eq!(
            follow["recent_action_results"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["result"]["duration_ms"],
            10_000
        );
        assert_eq!(
            read_product_actor(&s.runtime, &s.fixture, "kit")
                .unwrap()
                .location_id
                .as_deref(),
            Some("loft")
        );
        s.handle_line("/pause");
        s.quit().unwrap();
        let before = s.runtime.projection().unwrap();
        drop(s);

        let mut s = ProductSession::open(&path, None).unwrap();
        assert_eq!(s.runtime.projection().unwrap(), before);
        assert_eq!(
            s.handle_event(PlayEvent::Advance(1)).unwrap().stop,
            StepStop::Paused
        );
        let opening = s.handle_line("/look");
        assert!(
            opening.contains(if depart { "Bell Loft" } else { "South Pier" }),
            "{opening}"
        );
        assert_eq!(opening.contains("你手里有Iron key"), !supply);
        assert_eq!(s.runtime.projection().unwrap(), before);
        s.handle_event(PlayEvent::Resume).unwrap();
        // Noor receives a follow-up opportunity but may stay silent.
        if supply {
            tick(&mut s, "noor");
        }
        let (out, resumed) = tick(&mut s, "kit");
        assert_eq!(resumed["current_location"], "loft");
        assert_eq!(
            resumed["recent_action_results"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["kind"],
            "MOVE"
        );
        assert_eq!(
            holding(&s),
            if supply && !depart { "kit" } else { "player" }
        );
        let destination_receipt = supply && depart;
        assert_eq!(
            out.text.contains("你收到"),
            destination_receipt,
            "{arm}: {out:?}"
        );
        if destination_receipt {
            let observed = read_product_player(&s.runtime, &s.fixture)
                .unwrap()
                .deliveries;
            let received = observed
                .iter()
                .find(|d| d.item_id == "key" && d.currently_held)
                .unwrap();
            let noor = read_product_actor(&s.runtime, &s.fixture, "noor").unwrap();
            assert!(
                !noor
                    .deliveries
                    .iter()
                    .any(|d| d.receipt.receipt_id == received.receipt.receipt_id)
            );
            let state = s.runtime.projection().unwrap();
            assert!(!state.knowledge_receipts.values().any(|receipt| {
                receipt.observer_id == "noor"
                    && receipt.source_event_ref == received.receipt.event_id
            }));
        }
        let after = s.runtime.projection().unwrap();
        drop(s);
        let replay = replay_session(&path).unwrap();
        assert_eq!(replay["replayed_seq"], after.seq);
        assert_eq!(replay["live_posts"], 0);
        eprintln!(
            "{arm}: origin transfer={supply}, Kit at loft, fresh player delivery={destination_receipt}"
        );
    }
    POLICY.set(None);
    let source = ProductSession::open(&root, None).unwrap();
    assert_eq!(source.runtime.projection().unwrap(), common);
    drop(source);
    fs::remove_dir_all(root).unwrap();
}
