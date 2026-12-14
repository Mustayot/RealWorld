//! Test the ordinary path through the actual product executable and scoped loopback wire.
use super::fixture::*;
use serde_json::{Value, json};

const METHOD: &str = "我照着旧信里的折痕，把纸条折成一只会认路的小船，让它去找林岑。";
const CARRY: &str =
    "Creased paper seeks its addressee. A returning tide carries a witness to the archive.";
const STILL: &str = "Creases retain sound but cannot propel an object.";
const DELIVERY_REPORT: &str = "The folded note reached you.";

fn effect(w: &Wire, predicate: &str, destination: &str, cause: &str) -> Value {
    let state = w.state("ordinary_play");
    assert_eq!(state["schema"], "ordinary/1");
    assert!(!w.contains("required_discriminator_field"));
    let row = state["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["predicate"] == predicate)
        .unwrap();
    let receipt = row["receipt_id"].as_str().unwrap();
    assert!(
        w.sources()
            .any(|s| s["payload"]["source_receipt_refs"][0] == receipt)
    );
    let mut change = fact(
        "consequence",
        receipt,
        row["subject_ref"].as_str().unwrap(),
        predicate,
        "ref",
        destination,
    );
    change["qualifiers"] = json!({"previous":row["fact_id"],"cause":cause});
    let mut response = proposal(receipt, json!([change]));
    let draft = &mut response["open_proposal"];
    draft["reasoning_summary"] = json!(format!("{}: {cause}", w.input().unwrap_or("observed")));
    if let Some(law) = w.state("effective_local_rules").as_array().unwrap().first() {
        draft["evidence_refs"] = json!([receipt, law["rule_id"]]);
        draft["changes"][0]["source_refs"] = draft["evidence_refs"].clone();
    }
    if let Some(input) = w.input() {
        response["player_choice"] = json!({"attempt":input,"consequences":["consequence"]});
    }
    response
}

fn decide(w: &Wire) -> Value {
    let task = &w.task()["task"];
    if task["schema"] == "realworld-demo.mind-update/1" {
        return json!({"schema":"realworld-demo.mind-update/1","actor_id":w.actor(),
            "interpretation":"The witness noticed a change.","current_goal":"Check the paper.",
            "strategy":"Compare provenance.","personality":"Attentive","beliefs":[],"relationships":[],
            "completed_items":[],"unresolved_questions":[],"source_receipt_refs":task["source_receipt_refs"]});
    }
    let rule = &w.state("effective_local_rules")[0];
    if w.actor() == "player" {
        assert_eq!(w.input(), Some(METHOD));
        assert_eq!(w.state("player_intent")["original_text"], METHOD);
        if rule["text"] == STILL {
            let mut answer = withhold("reject");
            answer["open_proposal"]["reasoning_summary"] =
                json!("The paper retains sound but cannot travel.");
            return answer;
        }
        assert_eq!(rule["text"], CARRY);
        return effect(
            w,
            "ownership_transferred",
            "npc-a",
            "the creases seek a recipient",
        );
    }
    assert_eq!(w.actor(), "npc-a");
    assert!(!w.contains(METHOD));
    assert!(!w.contains("the creases seek a recipient"));
    // Both arms hear the same claim. Only a witnessed, active transfer can
    // establish custody; a speech receipt proves what was said, not delivery.
    let report = w
        .state("received_messages")
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["text"] == DELIVERY_REPORT && row["speaker_id"] == "player")
        .expect("the listener received the common testimony");
    let report_receipt = report["receipt"]["receipt_id"].as_str().unwrap();
    let custody = w.state("ordinary_play")["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["subject_ref"] == "note-paper"
                && row["predicate"] == "ownership_transferred"
                && row["value"] == "npc-a"
        });
    let Some(custody) = custody else {
        // Empty delivery fields are omitted from the scoped request.
        return json!({"kind":"idle"});
    };
    let delivery = w
        .state("deliveries")
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["item_id"] == "note-paper");
    let custody_receipt = custody["receipt_id"].as_str().unwrap();
    assert_ne!(custody_receipt, report_receipt);
    assert!(
        w.sources()
            .any(|source| source["payload"]["source_receipt_refs"][0] == custody_receipt)
    );
    assert_eq!(delivery.unwrap()["currently_held"], true);
    assert_eq!(w.state("current_location"), "loc-commons");
    assert!(
        !w.state("reachable_location_ids")
            .as_array()
            .unwrap()
            .contains(&json!("loc-archive"))
    );
    let mut answer = effect(
        w,
        "position_changed",
        "loc-archive",
        "the tide carries the witness",
    );
    answer["open_proposal"]["changes"][0]["qualifiers"]["world_event"] = rule["rule_id"].clone();
    answer
}

