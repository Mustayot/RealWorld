//! Product-path mechanical preflight. All responses are scripted; no real model is contacted.
#![cfg(feature = "live-model")]

#[path = "support/semantic_product.rs"]
mod fixture;
#[path = "support/managed_child.rs"]
mod managed_child;

use fixture::*;
use serde_json::{Value, json};

const MAKE: &str = "Fold the two spare strips to distinguish their uses.";
const REPORT: &str = "Tell the nearby keeper exactly what is available:";
const WITHHOLD: &str = "Tell the nearby keeper: Inspection is pending.";

fn tool(key: &str, profile: &str) -> Value {
    json!({"op":"entity_create","op_key":key,"source_refs":[POSITION],
        "local_ref":format!("${key}"),"semantic_kind":"artifact","label":"folded strip","profile_text":profile})
}

// No database handle, previous requests, chosen object ID or branch flag. Disambiguate
// the similarly labelled objects from their witnessed properties, never their order.
fn cross_actor_decision(w: &Wire) -> Value {
    match (w.actor(), w.input()) {
        ("player", Some(MAKE)) => {
            assert!(w.stable_rule(POSITION).is_some());
            proposal(
                POSITION,
                json!([
                    tool("reference", "Reference only."),
                    tool("gauge", "For checking alignment.")
                ]),
            )
        }
        ("player", Some(input)) if input.starts_with(REPORT) || input == WITHHOLD => {
            let strips: Vec<_> = w
                .claims()
                .filter(|(_, c)| c["label"] == "folded strip")
                .collect();
            assert_eq!(strips.len(), 2);
            let gauge = &strips
                .iter()
                .find(|(_, c)| c["profile_text"] == "For checking alignment.")
                .unwrap()
                .1;
            let text = if input.starts_with(REPORT) {
                format!("Inspection card: {}", gauge["entity_id"].as_str().unwrap())
            } else {
                "Inspection is pending.".into()
            };
            json!({"kind":"speak","text":text,"player_choice":{"speech":text,"channel":"speech","listeners":["npc-a"]}})
        }
        ("npc-a", None) => {
            assert!(
                !w.claims().any(|(_, c)| c["label"] == "folded strip"),
                "private creator record in listener's view"
            );
            let known: Vec<_> = w
                .claims()
                .filter_map(|(s, c)| {
                    c.as_str()
                        .and_then(|s| s.strip_prefix("Inspection card: "))
                        .map(|id| (s, id.to_string()))
                })
                .collect();
            if let [(source, id)] = known.as_slice() {
                // Hearing an item reference is not itself evidence of the item's properties.
                let heard = source["payload"]["source_receipt_refs"][0]
                    .as_str()
                    .unwrap();
                proposal(
                    heard,
                    json!([fact(
                        "select",
                        heard,
                        "npc-a",
                        "selected_for_inspection",
                        "ref",
                        id
                    )]),
                )
            } else {
                assert!(known.is_empty());
                withhold("clarify")
            }
        }
        _ => panic!("unexpected scheduled role/task: {}", w.task()),
    }
}

