//! A current conversation can recall the resident’s own earlier discoveries.
use super::*;

const NAME: &str = "brass divider";
const DETAIL: &str = "Its left point has a square notch.";
const ASK: &str = "Could we mark the ferry chart with the brass divider?";

fn mark_chart(request: &ModelRequest, normal: Value) -> Result<Value> {
    if request.role != ResearchRole::ActorIntent {
        return Ok(normal);
    }
    let body = parse_json_persisted(&request.body)?;
    let (state, _) = offline::ordered_input(&body)?;
    assert_eq!(state["actor_id"], "kit");
    assert_eq!(
        state["historical_receipt_ids"].as_array().unwrap().len(),
        16
    );
    assert!(
        state["received_messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == ASK)
    );
    for row in recall::history(&body) {
        let p = &row["payload"];
        for claim in p["permitted_payload"]["claims"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(tool) = claim
                .as_str()
                .and_then(|s| serde_json::from_str::<crate::OpenEntity>(s).ok())
            else {
                continue;
            };
            if tool.label == NAME && tool.profile_text == DETAIL {
                assert_eq!(p["owner"], "kit");
                let id = &p["source_receipt_refs"][0];
                assert!(
                    state["historical_receipt_ids"]
                        .as_array()
                        .unwrap()
                        .contains(id)
                );
                return Ok(json!({"kind":"open_proposal","open_proposal":{
                    "disposition":"propose","reasoning_summary":"Use the notched point to mark the chart.",
                    "evidence_refs":[id],"unknowns":[],"changes":[{"op":"fact_assert","op_key":"mark",
                    "subject_ref":"kit","predicate":"marked_chart_with","object":{"kind":"ref","value":tool.entity_id},
                    "source_refs":[id],"qualifiers":{}}]}}));
            }
        }
    }
    Ok(json!({"kind":"idle"}))
}

#[test]
fn a_resident_can_use_an_old_personal_discovery_named_in_conversation() {
    let (root, mut s) = role_tests::life("liv");
    let at = "entity:location:pier";
    next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":"Kit notices a tool.","evidence_refs":[at],
        "unknowns":[],"changes":[{"op":"entity_create","op_key":"find","local_ref":"$tool",
        "semantic_kind":"artifact","label":NAME,"profile_text":DETAIL,"source_refs":[at]}]}}));
    s.run_decisions(Some("kit")).unwrap();
    let initial = s.runtime.projection().unwrap();
    let tool = initial
        .entities
        .values()
        .find(|e| e.profile_text == DETAIL)
        .unwrap();
    let receipt = initial
        .knowledge_receipts
        .keys()
        .find(|r| initial.witnesses_entity(r, "kit", &tool.entity_id))
        .unwrap();
    role_tests::act_as(&mut s, "kit", Action::wait(1));
    for n in 0..20 {
        s.player_speech(&format!("The ferry notice now lists sailing {n}."))
            .unwrap();
    }
    let (uncued, _) = s.npc_material("kit").unwrap();
    assert!(!uncued.view.historical_receipt_ids.contains(receipt));
    s.player_speech(ASK).unwrap();
    s.quit().unwrap();
    drop(s);
    let mut cold = ProductSession::open(&root, None).unwrap();
    cold.handle_line("/resume");
    let step = cold.cursor.next_step;
    POLICY.set(Some(mark_chart));
    let result = cold.run_decisions(Some("kit")).unwrap();
    POLICY.set(None);
    let wire = role_tests::wire(&root, step, "kit");
    let (state, _) = offline::ordered_input(&wire).unwrap();
    assert!(
        state["historical_receipt_ids"]
            .as_array()
            .unwrap()
            .contains(&json!(receipt)),
        "named tool missing from Kit's ordinary ActorIntent"
    );
    assert_eq!(
        result["actor_outcomes"][0]["decision"]["kind"], "open_proposal",
        "{result}"
    );
    let after = cold.runtime.projection().unwrap();
    assert!(after.current_facts.values().any(|f| !f.retired
        && f.subject_ref == "kit"
        && f.predicate == "marked_chart_with"
        && f.object.value == tool.entity_id));
    cold.quit().unwrap();
    drop(cold);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    let again = ProductSession::open(&root, None).unwrap();
    assert_eq!(again.runtime.projection().unwrap(), after);
    drop(again);
    fs::remove_dir_all(root).unwrap();
}