#[test]
fn receipt_of_a_novel_transfer_changes_an_independent_turn_after_reopen() {
    let root = Workspace::new();
    let parent = root.0.join("origin");
    cli(&parent, "init", "", false);
    let a = root.0.join("tide");
    let b = root.0.join("still");
    cli(
        &parent,
        "play",
        &format!("/fork {}\n/fork {}\n/quit\n", a.display(), b.display()),
        false,
    );
    let original = event_bytes(&parent);
    for (path, law, accepted) in [(&a, CARRY, true), (&b, STILL, false)] {
        enact(path, "loc-commons", "entity:location:loc-commons", law);
        let prefix = event_bytes(path);
        let server = bind(path, 3, decide);
        let output = cli(path, "play", &format!("/resume\n{METHOD}\n/quit\n"), true);
        let after = event_bytes(path);
        assert_eq!(
            after.len(),
            prefix.len() + usize::from(accepted),
            "{output}"
        );
        assert_eq!(prefix, after[..prefix.len()]);
        if accepted {
            let gift = events(&after).pop().unwrap();
            assert_eq!(
                gift["normalized_changes"][0]["data"]["object"]["value"],
                "npc-a"
            );
            assert_eq!(gift["visibility_receipts"].as_array().unwrap().len(), 2);
        } else {
            assert!(output.contains("cannot travel"), "{output}");
        }
        assert_eq!(server.request_count(), 1);
        cli(
            path,
            "play",
            &format!("/resume\n/say {DELIVERY_REPORT}\n/quit\n"),
            true,
        );
        let reported = event_bytes(path);
        assert_eq!(reported.len(), after.len() + 1);
        assert_eq!(&reported[..after.len()], after);
        let message = events(&reported[after.len()..]).pop().unwrap();
        let changes = message["normalized_changes"].as_array().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["op"], "utterance_record");
        assert_eq!(changes[0]["data"]["exact_text"], DELIVERY_REPORT);
        assert_eq!(
            server.request_count(),
            1,
            "literal speech does not call a model"
        );

        cli(path, "play", "/resume\n/step\n/quit\n", true);
        let log = event_bytes(path);
        assert_eq!(&log[..reported.len()], reported);
        let suffix = events(&log[reported.len()..]);
        let world: Vec<_> = suffix
            .iter()
            .filter(|e| !e["normalized_changes"].as_array().unwrap().is_empty())
            .collect();
        assert_eq!(world.len(), 1, "{suffix:?}");
        let change = &world[0]["normalized_changes"][0];
        if accepted {
            assert_eq!(world[0]["actor_ref_or_none"], "npc-a");
            assert_eq!(change["data"]["object"]["value"], "loc-archive");
            assert_eq!(world[0]["visibility_receipts"].as_array().unwrap().len(), 1);
            assert!(
                !world[0]["visibility_receipt_observers"]
                    .as_object()
                    .unwrap()
                    .values()
                    .any(|v| v == "player")
            );
        } else {
            assert_eq!(change["op"], "action_wait");
            assert_eq!(
                change["data"],
                json!({"actor_ref":"npc-a","duration_ms":30000})
            );
        }
        for blank in suffix
            .iter()
            .filter(|event| event["normalized_changes"] == json!([]))
        {
            assert!(
                blank["job_ref"]
                    .as_str()
                    .unwrap()
                    .starts_with("provider-mind-")
            );
        }
        let calls = server.request_count();
        assert_eq!(calls, 2 + suffix.len() - world.len());
        assert_eq!(replay(path)["player_view"]["location_id"], "loc-commons");
        assert_eq!(server.request_count(), calls);
        assert_eq!(event_bytes(&parent), original);
    }
}