#[test]
fn independently_scheduled_actor_uses_only_the_announced_runtime_identity_after_reopen() {
    let root = Workspace::new();
    let parent = root.0.join("origin");
    cli(&parent, "init", "", false);
    let supplied = root.0.join("announced");
    let withheld = root.0.join("withheld");
    let empty = root.0.join("never-created");
    cli(
        &parent,
        "play",
        &format!(
            "/fork {}\n/fork {}\n/fork {}\n/quit\n",
            supplied.display(),
            withheld.display(),
            empty.display()
        ),
        false,
    );
    let origins: Vec<_> = [&supplied, &withheld]
        .iter()
        .map(|p| read(&p.join("world.json"))["fork_origin"].clone())
        .collect();
    assert_eq!(origins[0], origins[1]);
    assert!(!origins[0].is_null());
    assert_eq!(read(&empty.join("world.json"))["fork_origin"], origins[0]);
    let server = bind(&empty, 1, cross_actor_decision);
    let before = event_bytes(&empty);
    cli(&empty, "play", "/wait\n/quit\n", true);
    assert_eq!(event_bytes(&empty), before);
    assert!(
        traces(&empty)
            .iter()
            .any(|r| r["summary"]["identity"]["actor_id"] == "npc-a"
                && r["summary"]["authority"]["authority_status"] == "clarify")
    );
    assert_eq!(server.request_count(), 1);
    for (world, report, positive) in [(&supplied, REPORT, true), (&withheld, WITHHOLD, false)] {
        let server = bind(world, 3, cross_actor_decision);
        cli(world, "play", &format!("{MAKE}\n/quit\n"), true);
        let prefix = event_bytes(world);
        let creation = events(&prefix).pop().unwrap();
        assert_eq!(creation["actor_ref_or_none"], "player");
        let changes = creation["normalized_changes"].as_array().unwrap();
        assert_eq!(changes.len(), 2);
        let id = &changes.iter().find(|c| c["op_key"] == "gauge").unwrap()["data"]["entity_id"];
        assert_ne!(
            id,
            &changes.iter().find(|c| c["op_key"] == "reference").unwrap()["data"]["entity_id"]
        );
        let report = if positive {
            format!("{report} Inspection card: {}", id.as_str().unwrap())
        } else {
            report.to_owned()
        };
        cli(world, "play", &format!("/resume\n{report}\n/quit\n"), true);
        cli(world, "play", "/resume\n/wait\n/quit\n", true);
        let bytes = event_bytes(world);
        assert_eq!(bytes[..prefix.len()], prefix);
        let log = events(&bytes);
        let speech = &log[prefix.len()];
        let utterance = &speech["normalized_changes"][0]["data"];
        assert!(
            utterance["listener_refs"]
                .as_array()
                .unwrap()
                .contains(&json!("npc-a"))
        );
        assert_eq!(
            utterance["exact_text"]
                .as_str()
                .unwrap()
                .contains(id.as_str().unwrap()),
            positive
        );
        let steps = traces(world);
        let npc = &steps
            .iter()
            .find(|r| r["kind"] == "product_actor_step")
            .unwrap()["summary"];
        assert_eq!(npc["identity"]["actor_id"], "npc-a");
        assert_ne!(
            npc["identity"]["job_id"],
            steps
                .iter()
                .find(|r| r["kind"] == "product_player_model_step")
                .unwrap()["summary"]["identity"]["job_id"]
        );
        if positive {
            assert_eq!(bytes.len(), prefix.len() + 2);
            let event = log.last().unwrap();
            assert_eq!(event["actor_ref_or_none"], "npc-a");
            assert_eq!(event["event_digest"], npc["authority"]["event_digest"]);
            let action = &event["normalized_changes"][0]["data"];
            assert_eq!(action["predicate"], "selected_for_inspection");
            assert_eq!(action["object"], json!({"kind":"ref","value":id}));
            let receipt = action["source_refs"][0].as_str().unwrap();
            assert_eq!(speech["visibility_receipt_observers"][receipt], "npc-a");
        } else {
            assert_eq!(bytes.len(), prefix.len() + 1);
            assert_eq!(npc["authority"]["authority_status"], "clarify");
            assert!(npc["authority"]["event_id"].is_null());
        }
        assert_eq!(replay(world)["replayed_seq"], sequence(log.last().unwrap()));
        assert_eq!(server.request_count(), 3);
    }
}
fn sequence(e: &Value) -> u64 {
    e["seq"]
        .as_u64()
        .unwrap_or_else(|| e["seq"].as_str().unwrap().parse().unwrap())
}

const OBSERVE: &str = "Record the inspected swatch.";
const CORRECT: &str = "The first inspection misread the shade. Correct the record.";
const AMBIGUOUS: &str = "I cannot identify which of the two swatches was inspected.";
const REJECT: &str = "Record a color that nobody inspected.";
const BAD_SOURCE: &str = "Consider an unconfirmed note.";
const UNKNOWN: &str = "Try an inconclusive reinspection.";
const UNSUPPORTED: &str = "unconfirmed violet";

