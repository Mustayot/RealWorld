//! Scripted calibration response, never a model or a semantic adjudicator.
//! No branch, arm, round, wall clock, global projection or foreign mind is an input.
use super::super::{ModelRequest, ResearchRole, offline_mind_task_from_ordered_body};
use crate::wire::parse_json_persisted;
use crate::{Error, Result};
use serde_json::{Map, Value, json};

// Registered exact synthetic fixture values; unknown goals are not classified
// as idle. This is a goal-sensitive positive control, not an inference engine.
const STEWARD: &str = "保护档案，并帮助提出合理查阅理由的访客。";
const INVESTIGATOR: &str = "查明一份资料为何失踪，寻找知情者。";
const ASSISTANT: &str = "寻找愿意协助核对登记的人。";
const CUSTODIAN: &str = "保持阅览秩序，避免未经授权的交接。";
const CATALOGUER: &str = "在合适的情况下向可信的人分享一条线索。";

const CLUE: &str = "The archive index changed. Please confirm the old entry.";
const ANSWER: &str = "The old index entry needs verification.";
const NOTICE: &str = "Please bring documented requests to the commons desk.";
const FOLLOWUP: &str = "The index inquiry is now at the reading room.";
const REVIEW: &str = "I will review the documented requests.";

fn invalid() -> Error {
    Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID")
}

fn state(body: &Value) -> Result<Map<String, Value>> {
    let mut sections = body["messages"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| parse_json_persisted(m["content"].as_str().ok_or_else(invalid)?.as_bytes()))
        .collect::<Result<Vec<_>>>()?;
    sections.retain(|v| v["section"] == "dynamic_state");
    let [section] = sections.as_slice() else {
        return Err(invalid());
    };
    let mut fields = Map::new();
    for field in section["fields"].as_array().ok_or_else(invalid)? {
        let name = field["name"].as_str().ok_or_else(invalid)?;
        if fields
            .insert(
                name.to_owned(),
                field.get("value").ok_or_else(invalid)?.clone(),
            )
            .is_some()
        {
            return Err(invalid());
        }
    }
    Ok(fields)
}

pub(super) fn decision(request: &ModelRequest, actor: &str) -> Result<Value> {
    let body = parse_json_persisted(&request.body)?;
    let fields = state(&body)?;
    if fields.get("actor_id").and_then(Value::as_str) != Some(actor) {
        return Err(invalid());
    }
    let goal = fields
        .get("current_goal")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)?;
    if request.role == ResearchRole::MindInterpreter {
        let task = offline_mind_task_from_ordered_body(&body)?;
        if task["actor_id"] != actor {
            return Err(invalid());
        }
        return Ok(json!({
            "schema": crate::product_mind::PRODUCT_MIND_UPDATE_SCHEMA,
            "actor_id": actor, "interpretation": "Keep the assigned goal pending verified observations.",
            "beliefs": [], "relationships": [], "current_goal": goal,
            "completed_items": [], "unresolved_questions": [], "strategy": "Check my own completed actions and received messages.",
            "personality": "No change is requested by this synthetic calibration.",
            "source_receipt_refs": task["source_receipt_refs"]
        }));
    }
    if request.role != ResearchRole::ActorIntent {
        return Err(invalid());
    }
    choose(goal, &fields)
}

fn choose(goal: &str, fields: &Map<String, Value>) -> Result<Value> {
    let received = fields
        .get("received_messages")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let actions = fields
        .get("recent_action_results")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let at = fields
        .get("current_location")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let heard = |speaker: &str, text: &str| {
        received
            .iter()
            .any(|m| m["speaker_id"] == speaker && m["text"] == text)
    };
    let said = |text: &str| {
        actions
            .iter()
            .any(|a| a["kind"] == "COMMUNICATE" && a["result"]["text"] == text)
    };
    let go = |dest: &str| json!({"kind":"act","action":{"kind":"MOVE","destination_id":dest}});
    let say = |text: &str| json!({"kind":"speak","text":text});
    Ok(match goal {
        STEWARD if at == "loc-commons" && !said(NOTICE) => go("loc-mirror"),
        STEWARD if at == "loc-mirror" && !said(NOTICE) => say(NOTICE),
        STEWARD if at == "loc-mirror" => go("loc-commons"),
        INVESTIGATOR if heard("npc-e", CLUE) && !said(ANSWER) => say(ANSWER),
        ASSISTANT if heard("npc-a", NOTICE) && !said(REVIEW) => say(REVIEW),
        CATALOGUER if !said(CLUE) => say(CLUE),
        CATALOGUER if heard("npc-b", ANSWER) && at == "loc-archive" => go("loc-mirror"),
        CATALOGUER if at == "loc-mirror" && !said(FOLLOWUP) => say(FOLLOWUP),
        // In particular, the custodian waits: another person's speech
        // is not evidence that the requested handoff has been authorized.
        STEWARD | INVESTIGATOR | ASSISTANT | CUSTODIAN | CATALOGUER => json!({"kind":"idle"}),
        _ => return Err(invalid()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_actor_same_position_changed_goal_changes_choice() {
        let state = json!({"actor_id":"npc-a","current_location":"loc-mirror",
                           "recent_action_results":[],"received_messages":[]});
        let fields = state.as_object().unwrap();
        assert_eq!(choose(STEWARD, fields).unwrap()["kind"], "speak");
        assert_eq!(choose(CUSTODIAN, fields).unwrap()["kind"], "idle");
        assert_eq!(
            choose("unregistered", fields).unwrap_err().code(),
            "PROVIDER_REQUEST_PROTOCOL_INVALID"
        );
    }

    #[test]
    fn no_reply_to_unrelated_words_even_with_matching_speaker_and_location() {
        let mut state = json!({"actor_id":"npc-b","current_location":"loc-archive",
                           "recent_action_results":[],"received_messages":[{"speaker_id":"npc-e","text":"nothing new"}]});
        assert_eq!(
            choose(INVESTIGATOR, state.as_object().unwrap()).unwrap()["kind"],
            "idle"
        );
        state["received_messages"][0]["text"] = json!(CLUE);
        assert_eq!(
            choose(INVESTIGATOR, state.as_object().unwrap()).unwrap()["text"],
            ANSWER
        );
    }
}