#[test]
fn new_location_is_part_of_the_operative_view() {
    let root = Workspace::new();
    let path = root.0.join("location");
    cli(&path, "init", "", false);
    let server = bind(&path, 1, |w| {
        let mut answer = effect(w, "position_changed", "$alcove", "the fold opens");
        let draft = &mut answer["open_proposal"];
        let make = json!({"op":"entity_create","op_key":"fold","local_ref":"$alcove","semantic_kind":"location",
            "label":"Inside the fold","profile_text":"A dry paper ledge.","source_refs":draft["evidence_refs"]});
        draft["changes"].as_array_mut().unwrap().insert(0, make);
        answer["player_choice"]["consequences"] = json!(["fold", "consequence"]);
        answer
    });
    let out = cli(
        &path,
        "play",
        "I step between the pages of the atlas.\n/quit\n",
        true,
    );
    let log = events(&event_bytes(&path));
    let changes = &log.last().unwrap()["normalized_changes"];
    let id = &changes[0]["data"]["entity_id"];
    assert!(id.is_string(), "{out}");
    assert_eq!(changes[1]["data"]["object"]["value"], *id);
    let replay = replay(&path);
    assert_eq!(replay["player_view"]["location_id"], *id);
    assert_eq!(
        replay["player_view"]["witnessed_location_label"],
        "Inside the fold"
    );
    assert_eq!(replay["player_view"]["reachable_location_ids"], json!([]));
    assert_eq!(server.request_count(), 1);
}