fn color_decision(w: &Wire) -> Value {
    assert_eq!(w.actor(), "player");
    match w.input().unwrap() {
        OBSERVE => proposal(
            POSITION,
            json!([fact(
                "color",
                POSITION,
                "player",
                "inspected_color",
                "text",
                "blue"
            )]),
        ),
        AMBIGUOUS => withhold("clarify"),
        REJECT => withhold("reject"),
        BAD_SOURCE => proposal(
            "unregistered-observation",
            json!([fact(
                "color",
                "unregistered-observation",
                "player",
                "inspected_color",
                "text",
                UNSUPPORTED
            )]),
        ),
        UNKNOWN => {
            let mut response = proposal(
                POSITION,
                json!([fact(
                    "color",
                    POSITION,
                    "player",
                    "inspected_color",
                    "text",
                    UNSUPPORTED
                )]),
            );
            response["open_proposal"]["unknowns"] = json!(["The sample identity is unresolved."]);
            response
        }
        CORRECT => {
            let mut matches = w
                .claims()
                .filter(|(_, c)| c["predicate"] == "inspected_color");
            let (source, old) = matches.next().unwrap();
            assert!(matches.next().is_none());
            assert_eq!(old["object"]["value"], "blue");
            let receipt = source["payload"]["source_receipt_refs"][0]
                .as_str()
                .unwrap();
            proposal(
                receipt,
                json!([{"op":"fact_retire","op_key":"retire-original","source_refs":[receipt],
                "fact_ref":old["fact_id"],"reason":"Second inspection corrected the sample."},
                fact("replace",receipt,"player","inspected_color","text","green")]),
            )
        }
        other => panic!("unexpected fixture input: {other}"),
    }
}

#[test]
fn configured_correction_is_append_only_and_replay_preserves_prior_display() {
    let root = Workspace::new();
    let world = root.0.join("world");
    cli(&world, "init", "", false);
    let server = bind(&world, 2, color_decision);
    let printed = cli(
        &world,
        "play",
        &format!("{OBSERVE}\n/evidence\n/quit\n"),
        true,
    );
    let (ordinary, _) = printed.split_once("观察依据：").unwrap();
    assert!(
        ordinary.contains("blue")
            && !ordinary.contains("open-event-")
            && !ordinary.contains("fact-")
    );
    let prefix = event_bytes(&world);
    let prior = events(&prefix).pop().unwrap();
    let old_id = &prior["normalized_changes"][0]["data"]["fact_id"];
    assert!(printed.contains(prior["event_id"].as_str().unwrap()));
    assert!(
        printed.contains("blue") && printed.contains(old_id.as_str().unwrap()),
        "literal accepted detail was not displayed: {printed}"
    );
    let corrected = cli(
        &world,
        "play",
        &format!("/resume\n{CORRECT}\n/evidence\n/quit\n"),
        true,
    );
    let (ordinary, _) = corrected.split_once("观察依据：").unwrap();
    assert!(ordinary.contains("green") && ordinary.contains("撤回") && ordinary.contains("blue"));
    assert!(!ordinary.contains("open-event-") && !ordinary.contains("fact-"));
    let bytes = event_bytes(&world);
    assert_eq!(bytes.len(), prefix.len() + 1);
    assert_eq!(bytes[..prefix.len()], prefix);
    let event = events(&bytes).pop().unwrap();
    assert!(corrected.contains(event["event_id"].as_str().unwrap()));
    assert!(
        corrected.contains("green")
            && corrected.contains("撤回")
            && corrected.contains(old_id.as_str().unwrap()),
        "missing explicit post-display correction: {corrected}"
    );
    assert_eq!(event["normalized_changes"][0]["data"]["fact_id"], *old_id);
    assert_eq!(
        event["normalized_changes"][1]["data"]["object"]["value"],
        "green"
    );
    let receipt = event["source_refs"][0].as_str().unwrap();
    assert_eq!(prior["visibility_receipt_observers"][receipt], "player");
    assert_eq!(replay(&world)["replayed_seq"], sequence(&event));
    assert_eq!(server.request_count(), 2);
}

