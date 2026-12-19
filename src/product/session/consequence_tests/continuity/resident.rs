//! An ordinary resident uses a tool they found earlier in this same life.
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
