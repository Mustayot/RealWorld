//! Synthetic response policy. Never infer facts from prose or consult a pack by name.
use crate::product_mind::PRODUCT_MIND_UPDATE_SCHEMA;
use crate::wire::parse_json_persisted;
use crate::{Error, Result};
use serde_json::{Map, Value, json};

fn invalid() -> Error {
    Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID")
}

/// Ordinary play and calibration read the same ordered wire, but do not share
/// decisions. Ignore system examples and history, even when they quote a task.
pub(super) fn ordered_input(body: &Value) -> Result<(Map<String, Value>, Value)> {
    let sections = body["messages"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| parse_json_persisted(m["content"].as_str().ok_or_else(invalid)?.as_bytes()))
        .collect::<Result<Vec<_>>>()?;
    let [state, current] = sections.as_slice() else {
        return Err(invalid());
    };
    if state["section"] != "dynamic_state" || current["section"] != "current_task" {
        return Err(invalid());
    }
    let mut fields = Map::new();
    for field in state["fields"].as_array().ok_or_else(invalid)? {
        let name = field["name"].as_str().ok_or_else(invalid)?;
        let value = field.get("value").ok_or_else(invalid)?;
        if fields.insert(name.to_owned(), value.clone()).is_some() {
            return Err(invalid());
        }
    }
    let task = current
        .get("task")
        .filter(|v| v.is_object())
        .ok_or_else(invalid)?;
    Ok((fields, task.clone()))
}

/// Do not synthesize an unrelated action in place of an ordinary request.
pub(super) fn player_decision(body: &Value) -> Result<Value> {
    let (fields, _) = ordered_input(body)?;
    let plan = fields.get("player_intent").ok_or_else(invalid)?;
    if fields.get("actor_id").and_then(Value::as_str) != Some("player")
        || fields.get("natural_language_input") != Some(&plan["original_text"])
    {
        return Err(invalid());
    }
    match plan["exact_hint"]["steps"].as_array().map(Vec::as_slice) {
        Some([step]) => Ok(json!({"kind":"act","action":step["action"]})),
        _ => Ok(json!({"kind":"idle"})),
    }
}

pub(super) fn mind_update(body: &Value, actor: &str) -> Result<Value> {
    let (state, task) = ordered_input(body)?;
    if state.get("actor_id").and_then(Value::as_str) != Some(actor)
        || task["actor_id"] != actor
        || task["schema"] != PRODUCT_MIND_UPDATE_SCHEMA
        || state.get("mind_state_version") != Some(&task["before_version"])
    {
        return Err(invalid());
    }
    // build_product_actor_state already resolves the last actor goal or the
    // authorized initial profile. An absent goal is not license to author one.
    let goal = state
        .get("current_goal")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(invalid)?;
    let list = |key: &str| state.get(key).and_then(Value::as_array).ok_or_else(invalid);
    // The normalizer still verifies schema bounds and exact receipt authority.
    // Nonempty text is required even when there is no strategy or trait to add.
    let mut update = json!({
        "schema": PRODUCT_MIND_UPDATE_SCHEMA,
        "actor_id": actor,
        "interpretation": "Offline fixture: retain the actor's authorized state without inference.",
        "beliefs": list("known_beliefs")?,
        "relationships": list("known_relationships")?,
        "current_goal": goal,
        "completed_items": list("completed_items")?,
        "unresolved_questions": list("unresolved_questions")?,
        "strategy": state.get("strategy").cloned().unwrap_or_else(|| json!("Offline fixture: no strategy inferred.")),
        "personality": state.get("personality").cloned().unwrap_or_else(|| json!("Offline fixture: no traits inferred.")),
        "source_receipt_refs": task["source_receipt_refs"],
    });
    // An offline return to an already interpreted life must preserve these
    // facets too. The fixture makes no new claim about a witnessed event.
    if let Some(context) = state.get("personal_context")
        && context["reflection_required"] == true
    {
        update["reflection"] = json!({
            "schema":"reflection/1",
            "associations":context["associations"],
            "disclosure":context["disclosure"],
            "basis":{}
        });
    }
    Ok(update)
}