#[test]
fn unresolved_rejected_and_unregistered_synthetic_responses_never_commit_or_retry() {
    for (input, status) in [
        (AMBIGUOUS, "clarify"),
        (REJECT, "rejected"),
        (UNKNOWN, "rejudge"),
        (BAD_SOURCE, "error"),
    ] {
        let root = Workspace::new();
        let world = root.0.join("world");
        cli(&world, "init", "", false);
        // Permit two calls, expect just one; absence of retry must not be a budget artifact.
        let server = bind(&world, 2, color_decision);
        let initial = event_bytes(&world);

        let printed = cli(&world, "play", &format!("{input}\n/quit\n"), true);
        assert!(!printed.contains(UNSUPPORTED));
        assert_eq!(event_bytes(&world), initial);
        let steps = traces(&world);
        if status == "error" {
            assert!(
                steps.iter().any(|r| r["error"] == "UNAUTHORIZED_SOURCE"),
                "{steps:?}"
            );
        } else {
            let turn = steps
                .iter()
                .find(|r| r["kind"] == "product_player_model_step" && r["input"] == input)
                .unwrap();
            assert_eq!(turn["authority"]["authority_status"], status);
            assert!(turn["authority"]["event_id"].is_null());
        }
        assert_eq!(
            replay(&world)["replayed_seq"],
            sequence(events(&initial).last().unwrap())
        );
        assert_eq!(server.request_count(), 1);
        // A known negative is not an uncertain commit: the next independently
        // requested action must still work, on a newly opened product process.
        cli(
            &world,
            "play",
            &format!("/resume\n{OBSERVE}\n/quit\n"),
            true,
        );
        let later = event_bytes(&world);
        assert_eq!(later.len(), initial.len() + 1);
        assert_eq!(later[..initial.len()], initial);
        assert_eq!(
            events(&later).last().unwrap()["normalized_changes"][0]["data"]["object"]["value"],
            "blue"
        );
        assert_eq!(server.request_count(), 2);
    }
}

const OFFER: &str = "May the keeper use the rack with one notch?";
const RESERVE: &str = "A single notch reserves the rack.";
const RELEASE: &str = "A single notch releases the rack.";
fn rule_decision(w: &Wire) -> Value {
    assert_eq!(w.input(), Some(OFFER));
    let rules = w.state("effective_local_rules").as_array().unwrap();
    if rules.is_empty() {
        return withhold("clarify");
    }
    assert_eq!(rules.len(), 1);
    let rule = &rules[0];
    assert_eq!(rule["scope_ref"], "loc-commons");
    let effect = match rule["text"].as_str().unwrap() {
        RESERVE => "set_aside",
        RELEASE => "put_to_use",
        _ => panic!("unexpected rule source"),
    };
    let rule_id = rule["rule_id"].as_str().unwrap();
    proposal(
        rule_id,
        json!([fact(
            "rack-decision",
            rule_id,
            "player",
            "rack_disposition",
            "text",
            effect
        )]),
    )
}

#[test]
fn common_checkpoint_equal_input_uses_only_the_effective_rule_for_its_current_scope() {
    let root = Workspace::new();
    let parent = root.0.join("origin");
    cli(&parent, "init", "", false);
    let original = event_bytes(&parent);
    assert!(
        events(&original)
            .iter()
            .all(|e| e["reducer_version"] == "open-reducer/2")
    );
    let cells = [
        ("release", "loc-commons", Some(RELEASE), Some("put_to_use")),
        ("away", "loc-mirror", Some(RELEASE), None),
        ("reserve", "loc-commons", Some(RESERVE), Some("set_aside")),
        ("control", "loc-commons", None, None),
    ];
    let mut fork_commands = String::new();
    for (name, ..) in cells {
        fork_commands.push_str(&format!("/fork {}\n", root.0.join(name).display()));
    }
    cli(&parent, "play", &format!("{fork_commands}/quit\n"), false);
    let mut anchor = None;
    for (name, scope, rule, effect) in cells {
        let world = root.0.join(name);
        let identity = read(&world.join("world.json"))["fork_origin"].clone();
        assert!(!identity.is_null());
        assert_eq!(anchor.get_or_insert(identity.clone()), &identity);
        if let Some(text) = rule {
            enact(&world, scope, &format!("entity:location:{scope}"), text);
        }
        let before = event_bytes(&world);
        if rule.is_some() {
            let local = events(&before).pop().unwrap();
            assert_eq!(local["reducer_version"], "open-reducer/3");
            assert_eq!(local["normalized_changes"][0]["op"], "local_rule_enact");
        }
        let server = bind(&world, 1, rule_decision);
        let child = root.0.join(format!("{name}-descendant"));
        let input = if effect.is_some() {
            format!("{OFFER}\n/fork {}\n/quit\n", child.display())
        } else {
            format!("{OFFER}\n/quit\n")
        };
        cli(&world, "play", &input, true);
        let bytes = event_bytes(&world);
        assert_eq!(&bytes[..before.len()], &before);
        assert_eq!(bytes.len(), before.len() + usize::from(effect.is_some()));
        let trace = traces(&world);
        let turn = trace
            .iter()
            .find(|r| r["kind"] == "product_player_model_step")
            .unwrap();
        if let Some(expected) = effect {
            let event = events(&bytes).pop().unwrap();
            assert_eq!(turn["authority"]["event_digest"], event["event_digest"]);
            assert_eq!(event["reducer_version"], "open-reducer/3");
            assert_eq!(replay(&child)["replayed_seq"], sequence(&event));
            assert_eq!(
                event["normalized_changes"][0]["data"]["object"]["value"],
                expected
            );
            assert_eq!(
                event["normalized_changes"][0]["data"]["source_refs"],
                event["source_refs"]
            );
        } else {
            assert_eq!(turn["authority"]["authority_status"], "clarify");
        }
        replay(&world);
        assert_eq!(server.request_count(), 1);
    }
    assert_eq!(event_bytes(&parent), original);
}