const YARD: &str = "Dye Yard";
const YARD_DETAIL: &str = "A blue stone stands beside the path.";

fn relay_remembered_place(request: &ModelRequest, normal: Value) -> Result<Value> {
    if request.role != ResearchRole::ActorIntent {
        return Ok(normal);
    }
    let wire = parse_json_persisted(&request.body)?;
    for row in recall::history(&wire) {
        let p = &row["payload"];
        for claim in p["permitted_payload"]["claims"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(place) = claim
                .as_str()
                .and_then(|s| serde_json::from_str::<crate::OpenEntity>(s).ok())
                && place.semantic_kind == "location"
                && place.label == YARD
            {
                assert_eq!(p["owner"], "kit");
                return Ok(json!({"kind":"speak","text":place.profile_text}));
            }
        }
    }
    Ok(json!({"kind":"idle"}))
}

#[test]
fn a_resident_can_answer_about_a_witnessed_place_on_cold_return() {
    let (root, mut s) = role_tests::life("liv");
    let at = "entity:location:pier";
    next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":"Kit notices a yard.","evidence_refs":[at],
        "unknowns":[],"changes":[{"op":"entity_create","op_key":"yard","local_ref":"$yard",
        "semantic_kind":"location","label":YARD,"profile_text":YARD_DETAIL,"source_refs":[at]}]}}));
    s.run_decisions(Some("kit")).unwrap();
    let initial = s.runtime.projection().unwrap();
    let yard = initial.entities.values().find(|e| e.label == YARD).unwrap();
    let receipt = initial
        .knowledge_receipts
        .keys()
        .find(|id| initial.witnesses_entity(id, "kit", &yard.entity_id))
        .unwrap();
    role_tests::act_as(&mut s, "kit", Action::wait(1));
    for n in 0..20 {
        s.player_speech(&format!("The quay notice is now revision {n}."))
            .unwrap();
    }
    let (uncued, _) = s.npc_material("kit").unwrap();
    assert!(!uncued.view.historical_receipt_ids.contains(receipt));
    s.handle_line("/say What do you remember about the Dye Yard?");
    s.quit().unwrap();
    drop(s);
    let mut cold = ProductSession::open(&root, None).unwrap();
    cold.handle_line("/resume");
    assert!(!cold.handle_line("/look").contains(YARD_DETAIL));
    for actor in ["noor", "kit"] {
        let (material, _) = cold.npc_material(actor).unwrap();
        let routes = material.view.reachable_location_ids;
        assert!(!routes.contains(&yard.entity_id));
        let step = cold.cursor.next_step;
        POLICY.set(Some(relay_remembered_place));
        let outcome = cold.run_decisions(Some(actor)).unwrap();
        POLICY.set(None);
        let wire = role_tests::wire(&root, step, actor);
        let (fields, _) = offline::ordered_input(&wire).unwrap();
        let ids = fields["historical_receipt_ids"].as_array().unwrap();
        assert_eq!(ids.len(), 16);
        assert_eq!(ids.contains(&json!(receipt)), actor == "kit");
        let expected = if actor == "kit" { "speak" } else { "idle" };
        assert_eq!(outcome["actor_outcomes"][0]["decision"]["kind"], expected);
    }
    assert!(cold.handle_line("/look").contains(YARD_DETAIL));
    let after = cold.runtime.projection().unwrap();
    cold.quit().unwrap();
    drop(cold);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    let again = ProductSession::open(&root, None).unwrap();
    assert_eq!(again.runtime.projection().unwrap(), after);
    drop(again);
    fs::remove_dir_all(root).unwrap();
}