#[test]
fn unsupported_or_conflicting_transition_has_no_partial_effect() {
    for invalid in [
        "old",
        "foreign",
        "uncited",
        "fake-law",
        "attempt",
        "extra",
        "double",
        "verify",
        "extra_effect",
        "different_judgment",
    ] {
        let root = Workspace::new();
        let path = root.0.join(invalid);
        cli(&path, "init", "", false);
        let before = event_bytes(&path);
        let server = bind(&path, 1, move |w| {
            let mut answer = effect(w, "ownership_transferred", "npc-a", "whistled paper");
            let draft = &mut answer["open_proposal"];
            let mut change = draft["changes"][0].clone();
            match invalid {
                "old" => change["qualifiers"]["previous"] = json!("fact-1-not-the-record"),
                "foreign" => change["subject_ref"] = json!("archive-key"),
                "uncited" => change["source_refs"] = json!([POSITION]),
                "fake-law" => change["qualifiers"]["world_event"] = json!("invented"),
                "attempt" => draft["reasoning_summary"] = json!("a different attempt: result"),
                "extra" => {
                    draft["reasoning_summary"] = json!(format!(
                        "{} Then I give away the key: done",
                        w.input().unwrap()
                    ))
                }
                "different_judgment" => {
                    draft["reasoning_summary"] = json!(format!(
                        "{}: whistled paper, then take a second voluntary step",
                        w.input().unwrap()
                    ))
                }
                "extra_effect" => {
                    let other = effect(w, "position_changed", "loc-mirror", "whistled paper");
                    draft["changes"]
                        .as_array_mut()
                        .unwrap()
                        .push(other["open_proposal"]["changes"][0].clone());
                    draft["changes"][1]["op_key"] = json!("second");
                    let receipt = draft["changes"][1]["source_refs"][0].clone();
                    draft["evidence_refs"].as_array_mut().unwrap().push(receipt);
                }
                "double" | "verify" => {
                    let mut sibling = change.clone();
                    sibling["op_key"] = json!("other");
                    sibling["object"]["value"] = json!("npc-b");
                    if invalid == "verify" {
                        sibling["predicate"] = json!("identity_verified");
                    }
                    draft["changes"].as_array_mut().unwrap().push(sibling);
                }
                _ => unreachable!(),
            }
            draft["changes"][0] = change;
            if matches!(invalid, "double" | "verify") {
                answer["player_choice"]["consequences"] = json!(["consequence", "other"]);
            }
            answer
        });
        cli(
            &path,
            "play",
            "I whistle the folded note across the desk.\n/quit\n",
            true,
        );
        assert_eq!(event_bytes(&path), before, "{invalid}");
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn contrasting_laws_in_the_two_built_in_packs() {
    use realworld::product_world::{ARCHIVE_WORLD_ID, MOUNTAIN_INN_WORLD_ID};
    let root = Workspace::new();
    let words = "I turn my shadow inside out and step through its lining.";
    let open = "The lining of a reversed shadow connects the lobby directly to the archive.";
    let closed = "An inverted shadow is a reflection: no passage opens.";
    for (pack, id, law) in [
        (ARCHIVE_WORLD_ID, "loc-commons", open),
        (MOUNTAIN_INN_WORLD_ID, "loc-inn", closed),
    ] {
        let parent = root.0.join(pack);
        init_pack(&parent, pack);
        let path = root.0.join(id);
        cli(
            &parent,
            "play",
            &format!("/fork {}\n/quit\n", path.display()),
            false,
        );
        enact(&path, id, &format!("entity:location:{id}"), law);
        let before = event_bytes(&path);
        let server = bind(&path, 1, move |w| {
            assert_eq!(w.input(), Some(words));
            let text = &w.state("effective_local_rules")[0]["text"];
            if text == open {
                effect(
                    w,
                    "position_changed",
                    "loc-archive",
                    "the lining opens directly",
                )
            } else {
                assert_eq!(text, closed);
                withhold("reject")
            }
        });
        cli(&path, "play", &format!("{words}\n/quit\n"), true);
        let view = replay(&path);
        if law == open {
            assert_eq!(view["player_view"]["location_id"], "loc-archive");
            assert_eq!(
                view["player_view"]["reachable_location_ids"],
                json!(["loc-mirror"])
            );
            assert_eq!(view["player_view"]["effective_local_rules"], Value::Null);
        } else {
            assert_eq!(view["player_view"]["location_id"], id);
            assert_eq!(before, event_bytes(&path));
        }
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn independent_key_holder_must_prove_current_custody() {
    for invalid in [false, true] {
        let root = Workspace::new();
        let path = root.0.join("lock");
        cli(&path, "init", "", false);
        let prefix = event_bytes(&path);
        let server = bind(&path, 1, move |w| {
            assert_eq!(w.actor(), "npc-a");
            let mut answer = effect(w, "ownership_transferred", "player", "the key turns");
            let draft = &mut answer["open_proposal"];
            let rule = "lock-key:archive-cabinet:archive-key";
            assert!(w.stable_rule(rule).is_some());
            draft["evidence_refs"]
                .as_array_mut()
                .unwrap()
                .push(json!(rule));
            let refs = draft["evidence_refs"].clone();
            let change = &mut draft["changes"][0];
            change["subject_ref"] = json!("archive-cabinet");
            change["predicate"] = json!("lock_state");
            change["object"] = json!({"kind":"text","value":"unlocked"});
            change["source_refs"] = refs;
            if invalid {
                change["qualifiers"]["previous"] = json!("fact-1-foreign");
            }
            answer
        });
        cli(&path, "play", "/step\n/quit\n", true);
        let suffix = event_bytes(&path);
        assert_eq!(suffix.len(), prefix.len() + usize::from(!invalid));
        if !invalid {
            let log = events(&suffix);
            assert_eq!(
                log.last().unwrap()["normalized_changes"][0]["data"]["object"]["value"],
                "unlocked"
            );
        }
        assert!(
            !replay(&path)["player_view"]
                .to_string()
                .contains("the key turns")
        );
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn recipient_can_use_a_key_without_receiving_the_givers_private_rule() {
    let root = Workspace::new();
    let path = root.0.join("recipient");
    cli(&path, "init", "", false);
    let rule = "lock-key:archive-cabinet:archive-key";
    let server = bind(&path, 3, move |w| {
        if w.task()["task"]["schema"] == "realworld-demo.mind-update/1" {
            return decide(w);
        }
        if w.actor() == "npc-a" {
            assert!(w.stable_rule(rule).is_some());
            return effect(
                w,
                "ownership_transferred",
                "player",
                "a gift for the reader",
            );
        }
        assert_eq!(w.actor(), "player");
        assert!(!w.contains(rule));
        assert!(!w.contains("a gift for the reader"));
        let key = w.state("ordinary_play")["facts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["subject_ref"] == "archive-key")
            .unwrap();
        let witness = key["receipt_id"].as_str().unwrap();
        let mut change = fact(
            "turn",
            witness,
            "archive-cabinet",
            "lock_state",
            "text",
            "unlocked",
        );
        change["qualifiers"] = json!({"previous":key["fact_id"],"cause":"the key fits"});
        let mut answer = proposal(witness, json!([change]));
        answer["player_choice"] = json!({"attempt":w.input(),"consequences":["turn"]});
        answer["open_proposal"]["reasoning_summary"] =
            json!(format!("{}: the key fits", w.input().unwrap()));
        answer
    });
    cli(&path, "play", "/step\n/quit\n", true);
    let before = event_bytes(&path);
    let out = cli(
        &path,
        "play",
        "/resume\nI turn the new key in the cabinet.\n/quit\n",
        true,
    );
    let after = event_bytes(&path);
    assert_eq!(after.len(), before.len() + 1, "{out}");
    let last = events(&after).pop().unwrap();
    assert_eq!(
        last["normalized_changes"][0]["data"]["object"]["value"],
        "unlocked"
    );
    assert!(!last.to_string().contains(rule));
    assert_eq!(replay(&path)["replayed_seq"], super::sequence(&last));
    assert_eq!(server.request_count(), 3);
}

#[test]
fn separately_witnessed_destination_survives_fork_and_later_reentry() {
    let root = Workspace::new();
    let path = root.0.join("origin");
    let branch = root.0.join("branch");
    cli(&path, "init", "", false);
    let server = bind(&path, 2, |w| {
        if w.input() == Some("I unfold the chart.") {
            return proposal(
                POSITION,
                json!([{"op":"entity_create","op_key":"ledge",
                "local_ref":"$ledge","semantic_kind":"location","label":"Under the chart",
                "profile_text":"A sheltered ledge.","source_refs":[POSITION]}]),
            );
        }
        enter_ledge(w)
    });
    cli(
        &path,
        "play",
        "I unfold the chart.\nI enter the ledge.\n/quit\n",
        true,
    );
    let original = replay(&path);
    assert_eq!(
        original["player_view"]["witnessed_location_label"],
        "Under the chart"
    );
    assert_eq!(server.request_count(), 2);
    cli(
        &path,
        "play",
        &format!("/resume\n/fork {}\n/quit\n", branch.display()),
        true,
    );
    let inherited = replay(&branch);
    assert_eq!(
        inherited["player_view"]["witnessed_location_label"],
        "Under the chart"
    );
    let server = bind(&branch, 2, |w| {
        if w.input() == Some("I leave the ledge.") {
            assert_eq!(
                w.state("ordinary_play")["location_label"],
                "Under the chart"
            );
            return effect(w, "position_changed", "loc-commons", "the chart closes");
        }
        enter_ledge(w)
    });
    cli(
        &branch,
        "play",
        "/resume\nI leave the ledge.\n/quit\n",
        true,
    );
    assert_eq!(replay(&branch)["player_view"]["location_id"], "loc-commons");
    cli(
        &branch,
        "play",
        "/resume\nI return to the ledge.\n/quit\n",
        true,
    );
    let after = replay(&branch);
    assert_eq!(
        after["player_view"]["location_id"],
        original["player_view"]["location_id"]
    );
    assert_eq!(
        after["player_view"]["witnessed_location_label"],
        "Under the chart"
    );
    assert_eq!(server.request_count(), 2);
}

fn enter_ledge(w: &Wire) -> Value {
    let (source, entity) = w
        .claims()
        .find(|(_, c)| c["label"] == "Under the chart")
        .unwrap();
    enter_witnessed(w, source, &entity)
}

fn enter_witnessed(w: &Wire, source: &Value, entity: &Value) -> Value {
    let mut answer = effect(
        w,
        "position_changed",
        entity["entity_id"].as_str().unwrap(),
        "the chart opens",
    );
    let draft = &mut answer["open_proposal"];
    draft["evidence_refs"]
        .as_array_mut()
        .unwrap()
        .push(source["payload"]["source_receipt_refs"][0].clone());
    draft["changes"][0]["source_refs"] = draft["evidence_refs"].clone();
    answer
}

const OTHER: &str = "I unfold the second sheet.";
const REVISIT: &str = "I return to Under the chart, the sheltered ledge.";
const UNSURE: &str = "I am not going to Under the chart; is the way open?";
const UNRELATED: &str = "I examine the creases.";

fn retrace(w: &Wire) -> Value {
    assert_eq!(w.actor(), "player");
    let places: Vec<_> = w
        .claims()
        .filter(|(_, c)| c["label"] == "Under the chart")
        .collect();
    assert_eq!(w.state("current_location"), "loc-commons");
    assert_eq!(w.sources().count(), 16);
    if w.input() == Some(UNRELATED) {
        assert!(places.is_empty());
        return withhold("clarify");
    }
    // Both histories get the same attempted return. Only one has evidence.
    if places.is_empty() {
        return withhold("clarify");
    }
    assert_eq!(places.len(), 2);
    assert_ne!(places[0].1["entity_id"], places[1].1["entity_id"]);
    for (source, place) in &places {
        assert_eq!(source["kind"], "scoped_fork_retrieval");
        assert!(
            !w.state("reachable_location_ids")
                .as_array()
                .unwrap()
                .contains(&place["entity_id"])
        );
    }
    if w.input() == Some(UNSURE) {
        return withhold("reject");
    }
    assert_eq!(w.input(), Some(REVISIT));
    let (source, place) = places
        .iter()
        .find(|(_, c)| c["profile_text"] == "A sheltered ledge.")
        .unwrap();
    enter_witnessed(w, source, place)
}

#[test]
fn rediscover_only_witnessed_places_after_displacement_and_cold_return() {
    let root = Workspace::new();
    let origin = root.0.join("origin");
    let sibling = root.0.join("before");
    let later = root.0.join("after");
    cli(&origin, "init", "", false);
    cli(
        &origin,
        "play",
        &format!("/fork {}\n/quit\n", sibling.display()),
        false,
    );
    let server = bind(&origin, 4, |w| match w.input() {
        Some("I enter the ledge.") => enter_ledge(w),
        Some("I leave the ledge.") => {
            effect(w, "position_changed", "loc-commons", "the chart closes")
        }
        Some(line) => {
            let profile = match line {
                "I unfold the chart." => "A sheltered ledge.",
                OTHER => "An exposed quay.",
                _ => panic!("unexpected input"),
            };
            proposal(
                POSITION,
                json!([{"op":"entity_create","op_key":"place","local_ref":"$place",
                "semantic_kind":"location","label":"Under the chart","profile_text":profile,"source_refs":[POSITION]}]),
            )
        }
        None => panic!("unexpected actor"),
    });
    cli(
        &origin,
        "play",
        &format!(
            "/resume\nI unfold the chart.\nI enter the ledge.\nI leave the ledge.\n{OTHER}\n/fork {}\n/quit\n",
            later.display()
        ),
        true,
    );
    assert_eq!(server.request_count(), 4);
    let parent = event_bytes(&origin);
    let history = events(&parent);
    let visit = &history[history.len() - 3]["normalized_changes"][0]["data"]["object"]["value"];
    assert!(visit.is_string());
    assert_eq!(
        visit,
        &history[history.len() - 4]["normalized_changes"][0]["data"]["entity_id"]
    );
    for path in [&sibling, &later] {
        let fixture = bind(path, 3, retrace);
        let waits = "wait 1 ms\n".repeat(18);
        cli(path, "play", &format!("/resume\n{waits}/quit\n"), true);
        let prefix = event_bytes(path);
        assert_eq!(prefix.len(), 18);
        cli(
            path,
            "play",
            &format!("/resume\n{UNRELATED}\n{UNSURE}\n/quit\n"),
            true,
        );
        assert_eq!(event_bytes(path), prefix);
        let output = cli(path, "play", &format!("/resume\n{REVISIT}\n/quit\n"), true);
        let returned = replay(path);
        let after = event_bytes(path);
        assert_eq!(fixture.request_count(), 3);
        if path == &sibling {
            assert_eq!(after, prefix);
            assert_eq!(returned["player_view"]["location_id"], "loc-commons");
        } else {
            assert_eq!(after.len(), prefix.len() + 1, "{output}");
            assert_eq!(after[..prefix.len()], prefix);
            assert_eq!(returned["player_view"]["location_id"], *visit);
            assert_eq!(
                returned["player_view"]["witnessed_location_label"],
                "Under the chart"
            );
            assert_eq!(returned["player_view"]["reachable_location_ids"], json!([]));
        }
    }
    assert_eq!(event_bytes(&origin), parent);
}