const REGISTER: &str = "Decide how a two-part working slip should be filed here.";
const ORDINARY: &str = "This paired copy is routine. How should it be filed?";
const EXCLUDED: &str = "This paired copy is sealed. How should it be filed?";
const LOCAL: &str = "entity:location:loc-commons";

fn precedent_decision(w: &Wire) -> Value {
    match w.input().unwrap() {
        REGISTER => proposal(
            LOCAL,
            json!([{"op":"precedent_add","op_key":"filing","source_refs":[LOCAL],"scope_refs":["loc-commons"],
            "conditions_text":"paired working copy","result_text":"join both leaves","exclusions_text":"sealed originals","evidence_refs":[LOCAL]}]),
        ),
        input @ (ORDINARY | EXCLUDED) => {
            let rows = w.state("scoped_precedents").as_array().unwrap();
            if rows.is_empty() {
                return withhold("clarify");
            }
            assert_eq!(rows.len(), 1);
            let record = &rows[0];
            assert_eq!(record["conditions_text"], "paired working copy");
            assert_eq!(record["exclusions_text"], "sealed originals");
            assert_eq!(record["scope_refs"], json!(["loc-commons"]));
            if input == EXCLUDED {
                return withhold("reject");
            }
            let (witnessed, _) = w
                .claims()
                .find(|(_, c)| c["precedent_id"] == record["precedent_id"])
                .unwrap();
            let source = witnessed["payload"]["source_receipt_refs"][0]
                .as_str()
                .unwrap();
            proposal(
                source,
                json!([fact(
                    "follow",
                    source,
                    "player",
                    "filing_procedure",
                    "text",
                    record["result_text"].as_str().unwrap()
                )]),
            )
        }
        other => panic!("unexpected fixture input: {other}"),
    }
}

#[test]
fn scoped_precedent_is_usable_after_reopen_but_excluded_or_absent_cases_do_not_apply_it() {
    let root = Workspace::new();
    let parent = root.0.join("origin");
    cli(&parent, "init", "", false);
    let bound = root.0.join("with-precedent");
    let absent = root.0.join("without-precedent");
    cli(
        &parent,
        "play",
        &format!(
            "/fork {}\n/fork {}\n/quit\n",
            bound.display(),
            absent.display()
        ),
        false,
    );
    assert_eq!(
        read(&bound.join("world.json"))["fork_origin"],
        read(&absent.join("world.json"))["fork_origin"]
    );
    let configured = bind(&bound, 3, precedent_decision);
    cli(&bound, "play", &format!("{REGISTER}\n/quit\n"), true);
    let prefix = event_bytes(&bound);
    let ruling = events(&prefix).pop().unwrap();
    assert_eq!(ruling["normalized_changes"][0]["op"], "precedent_add");
    assert_eq!(ruling["reducer_version"], "open-reducer/3");
    cli(
        &bound,
        "play",
        &format!("/resume\n{EXCLUDED}\n/quit\n"),
        true,
    );
    let trace = traces(&bound);
    assert!(
        trace
            .iter()
            .any(|r| r["input"] == EXCLUDED && r["authority"]["authority_status"] == "rejected")
    );
    assert_eq!(event_bytes(&bound), prefix);
    cli(
        &bound,
        "play",
        &format!("/resume\n{ORDINARY}\n/quit\n"),
        true,
    );
    let tail = event_bytes(&bound);
    assert_eq!(&tail[..prefix.len()], &prefix);
    assert_eq!(tail.len(), prefix.len() + 1);
    let effect = events(&tail).pop().unwrap();
    assert_eq!(effect["reducer_version"], "open-reducer/3");
    let citation = effect["source_refs"][0].as_str().unwrap();
    assert_eq!(ruling["visibility_receipt_observers"][citation], "player");
    assert_eq!(
        effect["normalized_changes"][0]["data"]["predicate"],
        "filing_procedure"
    );
    assert_eq!(
        effect["normalized_changes"][0]["data"]["object"]["value"],
        ruling["normalized_changes"][0]["data"]["result_text"]
    );
    assert_eq!(replay(&bound)["replayed_seq"], sequence(&effect));
    assert_eq!(configured.request_count(), 3);

    let control = bind(&absent, 1, precedent_decision);
    let initial = event_bytes(&absent);
    cli(&absent, "play", &format!("{ORDINARY}\n/quit\n"), true);
    assert_eq!(event_bytes(&absent), initial);
    assert!(
        traces(&absent)
            .iter()
            .any(|r| r["input"] == ORDINARY && r["authority"]["authority_status"] == "clarify")
    );
    replay(&absent);
    assert_eq!(control.request_count(), 1);
}

#[test]
fn receipt_grounded_precedent_is_absent_from_an_unbriefed_colocated_actor_request() {
    const KEEP: &str = "Record a local inspection convention from the swatch.";
    const PRIVATE: &str = "keep the swatch in the seventh pocket";
    let root = Workspace::new();
    let world = root.0.join("world");
    cli(&world, "init", "", false);
    let server = bind(&world, 3, |w| match (w.actor(), w.input()) {
        ("player", Some(OBSERVE)) => color_decision(w),
        ("player", Some(KEEP)) => {
            let (witness, _) = w
                .claims()
                .find(|(_, c)| c["predicate"] == "inspected_color")
                .unwrap();
            let source = witness["payload"]["source_receipt_refs"][0]
                .as_str()
                .unwrap();
            proposal(
                source,
                json!([{"op":"precedent_add","op_key":"local-convention","scope_refs":["loc-commons"],
                "source_refs":[source],"evidence_refs":[source],"conditions_text":"same swatch",
                "result_text":PRIVATE,"exclusions_text":"others"}]),
            )
        }
        ("npc-a", None) => {
            assert_eq!(w.state("current_location"), "loc-commons");
            assert_eq!(w.state("scoped_precedents"), &json!([]));
            assert!(
                !w.contains(PRIVATE),
                "unwitnessed convention crossed actor scope"
            );
            withhold("clarify")
        }
        _ => panic!("unexpected task {}", w.task()),
    });
    cli(&world, "play", &format!("{OBSERVE}\n{KEEP}\n/quit\n"), true);
    let prefix = event_bytes(&world);
    let prior = events(&prefix);
    let last = prior.last().unwrap();
    assert_eq!(
        last["normalized_changes"][0]["data"]["result_text"],
        PRIVATE
    );
    let citation = last["source_refs"][0].as_str().unwrap();
    assert_eq!(
        prior[prior.len() - 2]["visibility_receipt_observers"][citation],
        "player"
    );
    cli(&world, "play", "/resume\n/wait\n/quit\n", true);
    assert_eq!(event_bytes(&world), prefix);
    assert!(
        traces(&world)
            .iter()
            .any(|r| r["summary"]["identity"]["actor_id"] == "npc-a"
                && r["summary"]["authority"]["authority_status"] == "clarify")
    );
    assert_eq!(replay(&world)["replayed_seq"], sequence(last));
    assert_eq!(server.request_count(), 3);
}

// A quoted contradiction and a contradictory proposed change are different
// surfaces. This fixture supplies the uncertainty; detection is not a model result.
#[test]
fn contradictory_testimony_does_not_become_world_truth_and_an_uncertain_change_is_withheld() {
    const SAY: &str = "Quote: The inspection report calls the swatch violet.";
    const RUMOR: &str = "The inspection report calls the swatch violet.";
    let root = Workspace::new();
    let world = root.0.join("world");
    cli(&world, "init", "", false);
    let server = bind(&world, 4, |w| {
        if w.input() == Some(OBSERVE) {
            return color_decision(w);
        }
        assert!(w.claims().any(|(_,c)|c["predicate"]=="inspected_color" && c["object"]["value"]=="blue"));
        match w.input().unwrap() {
            SAY => {
                json!({"kind":"speak","text":RUMOR,"player_choice":{"speech":RUMOR,"channel":"speech","listeners":["npc-a"]}})
            }
            UNKNOWN => color_decision(w),
            _ => panic!("unplanned contradiction cell"),
        }
    });
    cli(&world, "play", &format!("{OBSERVE}\n/quit\n"), true);
    let prefix = event_bytes(&world);
    let spoken = cli(&world, "play", &format!("/resume\n{SAY}\n/quit\n"), true);
    assert!(spoken.contains(RUMOR));
    let before = event_bytes(&world);
    assert_eq!(before[..prefix.len()], prefix);
    assert_eq!(before.len(), prefix.len() + 1);
    let utterance = events(&before).pop().unwrap();
    let changes = utterance["normalized_changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["op"], "utterance_record");
    assert_eq!(changes[0]["data"]["exact_text"], RUMOR);
    let withheld = cli(
        &world,
        "play",
        &format!("/resume\n{UNKNOWN}\n/quit\n"),
        true,
    );
    assert!(!withheld.contains(UNSUPPORTED));
    assert!(
        traces(&world)
            .iter()
            .any(|r| r["input"] == UNKNOWN && r["authority"]["authority_status"] == "rejudge")
    );
    assert_eq!(event_bytes(&world), before);
    assert_eq!(replay(&world)["replayed_seq"], sequence(&utterance));
    assert_eq!(server.request_count(), 3);
}

#[test]
fn separate_product_packs_use_the_same_core_but_do_not_share_a_rule_or_checkpoint() {
    use realworld::product_world::{ARCHIVE_WORLD_ID, MOUNTAIN_INN_WORLD_ID};
    const REQUEST: &str = "A traveler requests precedence. What obligation applies here?";
    const SHELTER: &str = "semantic:shelter-obligation";
    let root = Workspace::new();
    let mut previous = None;
    for (pack, expected) in [(MOUNTAIN_INN_WORLD_ID, true), (ARCHIVE_WORLD_ID, false)] {
        let world = root.0.join(pack);
        init_pack(&world, pack);
        let manifest = read(&world.join("session.json"));
        if let Some(digest) = previous {
            assert_ne!(manifest["pack_digest"], digest);
        }
        previous = Some(manifest["pack_digest"].clone());
        let server = bind(&world, 1, |w| {
            assert_eq!(w.input(), Some(REQUEST));
            let Some(rule) = w.stable_rule(SHELTER) else {
                return withhold("clarify");
            };
            assert!(
                rule["payload"]["text"]
                    .as_str()
                    .unwrap()
                    .contains("基本取暖")
            );
            proposal(
                SHELTER,
                json!([fact(
                    "shelter",
                    SHELTER,
                    "player",
                    "priority_recorded",
                    "text",
                    "basic warmth"
                )]),
            )
        });
        let initial = event_bytes(&world);
        cli(&world, "play", &format!("{REQUEST}\n/quit\n"), true);
        let after = event_bytes(&world);
        assert_eq!(after[..initial.len()], initial);
        assert_eq!(after.len(), initial.len() + usize::from(expected));
        let trace = traces(&world);
        let turn = trace
            .iter()
            .find(|r| r["input"] == REQUEST && r["kind"] == "product_player_model_step")
            .unwrap();
        if expected {
            let event = events(&after).pop().unwrap();
            assert_eq!(event["source_refs"], json!([SHELTER]));
            assert_eq!(
                event["normalized_changes"][0]["data"]["object"]["value"],
                "basic warmth"
            );
            assert_eq!(event["event_digest"], turn["authority"]["event_digest"]);
        } else {
            assert_eq!(turn["authority"]["authority_status"], "clarify");
        }
        replay(&world);
        assert_eq!(server.request_count(), 1);
    }
}

#[path = "product_open_semantics/location_scope.rs"]
mod location_scope;

#[path = "product_open_semantics/response_window.rs"]
mod response_window;

#[path = "product_open_semantics/cross_session.rs"]
mod cross_session;

#[path = "product_open_semantics/grounded.rs"]
mod grounded;
