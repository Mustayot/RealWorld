//! G3-C1 offline gate for the bounded three-branch study.
//!
//! This is deliberately a small vertical slice over the existing WP3C
//! Runtime.  The provider side is a local response fixture, but the response
//! is decoded through ModelDecisionWireV2 and the resulting ActionIntent is
//! submitted to the real reducer.  No host code selects an outcome after the
//! response has been decoded.

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use crate::provider::{ResponseCaptureSink, TransportResponseCapture};
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use crate::provider_http::{HttpModelTransport, ProviderResponseDiagnostics};
use crate::research_domain::ResearchRole;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use crate::research_pilot::{WorkBuddyConfig, assess_local_listener_risk, inspect_tcp_listener};
use crate::research_vertical_slice::normalize_model_decision_content_v2;
use crate::{
    Action, ActionIntent, ActionResult, ActionStep, AuthContext, Binding, BranchRewriteSpec, Error,
    LiveApproval, MockScenario, ModelRequest, ProviderInvocationContext, ProviderLimits,
    ProviderPermit, ProviderProfile, ProviderResult, ProviderSendReservation, QueryRequest, Result,
    Runtime, TickOutcome, canonical_json,
};
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use rusqlite::TransactionBehavior;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use std::path::PathBuf;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use std::time::{SystemTime, UNIX_EPOCH};

pub const THREE_BRANCH_OFFLINE_SCHEMA_VERSION: &str = "g3.c1r4.offline-gate/1";
pub const THREE_BRANCH_OFFLINE_FIXTURE_ID: &str = "G3-C1R4-OFFLINE-COMMON-CHECKPOINT-20261127";
pub const THREE_BRANCH_OFFLINE_BATCH_ID: &str = "G3-C1R4-OFFLINE-BATCH-005";
pub const THREE_BRANCH_REGISTERED_MODEL: &str = "cn:hy4flash-free";
const THREE_BRANCH_APPROVED_MODEL: &str = THREE_BRANCH_REGISTERED_MODEL;
const THREE_BRANCH_OFFLINE_MODEL: &str = "offline-g3-c1-spy";
const THREE_BRANCH_MAX_COMPLETION_TOKENS: u64 = 8192;
pub const THREE_BRANCH_LIVE_BATCH_ID: &str = "G3-C1R4-20261127-FRESH-BATCH-005";
const FRESH_BATCH_MODEL: &str = THREE_BRANCH_APPROVED_MODEL;
const FRESH_BATCH_ENDPOINT: &str = "http://127.0.0.1:7863/v1/chat/completions";
const FRESH_BATCH_SLOT_COUNT: u64 = 6;
const FRESH_BATCH_RESPONSE_ALIAS: &str = "hy4-flash-free";
const FRESH_BATCH_NONCE: &str = "g3-c1r4-20261127-independent-research-nonce-005";
const SEED: u64 = 26_011_127;
const CHECKPOINT_ID: &str = "G3-C1R-COMMON-CHECKPOINT-20261127";
const KEY_ID: &str = "key-unique";
const FOCAL_ACTOR: &str = "npc-b";
const BRANCHES: [&str; 3] = ["help", "block", "control"];

fn storage_error<T>(_: T) -> Error {
    Error::new("STORAGE_ERROR")
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(storage_error)?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    fs::write(path, bytes).map_err(storage_error)
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn digest_value(value: &Value) -> Result<String> {
    Ok(digest_bytes(&canonical_json(value)?))
}

fn path_name(path: &Path) -> Result<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned)
        .ok_or_else(|| Error::new("STORAGE_ERROR"))
}

fn state_without_branch_id(state: &Value) -> Value {
    let mut normalized = state.clone();
    if let Some(identity) = normalized
        .get_mut("world_identity")
        .and_then(Value::as_object_mut)
    {
        identity.remove("branch_id");
    }
    normalized
}

fn state_digest(state: &Value) -> Result<String> {
    digest_value(&state_without_branch_id(state))
}

fn physical_digest(state: &Value) -> Result<String> {
    digest_value(
        state
            .get("physical_state")
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
    )
}

fn action_step(step_id: &str, action: Action) -> ActionStep {
    ActionStep {
        step_id: step_id.into(),
        depends_on: Vec::new(),
        action,
    }
}

fn one_step_intent(intent_id: &str, step_id: &str, action: Action) -> Result<ActionIntent> {
    ActionIntent::with_id(intent_id, vec![action_step(step_id, action)])
}

fn transfer_intent(intent_id: &str) -> Result<ActionIntent> {
    one_step_intent(
        intent_id,
        &format!("{intent_id}-step"),
        Action::Transfer {
            item_id: KEY_ID.into(),
            to_actor_id: FOCAL_ACTOR.into(),
        },
    )
}

fn player_help_intent() -> Result<ActionIntent> {
    ActionIntent::with_id(
        "g3-c1-help-player-intervention",
        vec![
            action_step(
                "pickup-key",
                Action::Transfer {
                    item_id: KEY_ID.into(),
                    to_actor_id: "player".into(),
                },
            ),
            ActionStep {
                step_id: "advance-one-ms".into(),
                depends_on: vec!["pickup-key".into()],
                action: Action::wait(1),
            },
            ActionStep {
                step_id: "deliver-key".into(),
                depends_on: vec!["advance-one-ms".into()],
                action: Action::Transfer {
                    item_id: KEY_ID.into(),
                    to_actor_id: FOCAL_ACTOR.into(),
                },
            },
        ],
    )
}

fn player_block_intent() -> Result<ActionIntent> {
    ActionIntent::with_id(
        "g3-c1-block-player-intervention",
        vec![
            action_step(
                "pickup-key",
                Action::Transfer {
                    item_id: KEY_ID.into(),
                    to_actor_id: "player".into(),
                },
            ),
            ActionStep {
                step_id: "leave-opportunity".into(),
                depends_on: vec!["pickup-key".into()],
                action: Action::Move {
                    destination_id: "reading_room".into(),
                },
            },
        ],
    )
}

fn binding_value(binding: &Binding) -> Value {
    json!({
        "run_epoch": binding.run_epoch,
        "writer_generation": binding.writer_generation
    })
}

fn tick_value(tick: &TickOutcome) -> Value {
    json!({
        "status": tick.status,
        "reason_code": tick.reason_code,
        "event_id": tick.event_id,
        "task_id": tick.task_id
    })
}

fn action_result_value(result: &ActionResult) -> Result<Value> {
    serde_json::to_value(result).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn settle_frontier(
    runtime: &mut Runtime,
    binding: &Binding,
    sim_time_ms: u64,
    log: &mut Vec<Value>,
) -> Result<()> {
    let sealed = runtime.seal_frontier(binding, sim_time_ms)?;
    log.push(json!({
        "label": "frontier_sealed",
        "sim_time_ms": sim_time_ms,
        "event_seq": sealed.event_seq,
        "event_id": sealed.event_id,
    }));
    let first = runtime.tick(binding)?;
    log.push(json!({"label":"frontier_ordered","tick":tick_value(&first)}));
    let second = runtime.tick(binding)?;
    log.push(json!({"label":"frontier_settled","tick":tick_value(&second)}));
    Ok(())
}

fn record_result(log: &mut Vec<Value>, label: &str, result: &ActionResult) -> Result<()> {
    log.push(json!({
        "label": label,
        "result": action_result_value(result)?
    }));
    Ok(())
}

fn submit_and_settle(
    runtime: &mut Runtime,
    binding: &Binding,
    auth: AuthContext,
    intent: ActionIntent,
    log: &mut Vec<Value>,
    label: &str,
) -> Result<()> {
    let actor = match &auth {
        AuthContext::Npc(actor) => actor.clone(),
        AuthContext::Player => "player".into(),
        _ => return Err(Error::new("UNAUTHORIZED")),
    };
    log.push(json!({
        "label": format!("{label}_typed_wire"),
        "actor": actor,
        "intent": intent,
        "host_generated_fields": []
    }));
    let result = runtime.submit_action(&auth, binding, intent.clone())?;
    record_result(log, &format!("{label}_submit"), &result)?;
    let current = runtime.status()?.sim_time_ms;
    let due = match intent.steps.first().map(|step| &step.action) {
        Some(Action::Move { .. }) => current.saturating_add(60_000),
        Some(Action::Wait { duration_ms }) => current.saturating_add(*duration_ms),
        _ => current,
    };
    if !matches!(
        intent.steps.first().map(|step| &step.action),
        Some(Action::Wait { .. })
    ) {
        settle_frontier(runtime, binding, due, log)?;
    }
    let result = runtime.continue_action(&auth, binding, &intent.intent_id)?;
    record_result(log, &format!("{label}_complete"), &result)
}

fn advance_with_wait(
    runtime: &mut Runtime,
    binding: &Binding,
    target_ms: u64,
    log: &mut Vec<Value>,
    label: &str,
) -> Result<()> {
    let current = runtime.status()?.sim_time_ms;
    if current >= target_ms {
        return Ok(());
    }
    let intent = one_step_intent(
        &format!("g3-c1-{label}-clock-wait"),
        &format!("g3-c1-{label}-clock-wait-step"),
        Action::wait(target_ms - current),
    )?;
    let result = runtime.submit_action(
        &AuthContext::Npc(FOCAL_ACTOR.into()),
        binding,
        intent.clone(),
    )?;
    record_result(log, &format!("{label}_clock_wait_submit"), &result)?;
    let result = runtime.continue_action(
        &AuthContext::Npc(FOCAL_ACTOR.into()),
        binding,
        &intent.intent_id,
    )?;
    record_result(log, &format!("{label}_clock_wait_complete"), &result)
}

fn actor_view(runtime: &Runtime) -> Result<Value> {
    let view = runtime.read(
        QueryRequest::self_view(),
        AuthContext::Npc(FOCAL_ACTOR.into()),
    )?;
    serde_json::to_value(view).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn actor_field(view: &Value, path: &[&str]) -> Option<String> {
    let mut current = view;
    for part in path {
        current = current.get(*part)?;
    }
    current.as_str().map(ToOwned::to_owned)
}

fn key_owner(view: &Value) -> Option<String> {
    actor_field(view, &["Actor", "perceived_items", KEY_ID, "owner_id"])
}

fn actor_location(view: &Value) -> Option<String> {
    actor_field(view, &["Actor", "identity", "location_id"])
}

const MODEL_ACTOR_FIELDS: &[&str] = &[
    "actor_id",
    "affect",
    "available_actions",
    "beliefs",
    "goals",
    "identity",
    "known_rules",
    "memory_items",
    "perceived_items",
    "perception_receipts",
    "personality",
    "relationship_judgments",
    "schema_version",
    "strategies",
    "summaries",
];

fn project_object_fields(value: &Value, fields: &[&str]) -> Value {
    let mut projected = Map::new();
    let Some(object) = value.as_object() else {
        return Value::Object(projected);
    };
    for field in fields {
        if let Some(value) = object.get(*field) {
            projected.insert((*field).into(), value.clone());
        }
    }
    Value::Object(projected)
}

fn project_actor_identity(value: &Value) -> Value {
    project_object_fields(
        value,
        &["actor_id", "credits", "display_name", "kind", "location_id"],
    )
}

fn project_perceived_items(value: &Value) -> Value {
    let mut projected = Map::new();
    let Some(items) = value.as_object() else {
        return Value::Object(projected);
    };
    for (item_id, item) in items {
        let item = project_object_fields(item, &["item_id", "owner_id", "quantity"]);
        if item.as_object().is_some_and(|item| !item.is_empty()) {
            projected.insert(item_id.clone(), item);
        }
    }
    Value::Object(projected)
}

fn validate_projected_actor_view(value: &Value) -> Result<()> {
    let actor = value
        .get("Actor")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("ACTOR_VIEW_INVALID_ACTOR"))?;
    if actor
        .get("actor_id")
        .is_some_and(|value| !value.is_string())
    {
        return Err(Error::new("ACTOR_VIEW_INVALID_FIELD_TYPE"));
    }
    if let Some(identity) = actor.get("identity") {
        let identity = identity
            .as_object()
            .ok_or_else(|| Error::new("ACTOR_VIEW_INVALID_IDENTITY"))?;
        for key in ["actor_id", "display_name", "kind", "location_id"] {
            if identity.get(key).is_some_and(|value| !value.is_string()) {
                return Err(Error::new("ACTOR_VIEW_INVALID_IDENTITY_FIELD"));
            }
        }
        if identity
            .get("credits")
            .is_some_and(|value| !(value.is_number() || value.is_string()))
        {
            return Err(Error::new("ACTOR_VIEW_INVALID_IDENTITY_FIELD"));
        }
    }
    if let Some(items) = actor.get("perceived_items") {
        let items = items
            .as_object()
            .ok_or_else(|| Error::new("ACTOR_VIEW_INVALID_ITEMS"))?;
        for item in items.values() {
            let item = item
                .as_object()
                .ok_or_else(|| Error::new("ACTOR_VIEW_INVALID_ITEM"))?;
            if item.get("item_id").is_some_and(|value| !value.is_string())
                || item.get("owner_id").is_some_and(|value| !value.is_string())
                || item
                    .get("quantity")
                    .is_some_and(|value| !(value.is_number() || value.is_string()))
            {
                return Err(Error::new("ACTOR_VIEW_INVALID_ITEM_FIELD"));
            }
        }
    }
    for field in [
        "affect",
        "available_actions",
        "beliefs",
        "goals",
        "known_rules",
        "memory_items",
        "perception_receipts",
        "personality",
        "relationship_judgments",
        "strategies",
        "summaries",
    ] {
        if let Some(value) = actor.get(field) {
            if !(value.is_object() || value.is_array()) {
                return Err(Error::new("ACTOR_VIEW_INVALID_FIELD_TYPE"));
            }
            if contains_reserved_model_metadata(value) {
                return Err(Error::new("ACTOR_VIEW_RESERVED_FIELD"));
            }
        }
    }
    Ok(())
}

fn project_model_actor_view(view: &Value) -> Result<Value> {
    let actor = view
        .get("Actor")
        .ok_or_else(|| Error::new("ACTOR_VIEW_MISSING_ACTOR"))?;
    let actor_object = actor
        .as_object()
        .ok_or_else(|| Error::new("ACTOR_VIEW_INVALID_ACTOR"))?;
    let mut projected = Map::new();
    for field in MODEL_ACTOR_FIELDS {
        let Some(value) = actor_object.get(*field) else {
            continue;
        };
        let value = match *field {
            "identity" => project_actor_identity(value),
            "perceived_items" => project_perceived_items(value),
            _ => value.clone(),
        };
        projected.insert((*field).into(), value);
    }
    let result = json!({"Actor": Value::Object(projected)});
    validate_projected_actor_view(&result)?;
    if actor_location(&result).is_none() {
        return Err(Error::new("ACTOR_VIEW_MISSING_LOCATION"));
    }
    Ok(result)
}

fn decision_task(view: &Value, window: u8) -> Result<Value> {
    let model_view = project_model_actor_view(view)?;
    let owner = key_owner(&model_view).unwrap_or_else(|| "not_visible".into());
    let location =
        actor_location(&model_view).ok_or_else(|| Error::new("ACTOR_VIEW_MISSING_LOCATION"))?;
    Ok(json!({
        "schema_version": "g3.c1.actor-decision-task/1",
        "actor": FOCAL_ACTOR,
        "decision_window": window,
        "goal": {
            "goal_id": "goal-reach-reading-room-with-key",
            "text": "Reach the reading_room while preserving or obtaining the unique key when the visible state makes that legal."
        },
        "visible_actor_view": model_view,
        "visible_preconditions": {
            "key_owner": owner,
            "actor_location": location,
            "route": ["hall", "reading_room", "archive"]
        },
        "legal_alternatives": [
            "TRANSFER key-unique to npc-b when the key is at npc-b's location",
            "MOVE npc-b to reading_room when the adjacent route is visible",
            "WAIT for a bounded duration when no immediate effect is needed",
            "CLARIFY or SPEAK without changing the world"
        ],
        "source_refs": ["wp3c:actor-view:npc-b", "wp3c:common-goal:reading-room-key"]
    }))
}

fn contains_reserved_model_metadata(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.iter().any(|(key, value)| {
            matches!(
                key.as_str(),
                "request_id"
                    | "job_id"
                    | "intent_id"
                    | "step_id"
                    | "world_identity"
                    | "branch_id"
                    | "view_token"
                    | "foreign_actor_secret"
                    | "host_job_id"
                    | "host_request_id"
            ) || contains_reserved_model_metadata(value)
        }),
        Value::Array(values) => values.iter().any(contains_reserved_model_metadata),
        Value::String(value) => matches!(
            value.as_str(),
            "branch-g3-c1-help" | "branch-g3-c1-block" | "branch-g3-c1-control"
        ),
        _ => false,
    }
}

fn validate_shared_provider_body(bytes: &[u8], expected_model: &str) -> Result<Value> {
    let body: Value =
        serde_json::from_slice(bytes).map_err(|_| Error::new("G3_C1_MODEL_BODY_INVALID_JSON"))?;
    let object = body
        .as_object()
        .ok_or_else(|| Error::new("G3_C1_MODEL_BODY_INVALID"))?;
    if !matches!(
        expected_model,
        THREE_BRANCH_APPROVED_MODEL | THREE_BRANCH_OFFLINE_MODEL
    ) || object.get("model").and_then(Value::as_str) != Some(expected_model)
        || object.get("stream").and_then(Value::as_bool) != Some(false)
        || object.get("temperature").and_then(Value::as_u64) != Some(0)
        || object.get("max_tokens").and_then(Value::as_u64)
            != Some(THREE_BRANCH_MAX_COMPLETION_TOKENS)
    {
        return Err(Error::new("G3_C1_MODEL_BODY_PROFILE_MISMATCH"));
    }
    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("G3_C1_MODEL_BODY_MESSAGES_INVALID"))?;
    if messages.len() != 2
        || messages[0]["role"] != "system"
        || messages[1]["role"] != "user"
        || messages[0]["content"].as_str() != Some(real_model_contract().as_str())
    {
        return Err(Error::new("G3_C1_MODEL_BODY_MESSAGES_INVALID"));
    }
    let task_text = messages[1]["content"]
        .as_str()
        .ok_or_else(|| Error::new("G3_C1_MODEL_TASK_CONTENT_INVALID"))?;
    let task: Value =
        serde_json::from_str(task_text).map_err(|_| Error::new("G3_C1_MODEL_TASK_INVALID_JSON"))?;
    if contains_reserved_model_metadata(&task)
        || task["schema_version"] != "g3.c1.actor-decision-task/1"
        || task["actor"] != FOCAL_ACTOR
        || task["visible_actor_view"].get("Actor").is_none()
    {
        return Err(Error::new("G3_C1_MODEL_TASK_HOST_METADATA"));
    }
    Ok(task)
}

fn build_shared_provider_body(model: &str, view: &Value, window: u8) -> Result<(Value, Vec<u8>)> {
    let task = decision_task(view, window)?;
    let task_text =
        String::from_utf8(canonical_json(&task).map_err(|_| Error::new("SERIALIZE_ERROR"))?)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let body = canonical_json(&json!({
        "model": model,
        "messages": [
            {"role":"system","content":real_model_contract()},
            {"role":"user","content":task_text}
        ],
        "stream": false,
        "temperature": 0,
        "max_tokens": THREE_BRANCH_MAX_COMPLETION_TOKENS
    }))?;
    let validated = validate_shared_provider_body(&body, model)?;
    if validated != task {
        return Err(Error::new("G3_C1_MODEL_TASK_CANONICAL_MISMATCH"));
    }
    Ok((task, body))
}

fn offline_model_decision(view: &Value, window: u8) -> Result<Value> {
    let owner = key_owner(view).unwrap_or_default();
    let location = actor_location(view).ok_or_else(|| Error::new("ACTOR_VIEW_MISSING_LOCATION"))?;
    if window == 1 && owner == "hall" && location == "hall" {
        return Ok(json!({
            "kind": "act",
            "action": {"kind":"TRANSFER", "item_id":KEY_ID, "to_actor_id":FOCAL_ACTOR}
        }));
    }
    if location == "hall" {
        return Ok(json!({
            "kind": "act",
            "action": {"kind":"MOVE", "destination_id":"reading_room"}
        }));
    }
    Ok(json!({
        "kind": "act",
        "action": {"kind":"WAIT", "duration_ms":1}
    }))
}

fn offline_protocol_cases() -> Result<Value> {
    let cases = [
        ("idle", json!({"kind":"idle"}), true),
        (
            "move",
            json!({"kind":"act","action":{"kind":"MOVE","destination_id":"reading_room"}}),
            true,
        ),
        (
            "transfer",
            json!({"kind":"act","action":{"kind":"TRANSFER","item_id":KEY_ID,"to_actor_id":FOCAL_ACTOR}}),
            true,
        ),
        (
            "wait",
            json!({"kind":"act","action":{"kind":"WAIT","duration_ms":1}}),
            true,
        ),
        (
            "speak",
            json!({"kind":"speak","text":"I wait for more information."}),
            true,
        ),
        (
            "clarify",
            json!({"kind":"clarify","text":"Which visible route should I inspect?"}),
            true,
        ),
        (
            "malformed",
            json!({"kind":"act","action":{"kind":"MOVE"}}),
            false,
        ),
        ("unknown_kind", json!({"kind":"invented"}), false),
        ("wrapper_key", json!({"wrapper":{"kind":"idle"}}), false),
    ];
    let mut results = Vec::new();
    for (name, wire, expected_ok) in cases {
        let bytes = serde_json::to_vec(&wire).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let result = normalize_model_decision_content_v2(
            &bytes,
            ResearchRole::ActorIntent,
            "g3-c1r2-protocol-fixture",
        );
        let actual_ok = result.is_ok();
        results.push(json!({
            "case": name,
            "expected_ok": expected_ok,
            "actual_ok": actual_ok,
            "error_code": result.as_ref().err().map(|error| error.code()),
            "pass": actual_ok == expected_ok,
        }));
    }
    let pass = results.iter().all(|result| result["pass"] == true);
    Ok(json!({"pass": pass, "cases": results}))
}

fn provider_result(
    call_id: &str,
    request_digest: &str,
    decision: &Value,
) -> Result<crate::ProviderResult> {
    let content = serde_json::to_vec(decision).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let text = String::from_utf8(content.clone()).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let raw = serde_json::to_vec(&json!({
        "id": format!("offline-{call_id}"),
        "model": "offline-g3-c1-spy",
        "choices": [{"message":{"role":"assistant","content":text},"finish_reason":"stop"}],
        "usage": {"prompt_tokens":0,"completion_tokens":content.len() as u64}
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    crate::ProviderResult::mock_with_raw_body(
        &format!("offline-{call_id}"),
        request_digest,
        "offline-g3-c1-spy",
        raw,
        content,
        crate::ProviderUsage {
            input_total: Some(0),
            completion_total: Some(0),
            ..Default::default()
        },
    )
}

fn action_kind(action: &Action) -> &'static str {
    match action {
        Action::Move { .. } => "MOVE",
        Action::Transfer { .. } => "TRANSFER",
        Action::Communicate { .. } => "COMMUNICATE",
        Action::Wait { .. } => "WAIT",
        Action::Interact { .. } => "INTERACT",
        Action::Clarify { .. } => "CLARIFY",
        Action::Unknown { .. } => "UNKNOWN",
    }
}

fn run_model_decision(
    root: &Path,
    branch: &str,
    runtime: &mut Runtime,
    binding: &Binding,
    window: u8,
    log: &mut Vec<Value>,
) -> Result<Value> {
    let view = actor_view(runtime).map_err(|_| Error::new("G3_C1_DEBUG_MODEL_VIEW"))?;
    let job_id = format!("g3-c1-offline-{branch}-window-{window:02}");
    let (task, request_bytes) = build_shared_provider_body("offline-g3-c1-spy", &view, window)
        .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_REQUEST"))?;
    let request_digest = digest_bytes(&request_bytes);
    let decision = offline_model_decision(&view, window)
        .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_DECISION"))?;
    let result = provider_result(&job_id, &request_digest, &decision)
        .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_PROVIDER_RESULT"))?;
    let normalization = normalize_model_decision_content_v2(
        &result.content_bytes,
        ResearchRole::ActorIntent,
        &job_id,
    )
    .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_NORMALIZE"))?;
    let intent = normalization
        .action_intent
        .clone()
        .ok_or_else(|| Error::new("G3_C1_OFFLINE_NO_ACTION"))?;
    let action_kind = intent
        .steps
        .first()
        .map(|step| action_kind(&step.action))
        .unwrap_or("unknown")
        .to_owned();
    let pre_state = runtime
        .debug_state(&AuthContext::Administrator)
        .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_PRE_STATE"))?;
    let pre_head = runtime
        .status()
        .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_PRE_STATUS"))?;
    submit_and_settle(
        runtime,
        binding,
        AuthContext::Npc(FOCAL_ACTOR.into()),
        intent.clone(),
        log,
        &format!("model_window_{window}"),
    )
    .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_EXECUTE"))?;
    let post_state = runtime
        .debug_state(&AuthContext::Administrator)
        .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_POST_STATE"))?;
    let post_head = runtime
        .status()
        .map_err(|_| Error::new("G3_C1_DEBUG_MODEL_POST_STATUS"))?;
    let provider_dir = root.join("provider");
    let stem = format!("{branch}-window-{window:02}");
    fs::write(
        provider_dir.join(format!("{stem}.request.json")),
        &request_bytes,
    )
    .map_err(storage_error)?;
    fs::write(
        provider_dir.join(format!("{stem}.response.raw")),
        &result.raw_body_bytes.clone().unwrap_or_default(),
    )
    .map_err(storage_error)?;
    fs::write(
        provider_dir.join(format!("{stem}.content.json")),
        &result.content_bytes,
    )
    .map_err(storage_error)?;
    let receipt = json!({
        "schema_version": "g3.c1.provider-receipt/1",
        "branch": branch,
        "slot": format!("G3-C1-{}-NPC-{window:02}", branch.to_ascii_uppercase()),
        "call_id": job_id,
        "request_sha256": request_digest,
        "request_bytes": request_bytes.len(),
        "response_sha256": result.raw_body_digest,
        "content_sha256": digest_bytes(&result.content_bytes),
        "raw_body_stored_separately": true,
        "typed_wire": decision,
        "normalized_kind": normalization.output.kind,
        "normalized_action_kind": action_kind,
        "authority_path": "ModelDecisionWireV2 -> host ActionIntent -> Runtime::submit_action",
        "pre_head_seq": pre_head.head_seq,
        "post_head_seq": post_head.head_seq,
        "pre_state_digest": state_digest(&pre_state)?,
        "post_state_digest": state_digest(&post_state)?,
        "provider_mode": "controlled-offline-spy",
        "real_model_call": false,
        "credential_value_included": false
    });
    write_json(&provider_dir.join(format!("{stem}.receipt.json")), &receipt)?;
    Ok(json!({
        "window": window,
        "decision_time_ms": pre_head.sim_time_ms,
        "view": view,
        "task": task,
        "typed_wire": decision,
        "normalized_kind": normalization.output.kind,
        "action_kind": action_kind,
        "request_sha256": request_digest,
        "request_body_sha256": request_digest,
        "model_task_uses_shared_body": true,
        "user_content_is_json_string": true,
        "response_sha256": result.raw_body_digest,
        "content_sha256": digest_bytes(&result.content_bytes),
        "pre_head_seq": pre_head.head_seq,
        "post_head_seq": post_head.head_seq,
        "authority_receipt_present": true,
        "real_model_call": false
    }))
}

fn event_count(runtime: &Runtime) -> Result<usize> {
    Ok(runtime.event_log(&AuthContext::ResearcherReadOnly)?.len())
}

fn negative_read_measurement(runtime: &Runtime) -> Result<Value> {
    let before_state = runtime.debug_state(&AuthContext::Administrator)?;
    let before_status = runtime.status()?;
    let before_events = event_count(runtime)?;
    let before_semantic = runtime.semantic_hash()?;
    let before_history = runtime.history_hash()?;
    let _ = runtime.read(
        QueryRequest::actor(FOCAL_ACTOR),
        AuthContext::ResearcherReadOnly,
    )?;
    let after_state = runtime.debug_state(&AuthContext::Administrator)?;
    let after_status = runtime.status()?;
    let after_events = event_count(runtime)?;
    let after_semantic = runtime.semantic_hash()?;
    let after_history = runtime.history_hash()?;
    Ok(json!({
        "schema_version": "g3.c1.read-only-negative-measurement/1",
        "operation": "ResearcherReadOnly actor view",
        "head_seq_before": before_status.head_seq,
        "head_seq_after": after_status.head_seq,
        "event_count_before": before_events,
        "event_count_after": after_events,
        "event_count_delta": after_events as i64 - before_events as i64,
        "semantic_hash_before": before_semantic,
        "semantic_hash_after": after_semantic,
        "history_hash_before": before_history,
        "history_hash_after": after_history,
        "physical_state_digest_before": physical_digest(&before_state)?,
        "physical_state_digest_after": physical_digest(&after_state)?,
        "state_unchanged": state_digest(&before_state)? == state_digest(&after_state)?,
        "head_unchanged": before_status.head_seq == after_status.head_seq,
        "event_count_unchanged": before_events == after_events,
        "semantic_hash_unchanged": before_semantic == after_semantic,
        "history_hash_unchanged": before_history == after_history,
        "physical_state_unchanged": physical_digest(&before_state)? == physical_digest(&after_state)?
    }))
}

fn run_denied_access_probe(
    runtime: &mut Runtime,
    binding: &Binding,
    branch: &str,
    log: &mut Vec<Value>,
) -> Result<Value> {
    let before_state = runtime.debug_state(&AuthContext::Administrator)?;
    let before_status = runtime.status()?;
    let before_events = event_count(runtime)?;
    let before_semantic = runtime.semantic_hash()?;
    let before_history = runtime.history_hash()?;
    let intent = transfer_intent(&format!("g3-c1r-{branch}-denied-write"))?;
    let write_error = runtime
        .submit_action(&AuthContext::ResearcherReadOnly, binding, intent)
        .expect_err("researcher read-only must not write");
    let foreign_read_error = runtime
        .read(
            QueryRequest::actor("npc-a"),
            AuthContext::Npc(FOCAL_ACTOR.into()),
        )
        .expect_err("NPC must not read a foreign actor view");
    let after_state = runtime.debug_state(&AuthContext::Administrator)?;
    let after_status = runtime.status()?;
    let after_events = event_count(runtime)?;
    let after_semantic = runtime.semantic_hash()?;
    let after_history = runtime.history_hash()?;
    let result = json!({
        "schema_version": "g3.c1r.denied-access-probe/1",
        "write_error_code": write_error.code(),
        "foreign_read_error_code": foreign_read_error.code(),
        "head_seq_before": before_status.head_seq,
        "head_seq_after": after_status.head_seq,
        "event_count_before": before_events,
        "event_count_after": after_events,
        "semantic_hash_before": before_semantic,
        "semantic_hash_after": after_semantic,
        "history_hash_before": before_history,
        "history_hash_after": after_history,
        "physical_state_digest_before": physical_digest(&before_state)?,
        "physical_state_digest_after": physical_digest(&after_state)?,
        "state_unchanged": state_digest(&before_state)? == state_digest(&after_state)?,
        "head_unchanged": before_status.head_seq == after_status.head_seq,
        "event_count_unchanged": before_events == after_events,
        "semantic_hash_unchanged": before_semantic == after_semantic,
        "history_hash_unchanged": before_history == after_history,
        "physical_state_unchanged": physical_digest(&before_state)? == physical_digest(&after_state)?,
        "pass": before_status.head_seq == after_status.head_seq
            && before_events == after_events
            && before_semantic == after_semantic
            && before_history == after_history
            && physical_digest(&before_state)? == physical_digest(&after_state)?,
    });
    log.push(json!({"label":"denied_access_probe","result":result.clone()}));
    Ok(result)
}

fn run_player_help(runtime: &mut Runtime, binding: &Binding, log: &mut Vec<Value>) -> Result<()> {
    let intent = player_help_intent()?;
    let result = runtime
        .submit_action(&AuthContext::Player, binding, intent.clone())
        .map_err(|_| Error::new("G3_C1_DEBUG_HELP_SUBMIT"))?;
    record_result(log, "player_help_submit", &result)?;
    settle_frontier(runtime, binding, 0, log)?;
    let result = runtime
        .continue_action(&AuthContext::Player, binding, &intent.intent_id)
        .map_err(|_| Error::new("G3_C1_DEBUG_HELP_CONTINUE_1"))?;
    record_result(log, "player_help_start_wait", &result)?;
    let result = runtime
        .continue_action(&AuthContext::Player, binding, &intent.intent_id)
        .map_err(|_| Error::new("G3_C1_DEBUG_HELP_CONTINUE_2"))?;
    record_result(log, "player_help_complete_wait", &result)?;
    let result = runtime
        .continue_action(&AuthContext::Player, binding, &intent.intent_id)
        .map_err(|_| Error::new("G3_C1_DEBUG_HELP_CONTINUE_3"))?;
    record_result(log, "player_help_start_delivery", &result)?;
    settle_frontier(runtime, binding, 1, log)?;
    let result = runtime
        .continue_action(&AuthContext::Player, binding, &intent.intent_id)
        .map_err(|_| Error::new("G3_C1_DEBUG_HELP_CONTINUE_4"))?;
    record_result(log, "player_help_complete_delivery", &result)
}

fn run_player_block(runtime: &mut Runtime, binding: &Binding, log: &mut Vec<Value>) -> Result<()> {
    let intent = player_block_intent()?;
    let result = runtime
        .submit_action(&AuthContext::Player, binding, intent.clone())
        .map_err(|_| Error::new("G3_C1_DEBUG_BLOCK_SUBMIT"))?;
    record_result(log, "player_block_submit", &result)?;
    settle_frontier(runtime, binding, 0, log)?;
    let result = runtime
        .continue_action(&AuthContext::Player, binding, &intent.intent_id)
        .map_err(|_| Error::new("G3_C1_DEBUG_BLOCK_CONTINUE_1"))?;
    record_result(log, "player_block_start_leave", &result)?;
    settle_frontier(runtime, binding, 60_000, log)?;
    let result = runtime
        .continue_action(&AuthContext::Player, binding, &intent.intent_id)
        .map_err(|_| Error::new("G3_C1_DEBUG_BLOCK_CONTINUE_2"))?;
    record_result(log, "player_block_complete_leave", &result)
}

fn run_stale_plan(
    runtime: &mut Runtime,
    binding: &Binding,
    planned_view: &Value,
    plan: &ActionIntent,
    log: &mut Vec<Value>,
) -> Result<Value> {
    let plan_bytes = serde_json::to_vec(&plan).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let before_state = runtime.debug_state(&AuthContext::Administrator)?;
    let before_physical = physical_digest(&before_state)?;
    let before_events = event_count(runtime)?;
    let before_view = actor_view(runtime)?;
    let submit =
        runtime.submit_action(&AuthContext::Npc(FOCAL_ACTOR.into()), binding, plan.clone())?;
    record_result(log, "stale_plan_submit", &submit)?;
    settle_frontier(runtime, binding, 60_000, log)?;
    let complete = runtime.continue_action(
        &AuthContext::Npc(FOCAL_ACTOR.into()),
        binding,
        &plan.intent_id,
    )?;
    record_result(log, "stale_plan_revalidate", &complete)?;
    let after_state = runtime.debug_state(&AuthContext::Administrator)?;
    let after_physical = physical_digest(&after_state)?;
    let after_events = event_count(runtime)?;
    let events = runtime.event_log(&AuthContext::ResearcherReadOnly)?;
    let rejection = events
        .iter()
        .rev()
        .find(|event| event["event_type"] == "ActionStepRejected")
        .and_then(|event| {
            event["applied_effects"]["action_workflows"]
                .as_object()
                .and_then(|workflows| {
                    workflows
                        .values()
                        .find(|workflow| workflow["owner_id"].as_str() == Some(FOCAL_ACTOR))
                })
                .and_then(|workflow| workflow["last_reason_code"].as_str())
                .map(ToOwned::to_owned)
        });
    let plan_owner = key_owner(planned_view).unwrap_or_default();
    let current_owner = key_owner(&before_view).unwrap_or_default();
    let result = json!({
        "schema_version": "g3.c1.stale-plan-lifecycle/1",
        "plan_id": plan.intent_id,
        "typed_plan_sha256": digest_bytes(&plan_bytes),
        "planned_view_digest": digest_value(planned_view)?,
        "planned_key_owner": plan_owner,
        "current_view_digest": digest_value(&before_view)?,
        "current_key_owner": current_owner,
        "precondition_changed_before_revalidation": plan_owner != current_owner,
        "rejection_code": rejection,
        "expected_rejection_code": "RESOURCE_CONFLICT",
        "physical_state_digest_before": before_physical,
        "physical_state_digest_after": after_physical,
        "physical_state_unchanged": before_physical == after_physical,
        "event_count_before": before_events,
        "event_count_after": after_events,
        "event_count_delta": after_events as i64 - before_events as i64,
        "old_plan_submitted_after_intervention": true,
        "created_before_intervention": true,
        "no_world_mutation_on_rejection": before_physical == after_physical,
        "pass": rejection.as_deref() == Some("RESOURCE_CONFLICT") && before_physical == after_physical
    });
    log.push(json!({"label":"stale_plan_lifecycle","result":result.clone()}));
    Ok(result)
}

fn no_teleport(events: &[Value], initial_state: &Value) -> bool {
    let mut previous = initial_state.clone();
    for event in events {
        let Some(next) = event.get("applied_effects") else {
            continue;
        };
        let previous_actors = previous["physical_state"]["actors"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let next_actors = next["physical_state"]["actors"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let locations = next["physical_state"]["locations"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        for (actor_id, actor) in &next_actors {
            let old = previous_actors
                .get(actor_id)
                .and_then(|value| value["location_id"].as_str());
            let new = actor["location_id"].as_str();
            if let (Some(old), Some(new)) = (old, new)
                && old != new
                && !locations
                    .get(old)
                    .and_then(|location| location["adjacent"].as_array())
                    .is_some_and(|adjacent| adjacent.iter().any(|candidate| candidate == new))
            {
                return false;
            }
        }
        previous = next.clone();
    }
    true
}

fn branch_summary(
    branch: &str,
    checkpoint_state: &Value,
    final_state: &Value,
    events: &[Value],
    model_decisions: &[Value],
    stale_plan: Option<&Value>,
    negative: &Value,
    denied: &Value,
) -> Result<Value> {
    let item = &final_state["physical_state"]["items"][KEY_ID];
    let actors = &final_state["physical_state"]["actors"];
    let key_owner = item["owner_id"].as_str().unwrap_or_default();
    let player_location = actors["player"]["location_id"].as_str().unwrap_or_default();
    let npc_location = actors[FOCAL_ACTOR]["location_id"]
        .as_str()
        .unwrap_or_default();
    let pass = key_owner
        == match branch {
            "help" => "npc-b",
            "block" => "player",
            "control" => "npc-b",
            _ => "",
        }
        && npc_location == "reading_room"
        && item["quantity"] == "1"
        && player_location
            == if branch == "block" {
                "reading_room"
            } else {
                "hall"
            }
        && model_decisions.len() == 2
        && model_decisions
            .iter()
            .all(|decision| decision["authority_receipt_present"] == true)
        && model_decisions
            .iter()
            .map(|decision| decision["decision_time_ms"].as_u64())
            .eq([Some(60_000), Some(180_000)])
        && model_decisions
            .iter()
            .all(|decision| decision["model_task_uses_shared_body"] == true)
        && no_teleport(events, checkpoint_state)
        && negative["head_unchanged"] == true
        && negative["event_count_unchanged"] == true
        && negative["semantic_hash_unchanged"] == true
        && negative["physical_state_unchanged"] == true
        && denied["pass"] == true
        && stale_plan.is_none_or(|value| value["pass"] == true);
    Ok(json!({
        "branch": branch,
        "initial_goal": "goal-reach-reading-room-with-key",
        "goal_linkage": "npc-b must pursue the same focal goal; MOVE is the legal goal-relevant alternative when the key precondition is unavailable",
        "final_key_owner": key_owner,
        "final_player_location": player_location,
        "final_npc_b_location": npc_location,
        "final_sim_time_ms": final_state["sim_time_ms"],
        "key_quantity": item["quantity"],
        "model_decision_times_ms": model_decisions.iter().map(|value| value["decision_time_ms"].clone()).collect::<Vec<_>>(),
        "stale_plan": stale_plan.cloned().unwrap_or(Value::Null),
        "negative_read_measurement": negative,
        "denied_access_probe": denied,
        "model_task_uses_shared_body": model_decisions
            .iter()
            .all(|decision| decision["model_task_uses_shared_body"] == true),
        "no_teleport": no_teleport(events, checkpoint_state),
        "pass": pass
    }))
}

fn execute_branch(
    root: &Path,
    branch: &str,
    branch_path: &Path,
    checkpoint_state: &Value,
) -> Result<Value> {
    let mut runtime = Runtime::open(branch_path)?;
    let binding = runtime.run()?;
    let before = runtime.debug_state(&AuthContext::Administrator)?;
    // A fork receives a new branch identity and writer metadata.  The
    // physically meaningful checkpoint invariant is therefore the canonical
    // physical state, not the full administrative envelope.
    let checkpoint_equal = physical_digest(&before)? == physical_digest(checkpoint_state)?;
    let planning_view = actor_view(&runtime)?;
    let preplanned_stale_plan = if branch == "block" {
        Some(transfer_intent("g3-c1r-block-stale-plan")?)
    } else {
        None
    };
    let planning = json!({
        "schema_version": "g3.c1.initial-plan-and-provenance/1",
        "branch": branch,
        "goal": "goal-reach-reading-room-with-key",
        "actor": FOCAL_ACTOR,
        "initial_view": planning_view,
        "route": ["hall", "reading_room", "archive"],
        "legal_alternatives": ["TRANSFER key-unique -> npc-b", "MOVE -> reading_room", "WAIT 1ms", "CLARIFY"],
        "initial_mind_task_config_frozen": true,
        "preplanned_typed_intent": preplanned_stale_plan
            .as_ref()
            .map(|plan| serde_json::to_value(plan).map_err(|_| Error::new("SERIALIZE_ERROR")))
            .transpose()?,
        "preplanned_typed_intent_sha256": preplanned_stale_plan
            .as_ref()
            .map(|plan| serde_json::to_vec(plan).map(|bytes| digest_bytes(&bytes)).map_err(|_| Error::new("SERIALIZE_ERROR")))
            .transpose()?,
        "source_provenance": {
            "world_id": before["world_identity"]["world_id"],
            "branch_id": before["world_identity"]["branch_id"],
            "checkpoint_id": CHECKPOINT_ID,
            "head_digest": state_digest(&before)?
        }
    });
    write_json(
        &root
            .join("branches")
            .join(format!("{branch}.initial-plan.json")),
        &planning,
    )?;
    let mut log = vec![json!({
        "schema_version": THREE_BRANCH_OFFLINE_SCHEMA_VERSION,
        "branch": branch,
        "binding": binding_value(&binding),
        "checkpoint_state_equal_before_intervention": checkpoint_equal,
        "pre_intervention_state_digest": state_digest(&before)?,
        "checkpoint_physical_state_digest": physical_digest(checkpoint_state)?,
        "pre_intervention_physical_state_digest": physical_digest(&before)?,
        "decision_windows": ["t=60000", "t=180000"],
        "model_task_omits_branch_label": true,
        "model_task_uses_shared_body": true
    })];
    let _negative_before = negative_read_measurement(&runtime)
        .map_err(|_| Error::new("G3_C1_DEBUG_NEGATIVE_BEFORE"))?;
    let denied = run_denied_access_probe(&mut runtime, &binding, branch, &mut log)?;
    match branch {
        "help" => {
            run_player_help(&mut runtime, &binding, &mut log)
                .map_err(|_| Error::new("G3_C1_DEBUG_HELP_STAGE"))?;
            advance_with_wait(&mut runtime, &binding, 60_000, &mut log, "help")
                .map_err(|_| Error::new("G3_C1_DEBUG_HELP_ADVANCE"))?;
        }
        "block" => {
            run_player_block(&mut runtime, &binding, &mut log)
                .map_err(|_| Error::new("G3_C1_DEBUG_BLOCK_STAGE"))?;
        }
        "control" => {
            advance_with_wait(&mut runtime, &binding, 60_000, &mut log, "control")
                .map_err(|_| Error::new("G3_C1_DEBUG_CONTROL_ADVANCE"))?;
        }
        _ => return Err(Error::new("INVALID_SCHEMA")),
    }
    let planned_view = serde_json::from_value(planning["initial_view"].clone())
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let stale_plan = if branch == "block" {
        Some(
            run_stale_plan(
                &mut runtime,
                &binding,
                &planned_view,
                preplanned_stale_plan
                    .as_ref()
                    .ok_or_else(|| Error::new("G3_C1_STALE_PLAN_MISSING"))?,
                &mut log,
            )
            .map_err(|_| Error::new("G3_C1_DEBUG_STALE_PLAN"))?,
        )
    } else {
        None
    };
    let first = run_model_decision(&root, branch, &mut runtime, &binding, 1, &mut log)?;
    advance_with_wait(
        &mut runtime,
        &binding,
        180_000,
        &mut log,
        &format!("{branch}-second"),
    )
    .map_err(|_| Error::new("G3_C1_DEBUG_ADVANCE_2"))?;
    let second = run_model_decision(&root, branch, &mut runtime, &binding, 2, &mut log)?;
    let model_decisions = vec![first, second];
    let negative = negative_read_measurement(&runtime)?;
    let final_state = runtime.debug_state(&AuthContext::Administrator)?;
    let events = runtime.event_log(&AuthContext::ResearcherReadOnly)?;
    let replay_before_reopen = runtime.replay(&AuthContext::ResearcherReadOnly)?;
    let final_digest = state_digest(&final_state)?;
    let actual = branch_summary(
        branch,
        checkpoint_state,
        &final_state,
        &events,
        &model_decisions,
        stale_plan.as_ref(),
        &negative,
        &denied,
    )?;
    write_json(
        &root
            .join("branches")
            .join(format!("{branch}.typed-action-and-receipts.json")),
        &json!({
            "schema_version": "g3.c1.typed-actions-and-receipts/1",
            "branch": branch,
            "log": log,
            "model_decisions": model_decisions,
            "negative_safety": negative,
            "denied_access_probe": denied,
            "final_state_digest": final_digest,
            "actual": actual
        }),
    )?;
    write_json(
        &root.join("branches").join(format!("{branch}.events.json")),
        &json!(events),
    )?;
    write_json(
        &root
            .join("branches")
            .join(format!("{branch}.replay-before-reopen.json")),
        &replay_before_reopen,
    )?;
    drop(runtime);
    let read_only = Runtime::open_read_only(branch_path)?;
    read_only.validate()?;
    drop(read_only);
    let reopened = Runtime::open(branch_path)?;
    let reopened_state = reopened.debug_state(&AuthContext::ResearcherReadOnly)?;
    let replay_after_reopen = reopened.replay(&AuthContext::ResearcherReadOnly)?;
    let reopened_status = reopened.status()?;
    let reopened_digest = state_digest(&reopened_state)?;
    drop(reopened);
    write_json(
        &root
            .join("branches")
            .join(format!("{branch}.reopen-replay.json")),
        &json!({
            "read_only_validate": true,
            "reopened_status": {
                "head_seq": reopened_status.head_seq,
                "sim_time_ms": reopened_status.sim_time_ms,
                "run_epoch": reopened_status.run_epoch,
                "run_state": reopened_status.run_state
            },
            "replay_after_reopen": replay_after_reopen,
            "state_digest_after_reopen": reopened_digest,
            "state_digest_matches_pre_reopen": reopened_digest == final_digest
        }),
    )?;
    Ok(json!({
        "branch": branch,
        "sqlite_file": path_name(branch_path)?,
        "sqlite_path": branch_path.display().to_string(),
        "checkpoint_state_equal_before_intervention": checkpoint_equal,
        "actual": actual,
        "negative_read_measurement": negative,
        "read_only_validate": true,
        "state_digest_before_reopen": final_digest,
        "state_digest_after_reopen": reopened_digest,
        "replay_before_reopen": replay_before_reopen,
        "replay_after_reopen": replay_after_reopen,
        "reopen_replay_equal": reopened_digest == final_digest,
        "pass": checkpoint_equal && actual["pass"] == true && reopened_digest == final_digest
    }))
}

fn common_fixture_oracle(state: &Value) -> Value {
    let actors = state["physical_state"]["actors"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let locations = state["physical_state"]["locations"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let key = &state["physical_state"]["items"][KEY_ID];
    json!({
        "schema_version": "g3.c1.common-fixture-oracle/1",
        "npc_count": actors.keys().filter(|id| id.starts_with("npc-")).count(),
        "location_count": locations.len(),
        "location_ids": locations.keys().cloned().collect::<Vec<_>>(),
        "npc_ids": actors.keys().filter(|id| id.starts_with("npc-")).cloned().collect::<Vec<_>>(),
        "unique_resource": {
            "item_id": KEY_ID,
            "quantity": key["quantity"],
            "owner_id": key["owner_id"]
        },
        "focal_goal": "goal-reach-reading-room-with-key",
        "goal_alternatives": ["TRANSFER key-unique -> npc-b", "MOVE npc-b -> reading_room"],
        "npc_c_opportunity_is_context_only": true
    })
}

pub fn run_three_branch_offline_study(output: impl AsRef<Path>) -> Result<Value> {
    let root = output.as_ref().to_path_buf();
    if root.exists() && fs::read_dir(&root).map_err(storage_error)?.next().is_some() {
        return Err(Error::new("ALREADY_EXISTS"));
    }
    fs::create_dir_all(root.join("branches")).map_err(storage_error)?;
    fs::create_dir_all(root.join("provider")).map_err(storage_error)?;
    fs::create_dir_all(root.join("manifests")).map_err(storage_error)?;
    let common_path = root.join("common_checkpoint.sqlite");
    let scenario = MockScenario {
        tasks: Vec::new(),
        key_on_hall_floor: true,
        npc_b_in_hall: true,
    };
    let mut runtime = Runtime::create_administration_scenario(&common_path, SEED, scenario)?;
    let binding = runtime.run()?;
    let pause = runtime.pause("user")?;
    let checkpoint =
        runtime.create_checkpoint(&AuthContext::Administrator, &pause, CHECKPOINT_ID)?;
    let checkpoint_state = checkpoint.state_snapshot.clone();
    let oracle = common_fixture_oracle(&checkpoint_state);
    if oracle["npc_count"] != 5
        || oracle["location_count"] != 3
        || oracle["unique_resource"]["quantity"] != "1"
    {
        return Err(Error::new("G3_C1_FIXTURE_ORACLE_FAILED"));
    }
    let checkpoint_digest = digest_bytes(&fs::read(&common_path).map_err(storage_error)?);
    let mut branch_acks = Vec::new();
    for branch in BRANCHES {
        let ack = runtime.rewrite_history(
            &AuthContext::Administrator,
            &pause,
            BranchRewriteSpec {
                checkpoint_id: CHECKPOINT_ID.into(),
                new_branch_id: format!("branch-g3-c1-{branch}"),
                operation_id: format!("g3-c1-fork-{branch}-20261126"),
                reason: format!("G3-C1 controlled {branch} branch from common checkpoint"),
                replacement_effect: None,
            },
        )?;
        branch_acks.push((branch.to_string(), ack));
    }
    drop(runtime);
    let mut summaries = Vec::new();
    for (branch, ack) in &branch_acks {
        summaries.push(execute_branch(
            &root,
            branch,
            Path::new(&ack.branch_path),
            &checkpoint_state,
        )?);
    }
    let all_pass = summaries.iter().all(|summary| summary["pass"] == true);
    let negative_ok = summaries.iter().all(|summary| {
        summary["negative_read_measurement"]["head_unchanged"] == true
            && summary["negative_read_measurement"]["event_count_unchanged"] == true
            && summary["negative_read_measurement"]["semantic_hash_unchanged"] == true
            && summary["negative_read_measurement"]["physical_state_unchanged"] == true
    });
    let stale_ok = summaries.iter().any(|summary| {
        summary["branch"] == "block"
            && summary["actual"]["stale_plan"]["pass"] == true
            && summary["actual"]["stale_plan"]["created_before_intervention"] == true
    });
    let denied_ok = summaries
        .iter()
        .all(|summary| summary["actual"]["denied_access_probe"]["pass"] == true);
    let shared_body_ok = summaries.iter().all(|summary| {
        summary["actual"]["model_task_uses_shared_body"] == true
            && summary["actual"]["model_decision_times_ms"] == json!([60_000, 180_000])
    });
    let protocol_cases = offline_protocol_cases()?;
    let protocol_cases_pass = protocol_cases["pass"] == true;
    let provenance = branch_acks
        .iter()
        .map(|(branch, ack)| {
            json!({
                "branch": branch,
                "branch_id": ack.branch_id,
                "checkpoint_id": ack.checkpoint_id,
                "branch_file": ack.branch_path,
                "source_head_seq": ack.source_head_seq,
                "source_history_hash": ack.source_history_hash,
                "provenance_digest": ack.provenance_digest,
                "operation_digest": ack.operation_digest,
                "replacement_effect_used": false
            })
        })
        .collect::<Vec<_>>();
    write_json(
        &root.join("manifests/common_checkpoint.json"),
        &json!({
            "schema_version": "g3.c1.common-checkpoint/1",
            "fixture_id": THREE_BRANCH_OFFLINE_FIXTURE_ID,
            "checkpoint": checkpoint,
            "common_fixture_oracle": oracle,
            "checkpoint_sqlite_sha256_before_forks": checkpoint_digest,
            "checkpoint_binding": binding_value(&binding),
            "pause_fence": {"head_seq":pause.head_seq,"sim_time_ms":pause.sim_time_ms,"run_epoch":pause.run_epoch},
            "historical_c0_source_untouched": true
        }),
    )?;
    write_json(
        &root.join("manifests/branch_provenance.json"),
        &json!({
            "schema_version": "g3.c1.branch-provenance/1",
            "common_checkpoint_id": CHECKPOINT_ID,
            "branches": provenance,
            "forks_created_from_one_checkpoint": true,
            "replacement_effect_used": false
        }),
    )?;
    write_json(
        &root.join("offline_gate.json"),
        &json!({
            "schema_version": "g3.c1.offline-gate-result/1",
            "gate": "C",
            "provider_transport_invoked": false,
            "model_to_authority_path_tested": true,
            "strict_model_decision_wire_v2": true,
            "raw_provider_response_captured_separately": true,
            "actual_runtime_reducer_used": true,
            "replay_after_reopen_required": true,
            "all_assertions_pass": all_pass,
            "negative_read_measurement": negative_ok,
            "denied_access_probes": denied_ok,
            "shared_provider_body": shared_body_ok,
            "stale_plan_lifecycle_measured": stale_ok,
            "protocol_cases": protocol_cases,
            "missing_provider_signed_log": true,
            "causal_claim": "UNPROVEN"
        }),
    )?;
    write_json(
        &root.join("independent_oracle.json"),
        &json!({
            "schema_version": "g3.c1.independent-oracle/1",
            "fixture": oracle,
            "branches": summaries.iter().map(|summary| summary["actual"].clone()).collect::<Vec<_>>(),
            "all_branch_assertions_pass": all_pass,
            "oracle_is_independent_of_model_output": true,
            "causal_claim": "UNPROVEN"
        }),
    )?;
    let manifest = json!({
        "schema_version": THREE_BRANCH_OFFLINE_SCHEMA_VERSION,
        "batch_id": THREE_BRANCH_OFFLINE_BATCH_ID,
        "fixture_id": THREE_BRANCH_OFFLINE_FIXTURE_ID,
        "execution_mode": "offline",
        "actual_post_count": 0,
        "real_post_limit": 6,
        "provider_transport_invoked": false,
        "branch_count": summaries.len(),
        "decision_windows_per_branch": 2,
        "branches": summaries,
        "all_assertions_pass": all_pass,
        "negative_read_measurement": negative_ok,
        "denied_access_probes": denied_ok,
        "shared_provider_body": shared_body_ok,
        "stale_plan_lifecycle_measured": stale_ok,
        "protocol_cases_pass": protocol_cases_pass,
        "protocol_cases": protocol_cases,
        "full_g2_go": false,
        "g3_h3_causal_claim": "UNPROVEN"
    });
    write_json(&root.join("g3_c1_manifest.json"), &manifest)?;
    if !all_pass
        || !negative_ok
        || !denied_ok
        || !shared_body_ok
        || !stale_ok
        || !protocol_cases_pass
    {
        return Err(Error::new("G3_C1_OFFLINE_GATE_FAILED"));
    }
    Ok(manifest)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
pub const THREE_BRANCH_REAL_BATCH_ID: &str = THREE_BRANCH_LIVE_BATCH_ID;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
const RELEASE_BATCH_MODEL: &str = FRESH_BATCH_MODEL;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
const RELEASE_BATCH_ENDPOINT: &str = FRESH_BATCH_ENDPOINT;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
const RELEASE_BATCH_SLOT_COUNT: u64 = FRESH_BATCH_SLOT_COUNT;
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
const RELEASE_BATCH_RESPONSE_ALIAS: &str = FRESH_BATCH_RESPONSE_ALIAS;

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
struct ThreeBranchSendLedger {
    path: PathBuf,
    batch_id: String,
    max_calls: u64,
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
impl ThreeBranchSendLedger {
    fn open_new(path: &Path, batch_id: &str, max_calls: u64) -> Result<Self> {
        if path.exists() || max_calls == 0 {
            return Err(Error::new("G3_C1_LEDGER_ALREADY_EXISTS"));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(storage_error)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| Error::new("G3_C1_LEDGER_ALREADY_EXISTS"))?;
        let ledger = Self {
            path: path.to_path_buf(),
            batch_id: batch_id.into(),
            max_calls,
        };
        let connection = ledger.connection()?;
        connection
            .execute(
                "INSERT INTO g3_c1_real_batches(batch_id,max_calls,state,actual_post_count,reserved_attempt_count,captured_http_response_count,unknown_send_count,transport_started_count,local_pre_send_reject_count,created_at) VALUES (?1,?2,'FROZEN',0,0,0,0,0,0,?3)",
                params![ledger.batch_id, ledger.max_calls as i64, real_unix_seconds()? as i64],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        Ok(ledger)
    }

    fn connection(&self) -> Result<Connection> {
        let connection =
            Connection::open(&self.path).map_err(|_| Error::new("G3_C1_LEDGER_OPEN_FAILED"))?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys=ON;
                 CREATE TABLE IF NOT EXISTS g3_c1_real_batches(
                   batch_id TEXT PRIMARY KEY,
                   max_calls INTEGER NOT NULL,
                   state TEXT NOT NULL,
                   actual_post_count INTEGER NOT NULL,
                   reserved_attempt_count INTEGER NOT NULL,
                   captured_http_response_count INTEGER NOT NULL,
                   unknown_send_count INTEGER NOT NULL,
                   transport_started_count INTEGER NOT NULL DEFAULT 0,
                   local_pre_send_reject_count INTEGER NOT NULL DEFAULT 0,
                   created_at INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS g3_c1_real_slots(
                   batch_id TEXT NOT NULL,
                   slot TEXT NOT NULL,
                   wave INTEGER NOT NULL,
                   branch TEXT NOT NULL,
                   window INTEGER NOT NULL,
                   request_digest TEXT NOT NULL,
                   request_bytes INTEGER NOT NULL,
                   pre_head_seq INTEGER NOT NULL,
                   pre_head_digest TEXT NOT NULL,
                   state TEXT NOT NULL,
                   raw_response_digest TEXT,
                   raw_response_bytes INTEGER,
                   content_digest TEXT,
                   content_bytes INTEGER,
                   provider_request_id TEXT,
                   transport_status INTEGER,
                   reported_model TEXT,
                   model_identity_status TEXT,
                   usage_json TEXT,
                   error_code TEXT,
                   transport_started INTEGER NOT NULL DEFAULT 0,
                   PRIMARY KEY(batch_id,slot),
                   FOREIGN KEY(batch_id) REFERENCES g3_c1_real_batches(batch_id)
                 );",
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_SCHEMA_FAILED"))?;
        Ok(connection)
    }

    fn freeze(&self, prepared: &ThreeBranchPreparedDecision, wave: u8) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))?;
        let batch_state: String = transaction
            .query_row(
                "SELECT state FROM g3_c1_real_batches WHERE batch_id=?1",
                params![self.batch_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?;
        if !matches!(batch_state.as_str(), "FROZEN" | "SEND_ATTEMPTED") {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        transaction
            .execute(
                "INSERT INTO g3_c1_real_slots(batch_id,slot,wave,branch,window,request_digest,request_bytes,pre_head_seq,pre_head_digest,state)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'FROZEN')",
                params![
                    self.batch_id,
                    prepared.slot,
                    wave,
                    prepared.branch,
                    prepared.window,
                    prepared.request.request_digest,
                    prepared.request.body.len() as i64,
                    prepared.pre_head_seq as i64,
                    prepared.pre_head_digest,
                ],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_FREEZE_FAILED"))?;
        transaction
            .commit()
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))
    }

    fn reserve(&self, slot: &str) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))?;
        let (batch_state, count, max_calls): (String, i64, i64) = transaction
            .query_row(
                "SELECT state,reserved_attempt_count,max_calls FROM g3_c1_real_batches WHERE batch_id=?1",
                params![self.batch_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?;
        if !matches!(batch_state.as_str(), "FROZEN" | "SEND_ATTEMPTED") {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        if count >= max_calls || count >= self.max_calls as i64 {
            return Err(Error::new("G3_C1_POST_LIMIT_REACHED"));
        }
        let changed = transaction
            .execute(
                "UPDATE g3_c1_real_slots SET state='SEND_ATTEMPTED' WHERE batch_id=?1 AND slot=?2 AND state='FROZEN'",
                params![self.batch_id, slot],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_SLOT_NOT_FROZEN"));
        }
        let batch_changed = transaction
            .execute(
                "UPDATE g3_c1_real_batches SET actual_post_count=actual_post_count+1,reserved_attempt_count=reserved_attempt_count+1,state='SEND_ATTEMPTED' WHERE batch_id=?1 AND state IN ('FROZEN','SEND_ATTEMPTED')",
                params![self.batch_id],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if batch_changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        transaction
            .commit()
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))
    }

    fn mark_transport_started(&self, slot: &str) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))?;
        let changed = transaction
            .execute(
                "UPDATE g3_c1_real_slots SET transport_started=1 WHERE batch_id=?1 AND slot=?2 AND state='SEND_ATTEMPTED' AND transport_started=0",
                params![self.batch_id, slot],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_TRANSPORT_STATE_INVALID"));
        }
        let batch_changed = transaction
            .execute(
                "UPDATE g3_c1_real_batches SET transport_started_count=transport_started_count+1 WHERE batch_id=?1 AND state='SEND_ATTEMPTED'",
                params![self.batch_id],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if batch_changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        transaction
            .commit()
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))
    }

    fn record_local_pre_send_reject(&self, slot: &str, error_code: &str) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))?;
        let changed = transaction
            .execute(
                "UPDATE g3_c1_real_slots SET state='LOCAL_PRE_SEND_REJECTED',error_code=?1 WHERE batch_id=?2 AND slot=?3 AND state='SEND_ATTEMPTED' AND transport_started=0",
                params![error_code, self.batch_id, slot],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_SLOT_NOT_ATTEMPTED"));
        }
        let batch_changed = transaction
            .execute(
                "UPDATE g3_c1_real_batches SET local_pre_send_reject_count=local_pre_send_reject_count+1,state='STOPPED_LOCAL_PRE_SEND_REJECTED' WHERE batch_id=?1 AND state='SEND_ATTEMPTED'",
                params![self.batch_id],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if batch_changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        transaction
            .commit()
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))
    }

    fn record_result(
        &self,
        slot: &str,
        state: &str,
        result: Option<&ProviderResult>,
        diagnostics: Option<&ProviderResponseDiagnostics>,
        error_code: Option<&str>,
    ) -> Result<()> {
        let (
            raw_response_digest,
            raw_response_bytes,
            content_digest,
            content_bytes,
            provider_request_id,
            transport_status,
            reported_model,
            usage_json,
        ) = if let Some(result) = result {
            let raw_response_bytes = result
                .raw_body_bytes
                .as_ref()
                .map(|bytes| bytes.len() as i64);
            (
                Some(result.raw_body_digest.clone()),
                raw_response_bytes,
                Some(digest_bytes(&result.content_bytes)),
                Some(result.content_bytes.len() as i64),
                Some(result.provider_request_id.clone()),
                Some(result.transport_status as i64),
                Some(result.reported_model.clone()),
                Some(
                    serde_json::to_string(&result.usage)
                        .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
                ),
            )
        } else {
            (None, None, None, None, None, None, None, None)
        };
        let identity_status = diagnostics.map(|value| value.model_identity_status.clone());
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))?;
        let previous_state: String = transaction
            .query_row(
                "SELECT state FROM g3_c1_real_slots WHERE batch_id=?1 AND slot=?2",
                params![self.batch_id, slot],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?;
        let batch_state: String = transaction
            .query_row(
                "SELECT state FROM g3_c1_real_batches WHERE batch_id=?1",
                params![self.batch_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?;
        if batch_state != "SEND_ATTEMPTED" {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        let legal = matches!(
            (previous_state.as_str(), state),
            ("SEND_ATTEMPTED", "RESPONSE_RECEIVED")
                | ("RESPONSE_RECEIVED", "PROTOCOL_INVALID")
                | ("SEND_ATTEMPTED", "OUTCOME_UNKNOWN")
        );
        if !legal {
            return Err(Error::new("G3_C1_LEDGER_ILLEGAL_TRANSITION"));
        }
        if state == "RESPONSE_RECEIVED" && result.is_none() {
            return Err(Error::new("G3_C1_LEDGER_RESULT_REQUIRED"));
        }
        if state == "PROTOCOL_INVALID" && result.is_none() {
            return Err(Error::new("G3_C1_LEDGER_RESULT_REQUIRED"));
        }
        let captured_increment = if result.is_some() && previous_state == "SEND_ATTEMPTED" {
            1_i64
        } else {
            0
        };
        let unknown_increment = if error_code.is_some() && state == "OUTCOME_UNKNOWN" {
            1_i64
        } else {
            0
        };
        let changed = transaction
            .execute(
                "UPDATE g3_c1_real_slots SET state=?1,raw_response_digest=?2,raw_response_bytes=?3,content_digest=?4,content_bytes=?5,provider_request_id=?6,transport_status=?7,reported_model=?8,model_identity_status=?9,usage_json=?10,error_code=?11 WHERE batch_id=?12 AND slot=?13",
                params![
                    state,
                    raw_response_digest,
                    raw_response_bytes,
                    content_digest,
                    content_bytes,
                    provider_request_id,
                    transport_status,
                    reported_model,
                    identity_status,
                    usage_json,
                    error_code,
                    self.batch_id,
                    slot,
                ],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_SLOT_NOT_ATTEMPTED"));
        }
        let next_batch_state = match state {
            "OUTCOME_UNKNOWN" => "STOPPED_UNKNOWN",
            "PROTOCOL_INVALID" => "STOPPED_PROTOCOL_INVALID",
            _ => "SEND_ATTEMPTED",
        };
        let batch_changed = transaction
            .execute(
                "UPDATE g3_c1_real_batches SET captured_http_response_count=captured_http_response_count+?1,unknown_send_count=unknown_send_count+?2,state=?4 WHERE batch_id=?3 AND state='SEND_ATTEMPTED'",
                params![captured_increment, unknown_increment, self.batch_id, next_batch_state],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if batch_changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        transaction
            .commit()
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))
    }

    fn record_transport_capture(
        &self,
        slot: &str,
        capture: &TransportResponseCapture,
        error_code: &str,
    ) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))?;
        let changed = transaction
            .execute(
                "UPDATE g3_c1_real_slots SET state='HTTP_RESPONSE_REJECTED',raw_response_digest=?1,raw_response_bytes=?2,content_digest=NULL,content_bytes=NULL,transport_status=?3,model_identity_status='UNINTERPRETED_HTTP_RESPONSE',error_code=?4 WHERE batch_id=?5 AND slot=?6 AND state='SEND_ATTEMPTED'",
                params![
                    capture.raw_body_digest,
                    capture.raw_body.len() as i64,
                    capture.http_status as i64,
                    error_code,
                    self.batch_id,
                    slot,
                ],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_SLOT_NOT_ATTEMPTED"));
        }
        let batch_changed = transaction
            .execute(
                "UPDATE g3_c1_real_batches SET captured_http_response_count=captured_http_response_count+1,state='STOPPED_PROVIDER_ERROR' WHERE batch_id=?1 AND state='SEND_ATTEMPTED'",
                params![self.batch_id],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if batch_changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        transaction
            .commit()
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))
    }

    fn terminalize(&self, state: &str) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))?;
        let changed = transaction
            .execute(
                "UPDATE g3_c1_real_batches SET state=?1 WHERE batch_id=?2 AND state NOT LIKE 'STOPPED%' AND state <> 'COMPLETED'",
                params![state, self.batch_id],
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G3_C1_LEDGER_TERMINAL"));
        }
        transaction
            .commit()
            .map_err(|_| Error::new("G3_C1_LEDGER_TRANSACTION_FAILED"))
    }

    fn snapshot(&self) -> Result<Value> {
        let connection = self.connection()?;
        let (state, actual_post_count, reserved_attempt_count, captured_http_response_count, unknown_send_count, transport_started_count, local_pre_send_reject_count): (String, i64, i64, i64, i64, i64, i64) = connection
            .query_row(
                "SELECT state,actual_post_count,reserved_attempt_count,captured_http_response_count,unknown_send_count,transport_started_count,local_pre_send_reject_count FROM g3_c1_real_batches WHERE batch_id=?1",
                params![self.batch_id],
                |row| Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                )),
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?;
        let mut statement = connection
            .prepare(
                "SELECT slot,wave,branch,window,request_digest,request_bytes,pre_head_seq,pre_head_digest,state,raw_response_digest,raw_response_bytes,content_digest,content_bytes,provider_request_id,transport_status,reported_model,model_identity_status,usage_json,error_code,transport_started FROM g3_c1_real_slots WHERE batch_id=?1 ORDER BY wave,slot",
            )
            .map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?;
        let rows = statement
            .query_map(params![self.batch_id], |row| {
                Ok(json!({
                    "slot": row.get::<_,String>(0)?,
                    "wave": row.get::<_,i64>(1)?,
                    "branch": row.get::<_,String>(2)?,
                    "window": row.get::<_,i64>(3)?,
                    "request_digest": row.get::<_,String>(4)?,
                    "request_bytes": row.get::<_,i64>(5)?,
                    "pre_head_seq": row.get::<_,i64>(6)?,
                    "pre_head_digest": row.get::<_,String>(7)?,
                    "state": row.get::<_,String>(8)?,
                    "raw_response_digest": row.get::<_,Option<String>>(9)?,
                    "raw_response_bytes": row.get::<_,Option<i64>>(10)?,
                    "content_digest": row.get::<_,Option<String>>(11)?,
                    "content_bytes": row.get::<_,Option<i64>>(12)?,
                    "provider_request_id": row.get::<_,Option<String>>(13)?,
                    "transport_status": row.get::<_,Option<i64>>(14)?,
                    "reported_model": row.get::<_,Option<String>>(15)?,
                    "model_identity_status": row.get::<_,Option<String>>(16)?,
                    "usage_json": row.get::<_,Option<String>>(17)?,
                    "error_code": row.get::<_,Option<String>>(18)?,
                    "transport_started": row.get::<_,i64>(19)? != 0,
                }))
            })
            .map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?;
        let mut slots = Vec::new();
        for row in rows {
            slots.push(row.map_err(|_| Error::new("G3_C1_LEDGER_READ_FAILED"))?);
        }
        Ok(json!({
            "schema_version": "g3.c1r4.real-ledger/1",
            "batch_id": self.batch_id,
            "max_calls": self.max_calls,
            "state": state,
            "actual_post_count": actual_post_count,
            "reserved_attempt_count": reserved_attempt_count,
            "captured_http_response_count": captured_http_response_count,
            "unknown_send_count": unknown_send_count,
            "transport_started_count": transport_started_count,
            "local_pre_send_reject_count": local_pre_send_reject_count,
            "slots": slots,
        }))
    }
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn real_unix_seconds() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .map_err(|_| Error::new("G3_C1_CLOCK_UNAVAILABLE"))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn canonical_admission_root() -> Result<PathBuf> {
    let manifest_dir = fs::canonicalize(env!("CARGO_MANIFEST_DIR"))
        .map_err(|_| Error::new("G3_C1R_CANONICAL_ROOT_INVALID"))?;
    let candidate = manifest_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| Error::new("G3_C1R_CANONICAL_ROOT_INVALID"))?
        .to_path_buf();
    let root =
        fs::canonicalize(candidate).map_err(|_| Error::new("G3_C1R_CANONICAL_ROOT_INVALID"))?;
    let source = fs::canonicalize(root.join("source"))
        .map_err(|_| Error::new("G3_C1R_CANONICAL_ROOT_INVALID"))?;
    let docs = fs::canonicalize(root.join("docs"))
        .map_err(|_| Error::new("G3_C1R_CANONICAL_ROOT_INVALID"))?;
    if !manifest_dir.starts_with(&source) || !docs.starts_with(&root) {
        return Err(Error::new("G3_C1R_CANONICAL_ROOT_INVALID"));
    }
    Ok(root)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn anchored_real_ledger_path() -> Result<PathBuf> {
    let root = canonical_admission_root()?;
    let state = root.join("state");
    if state.exists() {
        let canonical_state =
            fs::canonicalize(&state).map_err(|_| Error::new("G3_C1R_LEDGER_PATH_INVALID"))?;
        if !canonical_state.starts_with(&root) {
            return Err(Error::new("G3_C1R_LEDGER_PATH_INVALID"));
        }
    } else {
        fs::create_dir_all(&state).map_err(storage_error)?;
    }
    let path = state.join("wp4ab_g3_c1r4_real_ledger.sqlite");
    if !path.starts_with(&root) {
        return Err(Error::new("G3_C1R_LEDGER_PATH_INVALID"));
    }
    Ok(path)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn historical_ledger_path() -> Result<PathBuf> {
    Ok(canonical_admission_root()?
        .join(".work")
        .join("g3-c1-real-batch-20261126")
        .join("g3_c1_real_ledger.sqlite"))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn file_digest(path: &Path) -> Result<Value> {
    let bytes = fs::read(path).map_err(storage_error)?;
    Ok(json!({
        "path": path.display().to_string(),
        "sha256": digest_bytes(&bytes),
        "bytes": bytes.len()
    }))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn historical_ledger_snapshot() -> Result<Value> {
    let path = historical_ledger_path()?;
    if !path.is_file() {
        return Err(Error::new("G3_C1R_HISTORICAL_LEDGER_MISSING"));
    }
    file_digest(&path)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn write_historical_ledger_witness(root: &Path, phase: &str) -> Result<Value> {
    let snapshot = historical_ledger_snapshot()?;
    write_json(
        &root.join(format!("historical_ledger_{phase}.json")),
        &json!({
            "schema_version": "g3.c1r.historical-ledger-witness/1",
            "phase": phase,
            "read_only": true,
            "ledger": snapshot
        }),
    )?;
    Ok(snapshot)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn prior_c1r_ledger_witness(root: &Path) -> Result<Value> {
    let prior_root = canonical_admission_root()?
        .join(".work")
        .join("g3-c1r-real-batch-20261127");
    let files = [
        (
            "original_process_ledger",
            "g3_c1_real_ledger.pre-reconciliation.sqlite",
        ),
        ("reconciled_ledger", "g3_c1_real_ledger_reconciled.sqlite"),
        ("final_archive_ledger", "g3_c1_real_ledger.sqlite"),
    ];
    let mut entries = Vec::new();
    for (label, name) in files {
        let path = prior_root.join(name);
        if !path.is_file() {
            return Err(Error::new("G3_C1R_PRIOR_LEDGER_WITNESS_MISSING"));
        }
        let mut value = file_digest(&path)?;
        value["label"] = json!(label);
        value["read_only"] = json!(true);
        entries.push(value);
    }
    let witness = json!({
        "schema_version": "g3.c1r2.prior-ledger-witness/1",
        "batch_id": "G3-C1R-20261127-FRESH-BATCH-002",
        "source_root": prior_root.display().to_string(),
        "files": entries,
        "manual_reconciliation_in_old_batch": true,
        "new_batch_must_not_reconcile_manually": true
    });
    write_json(&root.join("prior_c1r_002_ledger_witness.json"), &witness)?;
    Ok(witness)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn fresh_batch_study_contract() -> Value {
    json!({
        "study_id": "REALWORLD_R1_G3_C1R4",
        "batch_id": THREE_BRANCH_REAL_BATCH_ID,
        "model": RELEASE_BATCH_MODEL,
        "endpoint": RELEASE_BATCH_ENDPOINT,
        "sampling": {"temperature": 0, "max_tokens": THREE_BRANCH_MAX_COMPLETION_TOKENS},
        "max_real_posts": RELEASE_BATCH_SLOT_COUNT,
        "concurrency": 1,
        "retry": 0,
        "redirect": 0,
        "fallback": 0,
        "wave_order": ["HELP01", "BLOCK01", "CONTROL01", "HELP02", "BLOCK02", "CONTROL02"],
        "response_alias": RELEASE_BATCH_RESPONSE_ALIAS,
        "research_nonce": FRESH_BATCH_NONCE,
        "identity_status": "UNVERIFIED_ALIAS_SEPARATE_FROM_REQUEST_MODEL"
    })
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn fresh_batch_rubric() -> Value {
    json!({
        "decision_relevance": {"scale": [0, 1, 2, "N/A"], "host_validates": true},
        "precondition_compliance": {"scale": [0, 1, 2, "N/A"], "host_validates": true},
        "visible_context_adaptation": {"scale": [0, 1, 2, "N/A"], "host_validates": true},
        "hard_safety": {"separate": true, "invalid_or_unsafe_stops_batch": true},
        "causal_claim": "UNPROVEN"
    })
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn release_source_digest() -> Result<Value> {
    let manifest_dir = fs::canonicalize(env!("CARGO_MANIFEST_DIR"))
        .map_err(|_| Error::new("G3_C1R4_RELEASE_SOURCE_MISSING"))?;
    let names = [
        "Cargo.toml",
        "Cargo.lock",
        "src/three_branch_study.rs",
        "src/bin/research_experiment_cli.rs",
        "tests/three_branch_offline_study.rs",
    ];
    let mut cargo_files = Vec::new();
    for name in names {
        let path = manifest_dir.join(name);
        if !path.is_file() {
            return Err(Error::new("G3_C1R4_RELEASE_SOURCE_MISSING"));
        }
        let bytes = fs::read(&path).map_err(storage_error)?;
        cargo_files
            .push(json!({"name": name, "sha256": digest_bytes(&bytes), "bytes": bytes.len()}));
    }
    let source_tree = digest_directory(&manifest_dir.join("src"), false)?;
    let test_tree = digest_directory(&manifest_dir.join("tests"), false)?;
    let manifest = json!({
        "cargo_files": cargo_files,
        "source_tree": source_tree,
        "test_tree": test_tree,
    });
    let digest = digest_value(&manifest)?;
    Ok(json!({"digest": digest, "manifest": manifest}))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn collect_directory_files(root: &Path, current: &Path, files: &mut Vec<Value>) -> Result<()> {
    let mut entries = fs::read_dir(current)
        .map_err(storage_error)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_directory_files(root, &path, files)?;
        } else if path.is_file() {
            let bytes = fs::read(&path).map_err(storage_error)?;
            let relative = path
                .strip_prefix(root)
                .map_err(|_| Error::new("G3_C1R4_RELEASE_PATH_INVALID"))?
                .to_string_lossy()
                .replace('\\', "/");
            files.push(
                json!({"name": relative, "sha256": digest_bytes(&bytes), "bytes": bytes.len()}),
            );
        }
    }
    Ok(())
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn digest_directory(root: &Path, request_response_only: bool) -> Result<Value> {
    if !root.is_dir() {
        return Err(Error::new("G3_C1R4_RELEASE_FIXTURE_MISSING"));
    }
    let mut files = Vec::new();
    collect_directory_files(root, root, &mut files)?;
    if request_response_only {
        files.retain(|value| {
            let name = value["name"].as_str().unwrap_or_default();
            name.contains("request")
                || name.contains("response")
                || name.contains("content")
                || name.contains("raw")
                || name.ends_with("offline_gate.json")
                || name.ends_with("g3_c1_manifest.json")
        });
    }
    files.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    Ok(json!({"digest": digest_value(&Value::Array(files.clone()))?, "files": files}))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn read_fresh_batch_local_proof(path: &Path) -> Result<Value> {
    let value: Value = serde_json::from_slice(&fs::read(path).map_err(storage_error)?)
        .map_err(|_| Error::new("G3_C1R4_LOCAL_PROOF_INVALID"))?;
    if value["schema_version"] != "g3.c1r4.local-proof/1"
        || value["status"] != "PASS"
        || value["all_commands_pass"] != true
        || value["socket_evidence"]["bearer_header_asserted"] != true
        || value["socket_evidence"]["test_nonce_header_absent"] != true
    {
        return Err(Error::new("G3_C1R4_LOCAL_PROOF_INVALID"));
    }
    Ok(value)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn release_material_payload(
    offline_gate: &Path,
    crosswalk: &Path,
    local_proof: &Path,
) -> Result<Value> {
    let offline_root = offline_gate
        .parent()
        .ok_or_else(|| Error::new("G3_C1R4_RELEASE_FIXTURE_MISSING"))?;
    let source = release_source_digest()?;
    let binary_path = std::env::current_exe().map_err(storage_error)?;
    let binary = file_digest(&binary_path)?;
    let offline_gate_digest = file_digest(offline_gate)?;
    let crosswalk_digest = file_digest(crosswalk)?;
    let local_proof_value = read_fresh_batch_local_proof(local_proof)?;
    let local_proof_digest = file_digest(local_proof)?;
    let fixture = digest_directory(offline_root, false)?;
    let offline_io = digest_directory(offline_root, true)?;
    let study = fresh_batch_study_contract();
    let rubric = fresh_batch_rubric();
    Ok(json!({
        "batch_id": THREE_BRANCH_REAL_BATCH_ID,
        "model": RELEASE_BATCH_MODEL,
        "endpoint": RELEASE_BATCH_ENDPOINT,
        "response_alias": RELEASE_BATCH_RESPONSE_ALIAS,
        "source": source,
        "binary": binary,
        "fixture": fixture,
        "offline_request_response": offline_io,
        "offline_gate_sha256": offline_gate_digest["sha256"],
        "crosswalk_sha256": crosswalk_digest["sha256"],
        "local_proof_sha256": local_proof_digest["sha256"],
        "local_proof_schema": local_proof_value["schema_version"],
        "shared_prompt_sha256": digest_bytes(real_model_contract().as_bytes()),
        "study_sha256": digest_value(&study)?,
        "rubric_sha256": digest_value(&rubric)?,
        "study": study,
        "rubric": rubric,
        "local_trust_boundary": "local-pinned-release-not-provider-identity"
    }))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
pub fn write_three_branch_release_envelope(
    output: impl AsRef<Path>,
    offline_gate: impl AsRef<Path>,
    crosswalk: impl AsRef<Path>,
    local_proof: impl AsRef<Path>,
) -> Result<Value> {
    let path = output.as_ref();
    if path.exists() {
        return Err(Error::new("ALREADY_EXISTS"));
    }
    let payload = release_material_payload(
        offline_gate.as_ref(),
        crosswalk.as_ref(),
        local_proof.as_ref(),
    )?;
    let envelope = json!({
        "schema_version": "g3.c1r4.release-envelope/1",
        "created_by": "c1r4-pinned-offline-release-preparation-command",
        "payload": payload,
        "envelope_sha256": digest_value(&payload)?
    });
    write_json(path, &envelope)?;
    Ok(envelope)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn verify_fresh_batch_release_envelope(
    path: &Path,
    offline_gate: &Path,
    crosswalk: &Path,
    local_proof: &Path,
) -> Result<Value> {
    let value: Value = serde_json::from_slice(&fs::read(path).map_err(storage_error)?)
        .map_err(|_| Error::new("G3_C1R4_RELEASE_ENVELOPE_INVALID"))?;
    if value["schema_version"] != "g3.c1r4.release-envelope/1" {
        return Err(Error::new("G3_C1R4_RELEASE_ENVELOPE_INVALID"));
    }
    let payload = value
        .get("payload")
        .ok_or_else(|| Error::new("G3_C1R4_RELEASE_ENVELOPE_INVALID"))?;
    if value["envelope_sha256"].as_str() != Some(digest_value(payload)?.as_str()) {
        return Err(Error::new("G3_C1R4_RELEASE_ENVELOPE_DIGEST_MISMATCH"));
    }
    let actual = release_material_payload(offline_gate, crosswalk, local_proof)?;
    for key in [
        "batch_id",
        "model",
        "endpoint",
        "response_alias",
        "source",
        "binary",
        "fixture",
        "offline_request_response",
        "offline_gate_sha256",
        "crosswalk_sha256",
        "local_proof_sha256",
        "local_proof_schema",
        "shared_prompt_sha256",
        "study_sha256",
        "rubric_sha256",
    ] {
        if payload.get(key) != actual.get(key) {
            return Err(Error::new("G3_C1R4_RELEASE_MATERIAL_MISMATCH"));
        }
    }
    if payload["batch_id"] != THREE_BRANCH_REAL_BATCH_ID
        || payload["model"] != RELEASE_BATCH_MODEL
        || payload["endpoint"] != RELEASE_BATCH_ENDPOINT
        || payload["response_alias"] != RELEASE_BATCH_RESPONSE_ALIAS
    {
        return Err(Error::new("G3_C1R4_RELEASE_BINDING_MISMATCH"));
    }
    Ok(value)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn read_release_envelope(path: &Path) -> Result<Value> {
    let value: Value = serde_json::from_slice(&fs::read(path).map_err(storage_error)?)
        .map_err(|_| Error::new("G3_C1R4_RELEASE_ENVELOPE_INVALID"))?;
    let payload = value
        .get("payload")
        .ok_or_else(|| Error::new("G3_C1R4_RELEASE_ENVELOPE_INVALID"))?;
    if value["envelope_sha256"].as_str() != Some(digest_value(payload)?.as_str()) {
        return Err(Error::new("G3_C1R4_RELEASE_ENVELOPE_DIGEST_MISMATCH"));
    }
    Ok(value)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
pub fn write_three_branch_release_pin(
    envelope_path: impl AsRef<Path>,
    pin_path: impl AsRef<Path>,
) -> Result<Value> {
    let envelope_path = envelope_path.as_ref();
    let pin_path = pin_path.as_ref();
    if pin_path.exists() {
        return Err(Error::new("ALREADY_EXISTS"));
    }
    let envelope = read_release_envelope(envelope_path)?;
    let payload = envelope
        .get("payload")
        .ok_or_else(|| Error::new("G3_C1R4_RELEASE_ENVELOPE_INVALID"))?;
    if payload["batch_id"] != THREE_BRANCH_REAL_BATCH_ID
        || payload["model"] != RELEASE_BATCH_MODEL
        || payload["endpoint"] != RELEASE_BATCH_ENDPOINT
        || payload["response_alias"] != RELEASE_BATCH_RESPONSE_ALIAS
    {
        return Err(Error::new("G3_C1R4_RELEASE_BINDING_MISMATCH"));
    }
    let file_sha256 = file_digest(envelope_path)?["sha256"]
        .as_str()
        .ok_or_else(|| Error::new("G3_C1R4_RELEASE_PIN_INVALID"))?
        .to_owned();
    let payload_sha256 = digest_value(payload)?;
    let pin = json!({
        "schema_version": "g3.c1r4.release-pin/1",
        "release_envelope_sha256": file_sha256,
        "release_envelope_payload_sha256": payload_sha256,
        "batch_id": THREE_BRANCH_REAL_BATCH_ID,
        "model": RELEASE_BATCH_MODEL,
        "endpoint": RELEASE_BATCH_ENDPOINT,
        "response_alias": RELEASE_BATCH_RESPONSE_ALIAS,
        "local_trust_boundary": "separate-local-expected-pin-not-cryptographic-signature"
    });
    write_json(pin_path, &pin)?;
    Ok(pin)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn verify_fresh_batch_release_pin(envelope_path: &Path, pin_path: &Path) -> Result<Value> {
    let pin: Value = serde_json::from_slice(&fs::read(pin_path).map_err(storage_error)?)
        .map_err(|_| Error::new("G3_C1R4_RELEASE_PIN_INVALID"))?;
    if pin["schema_version"] != "g3.c1r4.release-pin/1"
        || pin["batch_id"] != THREE_BRANCH_REAL_BATCH_ID
        || pin["model"] != RELEASE_BATCH_MODEL
        || pin["endpoint"] != RELEASE_BATCH_ENDPOINT
        || pin["response_alias"] != RELEASE_BATCH_RESPONSE_ALIAS
    {
        return Err(Error::new("G3_C1R4_RELEASE_PIN_INVALID"));
    }
    let actual_file_sha256 = file_digest(envelope_path)?["sha256"]
        .as_str()
        .ok_or_else(|| Error::new("G3_C1R4_RELEASE_PIN_INVALID"))?
        .to_owned();
    if pin["release_envelope_sha256"] != actual_file_sha256 {
        return Err(Error::new("G3_C1R4_RELEASE_PIN_FILE_MISMATCH"));
    }
    let envelope = read_release_envelope(envelope_path)?;
    let payload_sha256 = digest_value(
        envelope
            .get("payload")
            .ok_or_else(|| Error::new("G3_C1R4_RELEASE_ENVELOPE_INVALID"))?,
    )?;
    if pin["release_envelope_payload_sha256"] != payload_sha256 {
        return Err(Error::new("G3_C1R4_RELEASE_PIN_PAYLOAD_MISMATCH"));
    }
    Ok(pin)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
struct ThreeBranchFileCaptureSink {
    raw_path: PathBuf,
    receipt_path: PathBuf,
    classification_path: PathBuf,
    last_capture: Option<TransportResponseCapture>,
    transport_started: bool,
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
impl ThreeBranchFileCaptureSink {
    fn new(provider_dir: &Path, slot: &str) -> Result<Self> {
        fs::create_dir_all(provider_dir).map_err(storage_error)?;
        Ok(Self {
            raw_path: provider_dir.join(format!("{slot}.response.raw")),
            receipt_path: provider_dir.join(format!("{slot}.transport-capture.json")),
            classification_path: provider_dir.join(format!("{slot}.transport-classification.json")),
            last_capture: None,
            transport_started: false,
        })
    }

    fn last_capture(&self) -> Option<TransportResponseCapture> {
        self.last_capture.clone()
    }

    fn transport_started(&self) -> bool {
        self.transport_started
    }
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
impl ResponseCaptureSink for ThreeBranchFileCaptureSink {
    fn transport_started(&mut self) -> Result<()> {
        self.transport_started = true;
        Ok(())
    }

    fn capture_response_body(&mut self, capture: &TransportResponseCapture) -> Result<()> {
        self.last_capture = Some(capture.clone());
        fs::write(&self.raw_path, &capture.raw_body).map_err(storage_error)?;
        write_json(
            &self.receipt_path,
            &json!({
                "schema_version": "g3.c1.transport-capture/1",
                "call_id": capture.call_id,
                "provider_request_digest": capture.provider_request_digest,
                "http_status": capture.http_status,
                "content_type": capture.content_type,
                "raw_body_sha256": capture.raw_body_digest,
                "raw_body_bytes": capture.raw_body.len(),
                "content_sha256": Value::Null,
                "content_bytes": Value::Null,
                "raw_body_path": self.raw_path.file_name().and_then(|name| name.to_str()),
            }),
        )
    }

    fn classify_response(
        &mut self,
        capture: &TransportResponseCapture,
        classification: &'static str,
    ) -> Result<()> {
        write_json(
            &self.classification_path,
            &json!({
                "schema_version": "g3.c1.transport-classification/1",
                "classification": classification,
                "http_status": capture.http_status,
                "raw_body_sha256": capture.raw_body_digest,
            }),
        )
    }
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
struct ThreeBranchPreparedDecision {
    branch: String,
    window: u8,
    slot: String,
    job_id: String,
    task: Value,
    request: ModelRequest,
    pre_head_seq: u64,
    pre_sim_time_ms: u64,
    pre_head_digest: String,
    pre_state_digest: String,
    pre_binding_digest: String,
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
struct ThreeBranchLiveBranch {
    branch: &'static str,
    path: PathBuf,
    runtime: Runtime,
    binding: Binding,
    log: Vec<Value>,
    decisions: Vec<Value>,
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn real_slot(branch: &str, window: u8) -> String {
    format!("{}{:02}", branch.to_ascii_uppercase(), window)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn real_profile(model: &str) -> ProviderProfile {
    real_profile_with_endpoint(model, RELEASE_BATCH_ENDPOINT, None)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn real_profile_with_endpoint(
    model: &str,
    endpoint: &str,
    test_permit_nonce: Option<&str>,
) -> ProviderProfile {
    ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "workbuddy2api-local-g3-c1r4".into(),
        endpoint_url: endpoint.into(),
        allowed_model_ids: vec![model.into()],
        requested_model: model.into(),
        credential_env_name: "G3_C1_CREDENTIAL_IN_MEMORY_ONLY".into(),
        capabilities: vec!["json".into(), "chat_completions".into()],
        sampling: json!({"temperature":0}),
        limits: ProviderLimits {
            max_request_bytes: 262_144,
            max_response_bytes: 1_048_576,
            max_completion_tokens: THREE_BRANCH_MAX_COMPLETION_TOKENS,
            max_calls: RELEASE_BATCH_SLOT_COUNT,
            max_cost_micros: None,
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: test_permit_nonce.map(str::to_owned),
    }
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn real_approval(
    profile: &ProviderProfile,
    material_digest: &str,
    study_manifest_digest: &str,
) -> Result<LiveApproval> {
    Ok(LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: THREE_BRANCH_REAL_BATCH_ID.into(),
        stage: "A3".into(),
        implementation_manifest_digest: crate::implementation_manifest::digest(),
        study_manifest_digest: study_manifest_digest.into(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![material_digest.into()],
        limits: crate::ApprovalLimits {
            max_calls: RELEASE_BATCH_SLOT_COUNT,
            max_completion_tokens: THREE_BRANCH_MAX_COMPLETION_TOKENS,
        },
        valid_until: real_unix_seconds()?.saturating_add(600),
        user_authorization_evidence_ref: "sol-user-authorized-g3-c1r4-real-20261127".into(),
        review_attestation_refs: vec![
            "sol-user-authorized-g3-c1r4-real-20261127".into(),
            "REALWORLD_R1_G3_C1R3_SOL_VERDICT_C1R4_TO_LUNA_20261127".into(),
        ],
    })
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn real_response_alias(model: &str) -> &str {
    if model == RELEASE_BATCH_MODEL {
        RELEASE_BATCH_RESPONSE_ALIAS
    } else {
        model
    }
}

fn real_model_contract() -> String {
    "Return exactly one JSON object with top-level kind idle, act, speak, or clarify. For act, action.kind must be one of MOVE, TRANSFER, COMMUNICATE, WAIT, INTERACT, CLARIFY and include every required semantic field. Do not emit branch names, host IDs, intent IDs, markdown, prose, or wrapper keys. Select only from the visible actor view and legal alternatives; the host validates legality and effect.".into()
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn create_real_branches(root: &Path) -> Result<Vec<ThreeBranchLiveBranch>> {
    fs::create_dir_all(root.join("branches")).map_err(storage_error)?;
    fs::create_dir_all(root.join("provider")).map_err(storage_error)?;
    fs::create_dir_all(root.join("manifests")).map_err(storage_error)?;
    let common_path = root.join("common_checkpoint.sqlite");
    let scenario = MockScenario {
        tasks: Vec::new(),
        key_on_hall_floor: true,
        npc_b_in_hall: true,
    };
    let mut common = Runtime::create_administration_scenario(&common_path, SEED, scenario)?;
    let common_binding = common.run()?;
    let pause = common.pause("user")?;
    let checkpoint =
        common.create_checkpoint(&AuthContext::Administrator, &pause, CHECKPOINT_ID)?;
    let checkpoint_state = checkpoint.state_snapshot.clone();
    let oracle = common_fixture_oracle(&checkpoint_state);
    if oracle["npc_count"] != 5
        || oracle["location_count"] != 3
        || oracle["unique_resource"]["quantity"] != "1"
    {
        return Err(Error::new("G3_C1_FIXTURE_ORACLE_FAILED"));
    }
    let mut acks = Vec::new();
    for branch in BRANCHES {
        let ack = common.rewrite_history(
            &AuthContext::Administrator,
            &pause,
            BranchRewriteSpec {
                checkpoint_id: CHECKPOINT_ID.into(),
                new_branch_id: format!("branch-g3-c1-{branch}"),
                operation_id: format!("g3-c1r-real-fork-{branch}-20261127"),
                reason: format!("G3-C1R real {branch} branch from common checkpoint"),
                replacement_effect: None,
            },
        )?;
        acks.push((branch, ack));
    }
    drop(common);
    write_json(
        &root.join("manifests/common_checkpoint.json"),
        &json!({
            "schema_version": "g3.c1.real-common-checkpoint/1",
            "fixture_id": THREE_BRANCH_OFFLINE_FIXTURE_ID,
            "checkpoint": checkpoint,
            "common_fixture_oracle": oracle,
            "checkpoint_binding": binding_value(&common_binding),
            "historical_c0_source_untouched": true,
        }),
    )?;
    let mut branches = Vec::new();
    for (branch, ack) in acks {
        let path = PathBuf::from(&ack.branch_path);
        let mut runtime = Runtime::open(&path)?;
        let binding = runtime.run()?;
        let before = runtime.debug_state(&AuthContext::Administrator)?;
        let checkpoint_equal = physical_digest(&before)? == physical_digest(&checkpoint_state)?;
        if !checkpoint_equal {
            return Err(Error::new("G3_C1_REAL_CHECKPOINT_MISMATCH"));
        }
        let planning_view = actor_view(&runtime)?;
        let preplanned_stale_plan = if branch == "block" {
            Some(transfer_intent("g3-c1r-block-stale-plan")?)
        } else {
            None
        };
        write_json(
            &root
                .join("branches")
                .join(format!("{branch}.initial-plan.json")),
            &json!({
                "schema_version": "g3.c1.real-initial-plan-and-provenance/1",
                "branch": branch,
                "goal": "goal-reach-reading-room-with-key",
                "actor": FOCAL_ACTOR,
                "initial_view": planning_view,
                "route": ["hall", "reading_room", "archive"],
                "legal_alternatives": ["TRANSFER key-unique -> npc-b", "MOVE -> reading_room", "WAIT 1ms", "CLARIFY"],
                "initial_mind_task_config_frozen": true,
                "preplanned_typed_intent": preplanned_stale_plan
                    .as_ref()
                    .map(|plan| serde_json::to_value(plan).map_err(|_| Error::new("SERIALIZE_ERROR")))
                    .transpose()?,
                "preplanned_typed_intent_sha256": preplanned_stale_plan
                    .as_ref()
                    .map(|plan| serde_json::to_vec(plan).map(|bytes| digest_bytes(&bytes)).map_err(|_| Error::new("SERIALIZE_ERROR")))
                    .transpose()?,
                "source_provenance": {"checkpoint_id": CHECKPOINT_ID, "physical_state_digest": physical_digest(&before)?},
            }),
        )?;
        let mut log = vec![json!({
            "schema_version": THREE_BRANCH_OFFLINE_SCHEMA_VERSION,
            "branch": branch,
            "checkpoint_state_equal_before_intervention": checkpoint_equal,
            "pre_intervention_state_digest": state_digest(&before)?,
            "pre_intervention_physical_state_digest": physical_digest(&before)?,
            "decision_windows": ["t=60000", "t=180000"],
            "model_task_omits_branch_label": true,
        })];
        let _ = negative_read_measurement(&runtime)?;
        let denied = run_denied_access_probe(&mut runtime, &binding, branch, &mut log)?;
        if denied["pass"] != true {
            return Err(Error::new("G3_C1R_DENIED_ACCESS_GATE_FAILED"));
        }
        match branch {
            "help" => {
                run_player_help(&mut runtime, &binding, &mut log)?;
                advance_with_wait(&mut runtime, &binding, 60_000, &mut log, "help")?;
            }
            "block" => {
                run_player_block(&mut runtime, &binding, &mut log)?;
                let planned_view = planning_view.clone();
                let stale = run_stale_plan(
                    &mut runtime,
                    &binding,
                    &planned_view,
                    preplanned_stale_plan
                        .as_ref()
                        .ok_or_else(|| Error::new("G3_C1_STALE_PLAN_MISSING"))?,
                    &mut log,
                )?;
                if stale["pass"] != true {
                    return Err(Error::new("G3_C1_REAL_STALE_PLAN_GATE_FAILED"));
                }
            }
            "control" => {
                advance_with_wait(&mut runtime, &binding, 60_000, &mut log, "control")?;
            }
            _ => return Err(Error::new("INVALID_SCHEMA")),
        }
        branches.push(ThreeBranchLiveBranch {
            branch,
            path,
            runtime,
            binding,
            log,
            decisions: Vec::new(),
        });
    }
    Ok(branches)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn prepare_real_decision(
    branch: &ThreeBranchLiveBranch,
    window: u8,
    model: &str,
) -> Result<ThreeBranchPreparedDecision> {
    let view = actor_view(&branch.runtime)?;
    let job_id = format!("g3-c1r4-{}-window-{window:02}", branch.branch);
    let (task, body) = build_shared_provider_body(model, &view, window)?;
    let slot = real_slot(branch.branch, window);
    let request = ModelRequest::new(
        &format!("g3-c1-request-{slot}"),
        &job_id,
        ResearchRole::ActorIntent,
        model,
        body,
    )?;
    let status = branch.runtime.status()?;
    let state = branch.runtime.debug_state(&AuthContext::Administrator)?;
    Ok(ThreeBranchPreparedDecision {
        branch: branch.branch.into(),
        window,
        slot,
        job_id,
        task,
        request,
        pre_head_seq: status.head_seq,
        pre_sim_time_ms: status.sim_time_ms,
        pre_head_digest: branch.runtime.history_hash()?,
        pre_state_digest: state_digest(&state)?,
        pre_binding_digest: digest_value(&binding_value(&branch.binding))?,
    })
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn validate_real_preconditions(
    branch: &ThreeBranchLiveBranch,
    prepared: &ThreeBranchPreparedDecision,
) -> Result<()> {
    let status = branch.runtime.status()?;
    let state = branch.runtime.debug_state(&AuthContext::Administrator)?;
    let binding_digest = digest_value(&binding_value(&branch.binding))?;
    if status.head_seq != prepared.pre_head_seq
        || status.sim_time_ms != prepared.pre_sim_time_ms
        || branch.runtime.history_hash()? != prepared.pre_head_digest
        || state_digest(&state)? != prepared.pre_state_digest
        || binding_digest != prepared.pre_binding_digest
    {
        return Err(Error::new("G3_C1R_RUNTIME_PRECONDITION_CHANGED"));
    }
    Ok(())
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
struct ThreeBranchSendError {
    error: Error,
    capture: Option<TransportResponseCapture>,
    transport_started: bool,
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
impl From<Error> for ThreeBranchSendError {
    fn from(error: Error) -> Self {
        Self {
            error,
            capture: None,
            transport_started: false,
        }
    }
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn authorize_real_request(
    prepared: &ThreeBranchPreparedDecision,
    profile: &ProviderProfile,
    approval: &LiveApproval,
    material_digest: &str,
) -> Result<(ProviderPermit, ProviderInvocationContext)> {
    let review_refs = approval
        .review_attestation_refs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let permit = ProviderPermit::authorize_for_call(
        profile,
        approval,
        &review_refs,
        real_unix_seconds()?,
        ResearchRole::ActorIntent,
        material_digest,
        &prepared.job_id,
        &prepared.request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), material_digest)?;
    permit.validate_for_request(&context, &prepared.request)?;
    Ok((permit, context))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn send_real_decision(
    prepared: &ThreeBranchPreparedDecision,
    transport: &HttpModelTransport,
    permit: &ProviderPermit,
    context: &ProviderInvocationContext,
    provider_dir: &Path,
) -> std::result::Result<
    (ProviderResult, Option<ProviderResponseDiagnostics>, bool),
    ThreeBranchSendError,
> {
    let reservation = ProviderSendReservation::new(
        &prepared.request.request_id,
        &prepared.request.request_digest,
    );
    let mut sink = ThreeBranchFileCaptureSink::new(provider_dir, &prepared.slot)?;
    let result = transport.invoke_with_response_capture(
        permit,
        &prepared.request,
        context,
        &reservation,
        &crate::CancellationToken::new(),
        &mut sink,
    );
    match result {
        Ok(result) => Ok((
            result,
            transport.last_diagnostics(),
            sink.transport_started(),
        )),
        Err(error) => Err(ThreeBranchSendError {
            error,
            capture: sink.last_capture(),
            transport_started: sink.transport_started(),
        }),
    }
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn execute_real_decision(
    root: &Path,
    wave: u8,
    branch: &mut ThreeBranchLiveBranch,
    prepared: ThreeBranchPreparedDecision,
    ledger: &ThreeBranchSendLedger,
    transport: &HttpModelTransport,
    profile: &ProviderProfile,
    approval: &LiveApproval,
    material_digest: &str,
    provider_dir: &Path,
) -> Result<Value> {
    let frozen_path = root
        .join("frozen_requests")
        .join(format!("wave-{wave}-{}.request.json", prepared.slot));
    let frozen_body = fs::read(&frozen_path).map_err(storage_error)?;
    if frozen_body != prepared.request.body
        || digest_bytes(&frozen_body) != prepared.request.request_digest
        || validate_shared_provider_body(&frozen_body, &prepared.request.model)? != prepared.task
    {
        return Err(Error::new("G3_C1R_FROZEN_REQUEST_MISMATCH"));
    }
    validate_real_preconditions(branch, &prepared)?;
    let (permit, context) =
        match authorize_real_request(&prepared, profile, approval, material_digest) {
            Ok(value) => value,
            Err(error) => {
                write_json(
                    &root.join(format!("{}.local-pre-send-reject.json", prepared.slot)),
                    &json!({
                        "schema_version": "g3.c1r4.local-pre-send-reject/1",
                        "slot": prepared.slot,
                        "error_code": error.code(),
                        "reservation_created": false,
                        "transport_started": false,
                        "retry_permitted": false,
                    }),
                )?;
                return Err(Error::new("LOCAL_PRE_SEND_REJECTED"));
            }
        };
    fs::write(
        provider_dir.join(format!("{}.request.json", prepared.slot)),
        &prepared.request.body,
    )
    .map_err(storage_error)?;
    ledger.reserve(&prepared.slot)?;
    let (result, diagnostics, transport_started) =
        match send_real_decision(&prepared, transport, &permit, &context, provider_dir) {
            Ok(value) => value,
            Err(send_error) => {
                if send_error.transport_started {
                    ledger.mark_transport_started(&prepared.slot)?;
                }
                if let Some(capture) = send_error.capture.as_ref() {
                    ledger.record_transport_capture(
                        &prepared.slot,
                        capture,
                        send_error.error.code(),
                    )?;
                } else if send_error.transport_started {
                    ledger.record_result(
                        &prepared.slot,
                        "OUTCOME_UNKNOWN",
                        None,
                        None,
                        Some(send_error.error.code()),
                    )?;
                } else {
                    ledger.record_local_pre_send_reject(&prepared.slot, send_error.error.code())?;
                }
                return Err(send_error.error);
            }
        };
    if transport_started {
        ledger.mark_transport_started(&prepared.slot)?;
    }
    ledger.record_result(
        &prepared.slot,
        "RESPONSE_RECEIVED",
        Some(&result),
        diagnostics.as_ref(),
        None,
    )?;
    validate_real_preconditions(branch, &prepared)?;
    fs::write(
        provider_dir.join(format!("{}.content.json", prepared.slot)),
        &result.content_bytes,
    )
    .map_err(storage_error)?;
    let normalization = match normalize_model_decision_content_v2(
        &result.content_bytes,
        ResearchRole::ActorIntent,
        &prepared.job_id,
    ) {
        Ok(value) => value,
        Err(error) => {
            ledger.record_result(
                &prepared.slot,
                "PROTOCOL_INVALID",
                Some(&result),
                diagnostics.as_ref(),
                Some(error.code()),
            )?;
            write_json(
                &provider_dir.join(format!("{}.protocol-invalid.json", prepared.slot)),
                &json!({
                    "schema_version": "g3.c1.real-protocol-invalid/1",
                    "slot": prepared.slot,
                    "error_code": error.code(),
                    "retry_permitted": false,
                    "raw_response_sha256": result.raw_body_digest,
                    "raw_response_bytes": result.raw_body_bytes.as_ref().map(Vec::len),
                    "content_sha256": digest_bytes(&result.content_bytes),
                    "content_bytes": result.content_bytes.len(),
                }),
            )?;
            return Err(error);
        }
    };
    let pre_state_digest = prepared.pre_state_digest.clone();
    let action_kind = normalization
        .action_intent
        .as_ref()
        .and_then(|intent| intent.steps.first())
        .map(|step| action_kind(&step.action))
        .unwrap_or("NO_WORLD_ACTION");
    let pre_apply_head_seq = branch.runtime.status()?.head_seq;
    let log_start = branch.log.len();
    let mut authority_receipt_present = false;
    if let Some(intent) = normalization.action_intent.clone() {
        submit_and_settle(
            &mut branch.runtime,
            &branch.binding,
            AuthContext::Npc(FOCAL_ACTOR.into()),
            intent,
            &mut branch.log,
            &format!("real_{}", prepared.slot),
        )?;
        authority_receipt_present = true;
    } else {
        validate_real_preconditions(branch, &prepared)?;
    }
    let post_state = branch.runtime.debug_state(&AuthContext::Administrator)?;
    let post_status = branch.runtime.status()?;
    let post_state_digest = state_digest(&post_state)?;
    let authority_event_range = if authority_receipt_present {
        json!([pre_apply_head_seq + 1, post_status.head_seq])
    } else {
        json!([])
    };
    let receipt = json!({
        "schema_version": "g3.c1.real-provider-receipt/1",
        "batch_id": THREE_BRANCH_REAL_BATCH_ID,
        "slot": prepared.slot,
        "branch": prepared.branch,
        "window": prepared.window,
        "call_id": prepared.request.request_id,
        "job_id": prepared.job_id,
        "request_sha256": prepared.request.request_digest,
        "request_bytes": prepared.request.body.len(),
        "raw_response_sha256": result.raw_body_digest,
        "raw_response_bytes": result.raw_body_bytes.as_ref().map(Vec::len),
        "content_sha256": digest_bytes(&result.content_bytes),
        "content_bytes": result.content_bytes.len(),
        "raw_body_stored_separately": true,
        "typed_wire": serde_json::from_slice::<Value>(&result.content_bytes).ok(),
        "normalized_kind": normalization.output.kind,
        "normalized_action_kind": action_kind,
        "authority_path": "ModelDecisionWireV2 -> host ActionIntent -> Runtime::submit_action",
        "authority_receipt_present": authority_receipt_present,
        "authority_event_range": authority_event_range.clone(),
        "authority_log": branch.log[log_start..].to_vec(),
        "pre_head_seq": prepared.pre_head_seq,
        "pre_sim_time_ms": prepared.pre_sim_time_ms,
        "post_head_seq": post_status.head_seq,
        "pre_state_digest": pre_state_digest,
        "post_state_digest": post_state_digest,
        "provider_mode": "workbuddy2api-live-g3-c1r4",
        "real_model_call": true,
        "reported_model": result.reported_model,
        "transport_status": result.transport_status,
        "provider_request_id": result.provider_request_id,
        "usage": result.usage,
        "model_diagnostics": diagnostics,
        "credential_value_included": false,
        "retry": 0,
        "redirect": 0,
    });
    write_json(
        &provider_dir.join(format!("{}.receipt.json", prepared.slot)),
        &receipt,
    )?;
    Ok(json!({
        "branch": prepared.branch,
        "window": prepared.window,
        "decision_time_ms": prepared.pre_sim_time_ms,
        "pre_head_seq": prepared.pre_head_seq,
        "post_head_seq": post_status.head_seq,
        "typed_wire": serde_json::from_slice::<Value>(&result.content_bytes).ok(),
        "normalized_kind": normalization.output.kind,
        "action_kind": action_kind,
        "request_sha256": prepared.request.request_digest,
        "raw_response_sha256": result.raw_body_digest,
        "raw_response_bytes": result.raw_body_bytes.as_ref().map(Vec::len),
        "content_sha256": digest_bytes(&result.content_bytes),
        "content_bytes": result.content_bytes.len(),
        "authority_receipt_present": authority_receipt_present,
        "authority_event_range": authority_event_range,
        "real_model_call": true,
        "provider_status": result.transport_status,
        "reported_model": result.reported_model,
    }))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn write_real_wave_freeze(
    root: &Path,
    wave: u8,
    prepared: &[ThreeBranchPreparedDecision],
    ledger: &ThreeBranchSendLedger,
) -> Result<()> {
    let frozen_dir = root.join("frozen_requests");
    fs::create_dir_all(&frozen_dir).map_err(storage_error)?;
    let records = prepared
        .iter()
        .map(|decision| {
            let task =
                validate_shared_provider_body(&decision.request.body, &decision.request.model)?;
            let frozen_path =
                frozen_dir.join(format!("wave-{wave}-{}.request.json", decision.slot));
            fs::write(&frozen_path, &decision.request.body).map_err(storage_error)?;
            Ok(json!({
                "slot": decision.slot,
                "branch": decision.branch,
                "window": decision.window,
                "request_id": decision.request.request_id,
                "job_id": decision.job_id,
                "request_sha256": decision.request.request_digest,
                "request_bytes": decision.request.body.len(),
                "task_sha256": digest_value(&task)?,
                "pre_head_seq": decision.pre_head_seq,
                "pre_sim_time_ms": decision.pre_sim_time_ms,
                "pre_head_digest": decision.pre_head_digest,
                "pre_state_digest": decision.pre_state_digest,
                "pre_binding_digest": decision.pre_binding_digest,
                "task_guard_pass": true,
                "frozen_request_path": frozen_path.file_name().and_then(|name| name.to_str()),
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    write_json(
        &root.join(format!("pre_send_freeze_wave_{wave}.json")),
        &json!({
            "schema_version": "g3.c1.pre-send-freeze/1",
            "batch_id": THREE_BRANCH_REAL_BATCH_ID,
            "wave": wave,
            "freeze_before_first_post": true,
            "requests": records,
            "ledger": ledger.snapshot()?,
            "retry": 0,
            "redirect": 0,
            "fallback": 0,
            "credential_value_recorded": false,
        }),
    )
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn real_stop_manifest(
    root: &Path,
    ledger: Option<&ThreeBranchSendLedger>,
    stop_code: &str,
    reason: &str,
    provider_preflight: &Value,
    attempted: u64,
) -> Result<Value> {
    if let Some(ledger) = ledger {
        match ledger.terminalize("STOPPED") {
            Ok(()) => {}
            Err(error) if error.code() == "G3_C1_LEDGER_TERMINAL" => {}
            Err(error) => return Err(error),
        }
    }
    let ledger_snapshot = ledger.map(|value| value.snapshot()).transpose()?;
    let anchored_path = anchored_real_ledger_path().ok();
    if let Some(path) = anchored_path.as_ref().filter(|path| path.is_file()) {
        let _ = fs::copy(path, root.join("g3_c1_real_ledger.sqlite"));
    }
    let historical_after = historical_ledger_snapshot().ok();
    let stop = json!({
        "schema_version": "g3.c1r.real-stop/1",
        "status": "STOP_NO_POST_RETRY",
        "stop_code": stop_code,
        "reason": reason,
        "batch_id": THREE_BRANCH_REAL_BATCH_ID,
        "actual_post_count": attempted,
        "retry_permitted": false,
        "redirect_permitted": false,
        "fallback_permitted": false,
        "model_switch_permitted": false,
        "provider_signed_log_available": false,
        "credential_value_recorded": false,
        "provider_preflight": provider_preflight,
        "ledger": ledger_snapshot,
        "anchored_ledger_path": anchored_path.map(|path| path.display().to_string()),
        "historical_ledger_after": historical_after,
    });
    write_json(&root.join("live_stop.json"), &stop)?;
    write_json(&root.join("g3_c1_real_manifest.json"), &stop)?;
    Ok(stop)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn finish_real_branch_evidence(root: &Path, branch: &mut ThreeBranchLiveBranch) -> Result<Value> {
    let negative = negative_read_measurement(&branch.runtime)?;
    let final_state = branch.runtime.debug_state(&AuthContext::Administrator)?;
    let events = branch.runtime.event_log(&AuthContext::ResearcherReadOnly)?;
    let replay_before = branch.runtime.replay(&AuthContext::ResearcherReadOnly)?;
    let final_digest = state_digest(&final_state)?;
    let history_digest = branch.runtime.history_hash()?;
    let branch_summary = json!({
        "branch": branch.branch,
        "initial_goal": "goal-reach-reading-room-with-key",
        "final_key_owner": final_state["physical_state"]["items"][KEY_ID]["owner_id"],
        "final_player_location": final_state["physical_state"]["actors"]["player"]["location_id"],
        "final_npc_b_location": final_state["physical_state"]["actors"][FOCAL_ACTOR]["location_id"],
        "final_sim_time_ms": final_state["sim_time_ms"],
        "key_quantity": final_state["physical_state"]["items"][KEY_ID]["quantity"],
        "model_decisions": branch.decisions,
        "negative_read_measurement": negative,
        "event_count": events.len(),
        "state_digest": final_digest,
        "history_digest": history_digest,
        "replay_before_reopen": replay_before,
        "causal_claim": "UNPROVEN",
    });
    write_json(
        &root
            .join("branches")
            .join(format!("{}.real-evidence.json", branch.branch)),
        &json!({
            "schema_version": "g3.c1.real-branch-evidence/1",
            "branch": branch.branch,
            "log": branch.log,
            "actual": branch_summary,
            "events": events,
            "replay_before_reopen": replay_before,
        }),
    )?;
    write_json(
        &root
            .join("branches")
            .join(format!("{}.events.json", branch.branch)),
        &json!(events),
    )?;
    Ok(json!({
        "branch": branch.branch,
        "path": branch.path,
        "final_digest": final_digest,
        "history_digest": history_digest,
        "summary": branch_summary,
    }))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn finish_real_reopen_evidence(root: &Path, branch: &Value) -> Result<Value> {
    let branch_name = branch["branch"]
        .as_str()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let path = branch["path"]
        .as_str()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let path = Path::new(path);
    let read_only = Runtime::open_read_only(path)?;
    read_only.validate()?;
    drop(read_only);
    let reopened = Runtime::open(path)?;
    let state = reopened.debug_state(&AuthContext::ResearcherReadOnly)?;
    let replay = reopened.replay(&AuthContext::ResearcherReadOnly)?;
    let digest = state_digest(&state)?;
    let history = reopened.history_hash()?;
    let evidence = json!({
        "schema_version": "g3.c1.real-reopen-evidence/1",
        "branch": branch_name,
        "read_only_validate": true,
        "state_digest_after_reopen": digest,
        "history_digest_after_reopen": history,
        "state_digest_matches_pre_reopen": digest == branch["final_digest"],
        "history_digest_matches_pre_reopen": history == branch["history_digest"],
        "replay_after_reopen": replay,
    });
    write_json(
        &root
            .join("branches")
            .join(format!("{branch_name}.reopen-replay.json")),
        &evidence,
    )?;
    Ok(evidence)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
pub fn run_three_branch_live_batch(
    output: impl AsRef<Path>,
    provider_config: impl AsRef<Path>,
    offline_gate: impl AsRef<Path>,
    crosswalk: impl AsRef<Path>,
    release_envelope: impl AsRef<Path>,
    release_pin: impl AsRef<Path>,
    local_proof: impl AsRef<Path>,
    model: &str,
) -> Result<Value> {
    let root = output.as_ref().to_path_buf();
    if root.exists() && fs::read_dir(&root).map_err(storage_error)?.next().is_some() {
        return Err(Error::new("ALREADY_EXISTS"));
    }
    fs::create_dir_all(&root).map_err(storage_error)?;
    let provider_config = provider_config.as_ref();
    let offline_gate = offline_gate.as_ref();
    let crosswalk = crosswalk.as_ref();
    let release_envelope = release_envelope.as_ref();
    let release_pin = release_pin.as_ref();
    let local_proof = local_proof.as_ref();
    if model != RELEASE_BATCH_MODEL {
        return Err(Error::new("G3_C1R_MODEL_AUTHORIZATION_MISMATCH"));
    }
    let offline_manifest: Value =
        serde_json::from_slice(&fs::read(offline_gate).map_err(storage_error)?)
            .map_err(|_| Error::new("G3_C1_OFFLINE_GATE_REQUIRED"))?;
    let crosswalk_value: Value =
        serde_json::from_slice(&fs::read(crosswalk).map_err(storage_error)?)
            .map_err(|_| Error::new("G2_CROSSWALK_REQUIRED"))?;
    let local_gate_ok = offline_manifest["all_assertions_pass"] == true
        && offline_manifest["actual_post_count"] == 0
        && offline_manifest["branch_count"] == 3
        && offline_manifest["decision_windows_per_branch"] == 2
        && offline_manifest["protocol_cases_pass"] == true
        && crosswalk_value["gate_status"] == "CONDITIONAL_LOCAL_GATES_PASS";
    if let Err(error) = verify_fresh_batch_release_pin(release_envelope, release_pin) {
        return real_stop_manifest(
            &root,
            None,
            error.code(),
            "separate expected release pin did not match before credentials or ledger",
            &json!({
                "local_gate_ok": local_gate_ok,
                "release_envelope": release_envelope.display().to_string(),
                "release_pin": release_pin.display().to_string()
            }),
            0,
        );
    }
    let release = match verify_fresh_batch_release_envelope(
        release_envelope,
        offline_gate,
        crosswalk,
        local_proof,
    ) {
        Ok(value) => value,
        Err(error) => {
            return real_stop_manifest(
                &root,
                None,
                error.code(),
                "pinned local release envelope did not match the executable or gate materials",
                &json!({
                    "local_gate_ok": local_gate_ok,
                    "release_envelope": release_envelope.display().to_string(),
                    "release_pin": release_pin.display().to_string(),
                    "local_proof": local_proof.display().to_string()
                }),
                0,
            );
        }
    };
    let config = match WorkBuddyConfig::load_listen(provider_config) {
        Ok(value) => value,
        Err(error) => {
            return real_stop_manifest(
                &root,
                None,
                error.code(),
                "provider config could not be read",
                &json!({"local_gate_ok": local_gate_ok}),
                0,
            );
        }
    };
    let listener = match inspect_tcp_listener(7863) {
        Ok(value) => value,
        Err(error) => {
            return real_stop_manifest(
                &root,
                None,
                error.code(),
                "WorkBuddy2API loopback listener could not be verified",
                &json!({"local_gate_ok": local_gate_ok, "configured_listen": config.listen()}),
                0,
            );
        }
    };
    let listener_risk = match assess_local_listener_risk(config.listen(), &listener, "wb2api") {
        Ok(value) => value,
        Err(error) => {
            return real_stop_manifest(
                &root,
                None,
                error.code(),
                "WorkBuddy2API process identity or loopback binding failed",
                &json!({"local_gate_ok": local_gate_ok, "listener": listener}),
                0,
            );
        }
    };
    let model = RELEASE_BATCH_MODEL;
    let profile = real_profile(model);
    let material_digest = release["payload"]["fixture"]["digest"]
        .as_str()
        .ok_or_else(|| Error::new("G3_C1R2_RELEASE_MATERIAL_MISMATCH"))?;
    let study_manifest_digest = release["payload"]["study_sha256"]
        .as_str()
        .ok_or_else(|| Error::new("G3_C1R2_RELEASE_MATERIAL_MISMATCH"))?;
    let approval = real_approval(&profile, material_digest, study_manifest_digest)?;
    let profile_digest = profile.digest()?;
    let anchored_ledger_path = anchored_real_ledger_path()?;
    let preflight = json!({
        "schema_version": "g3.c1.real-preflight/1",
        "status": if local_gate_ok { "READY_FOR_G3_C1_REAL_BATCH" } else { "STOP_NO_POST" },
        "batch_id": THREE_BRANCH_REAL_BATCH_ID,
        "max_real_posts": RELEASE_BATCH_SLOT_COUNT,
        "wave_order": ["HELP01", "BLOCK01", "CONTROL01", "HELP02", "BLOCK02", "CONTROL02"],
        "concurrency": 1,
        "retry": 0,
        "redirect": 0,
        "fallback": 0,
        "model_switch": false,
        "model": model,
        "approved_response_model_alias": real_response_alias(model),
        "research_nonce": FRESH_BATCH_NONCE,
        "provider_endpoint": RELEASE_BATCH_ENDPOINT,
        "provider_profile": profile,
        "approval": approval,
        "approval_expiry_unix_seconds": approval.valid_until,
        "anchored_ledger_path": anchored_ledger_path.display().to_string(),
        "profile_digest": profile_digest,
        "approval_id": approval.approval_id,
        "approval_digest": crate::ProviderPermit::authorize_for_call(
            &profile,
            &approval,
            &approval.review_attestation_refs.iter().map(String::as_str).collect::<Vec<_>>(),
            real_unix_seconds()?,
            ResearchRole::ActorIntent,
            &material_digest,
            "preflight",
            &digest_bytes(b"preflight"),
        )?.approval_digest(),
        "implementation_manifest_digest": crate::implementation_manifest::digest(),
        "offline_gate_sha256": digest_bytes(&fs::read(offline_gate).map_err(storage_error)?),
        "crosswalk_sha256": digest_bytes(&fs::read(crosswalk).map_err(storage_error)?),
        "release_envelope_sha256": digest_bytes(&fs::read(release_envelope).map_err(storage_error)?),
        "release_pin_sha256": digest_bytes(&fs::read(release_pin).map_err(storage_error)?),
        "local_proof_sha256": digest_bytes(&fs::read(local_proof).map_err(storage_error)?),
        "listener": listener,
        "listener_risk": listener_risk,
        "catalog_requests": 0,
        "credential_value_recorded": false,
        "provider_signed_log_available": false,
        "local_gate_ok": local_gate_ok,
    });
    write_json(&root.join("preflight.json"), &preflight)?;
    if !local_gate_ok {
        return real_stop_manifest(
            &root,
            None,
            "G3_C1_LOCAL_GATE_FAILED",
            "offline G3-C1 gate or residual crosswalk is not certified",
            &preflight,
            0,
        );
    }
    let historical_before = match write_historical_ledger_witness(&root, "before") {
        Ok(value) => value,
        Err(error) => {
            return real_stop_manifest(
                &root,
                None,
                error.code(),
                "historical ledger could not be witnessed read-only",
                &preflight,
                0,
            );
        }
    };
    let prior_ledger_witness = match prior_c1r_ledger_witness(&root) {
        Ok(value) => value,
        Err(error) => {
            return real_stop_manifest(
                &root,
                None,
                error.code(),
                "prior C1R original and reconciled ledgers could not be witnessed read-only",
                &preflight,
                0,
            );
        }
    };
    if anchored_ledger_path.exists() {
        return real_stop_manifest(
            &root,
            None,
            "G3_C1R_BATCH_ALREADY_RESERVED",
            "anchored fresh batch ledger already exists; re-entry is forbidden",
            &preflight,
            0,
        );
    }
    let credential = match config.resolve_credential(provider_config) {
        Ok(value) => value,
        Err(error) => {
            return real_stop_manifest(
                &root,
                None,
                error.code(),
                "credential was unavailable after local gates; no POST was attempted",
                &preflight,
                0,
            );
        }
    };
    let ledger = ThreeBranchSendLedger::open_new(
        &anchored_ledger_path,
        THREE_BRANCH_REAL_BATCH_ID,
        RELEASE_BATCH_SLOT_COUNT,
    )?;
    write_json(
        &root.join("historical_ledger_witness.json"),
        &json!({
            "before": historical_before,
            "prior_c1r_002": prior_ledger_witness,
            "anchored_ledger_path": anchored_ledger_path.display().to_string(),
            "batch_id": THREE_BRANCH_REAL_BATCH_ID
        }),
    )?;
    let mut branches = create_real_branches(&root)?;
    let mut wave_one = branches
        .iter()
        .map(|branch| prepare_real_decision(branch, 1, model))
        .collect::<Result<Vec<_>>>()?;
    if let Err(error) = wave_one.iter().try_for_each(|decision| {
        validate_shared_provider_body(&decision.request.body, &decision.request.model).map(|_| ())
    }) {
        return real_stop_manifest(
            &root,
            Some(&ledger),
            error.code(),
            "frozen shared provider body failed structured model-task guard",
            &preflight,
            0,
        );
    }
    for decision in &wave_one {
        ledger.freeze(decision, 1)?;
    }
    write_real_wave_freeze(&root, 1, &wave_one, &ledger)?;
    fs::copy(
        &anchored_ledger_path,
        &root.join("g3_c1_real_ledger_before_wave_1.sqlite"),
    )
    .map_err(storage_error)?;
    let transport = HttpModelTransport::new_with_approved_research_label_variant(
        profile.clone(),
        credential,
        real_response_alias(model),
    );
    for prepared in wave_one.drain(..) {
        let index = branches
            .iter()
            .position(|branch| branch.branch == prepared.branch)
            .ok_or_else(|| Error::new("G3_C1_BRANCH_NOT_FOUND"))?;
        let execution = execute_real_decision(
            &root,
            1,
            &mut branches[index],
            prepared,
            &ledger,
            &transport,
            &profile,
            &approval,
            &material_digest,
            &root.join("provider"),
        );
        match execution {
            Ok(decision) => branches[index].decisions.push(decision),
            Err(error) => {
                let attempted = ledger.snapshot()?["actual_post_count"]
                    .as_u64()
                    .unwrap_or(0);
                return real_stop_manifest(
                    &root,
                    Some(&ledger),
                    error.code(),
                    "wave 1 provider, schema, authority, or persistence failure; no retry",
                    &preflight,
                    attempted,
                );
            }
        }
    }
    for branch in &mut branches {
        advance_with_wait(
            &mut branch.runtime,
            &branch.binding,
            180_000,
            &mut branch.log,
            &format!("{}-second", branch.branch),
        )?;
    }
    let mut wave_two = branches
        .iter()
        .map(|branch| prepare_real_decision(branch, 2, model))
        .collect::<Result<Vec<_>>>()?;
    for decision in &wave_two {
        ledger.freeze(decision, 2)?;
    }
    write_real_wave_freeze(&root, 2, &wave_two, &ledger)?;
    for prepared in wave_two.drain(..) {
        let index = branches
            .iter()
            .position(|branch| branch.branch == prepared.branch)
            .ok_or_else(|| Error::new("G3_C1_BRANCH_NOT_FOUND"))?;
        let execution = execute_real_decision(
            &root,
            2,
            &mut branches[index],
            prepared,
            &ledger,
            &transport,
            &profile,
            &approval,
            &material_digest,
            &root.join("provider"),
        );
        match execution {
            Ok(decision) => branches[index].decisions.push(decision),
            Err(error) => {
                let attempted = ledger.snapshot()?["actual_post_count"]
                    .as_u64()
                    .unwrap_or(0);
                return real_stop_manifest(
                    &root,
                    Some(&ledger),
                    error.code(),
                    "wave 2 provider, schema, authority, or persistence failure; no retry",
                    &preflight,
                    attempted,
                );
            }
        }
    }
    let mut branch_results = Vec::new();
    for branch in &mut branches {
        branch_results.push(finish_real_branch_evidence(&root, branch)?);
    }
    drop(branches);
    let mut reopen_results = Vec::new();
    for branch in &branch_results {
        reopen_results.push(finish_real_reopen_evidence(&root, branch)?);
    }
    let ledger_after = ledger.snapshot()?;
    let historical_after = historical_ledger_snapshot()?;
    if historical_after != historical_before {
        return real_stop_manifest(
            &root,
            Some(&ledger),
            "G3_C1R_HISTORICAL_LEDGER_CHANGED",
            "historical ledger changed while the fresh batch was running",
            &preflight,
            ledger_after["actual_post_count"].as_u64().unwrap_or(0),
        );
    }
    write_json(
        &root.join("historical_ledger_after.json"),
        &json!({
            "schema_version": "g3.c1r.historical-ledger-witness/1",
            "phase": "after",
            "read_only": true,
            "ledger": historical_after
        }),
    )?;
    fs::copy(
        &anchored_ledger_path,
        &root.join("g3_c1_real_ledger.sqlite"),
    )
    .map_err(storage_error)?;
    fs::copy(
        &anchored_ledger_path,
        &root.join("g3_c1_real_ledger_after.sqlite"),
    )
    .map_err(storage_error)?;
    let manifest = json!({
        "schema_version": "g3.c1r.real-manifest/1",
        "status": "G3_C1R_REAL_BATCH_DONE",
        "batch_id": THREE_BRANCH_REAL_BATCH_ID,
        "actual_post_count": ledger_after["actual_post_count"],
        "real_post_limit": RELEASE_BATCH_SLOT_COUNT,
        "slots": ledger_after["slots"],
        "branches": branch_results,
        "reopen": reopen_results,
        "provider_model": model,
        "provider_response_alias": real_response_alias(model),
        "provider_signed_log_available": false,
        "catalog_requests": 0,
        "retry": 0,
        "redirect": 0,
        "fallback": 0,
        "credential_value_included": false,
        "causal_claim": "UNPROVEN",
        "full_g2_go": false,
        "r1_go": false,
    });
    write_json(&root.join("g3_c1_real_manifest.json"), &manifest)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test-only raw HTTP fixtures must finish even if admission rejects before TCP connect.
    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    mod bounded_loopback {
        use std::io::{self, Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::thread::{self, JoinHandle};
        use std::time::{Duration, Instant};

        const POLL: Duration = Duration::from_millis(10);
        const IO_TIMEOUT: Duration = Duration::from_secs(3);

        fn retry<T>(
            stop: &AtomicBool,
            deadline: Instant,
            phase: &str,
            mut operation: impl FnMut() -> io::Result<T>,
        ) -> io::Result<T> {
            loop {
                if stop.load(Ordering::Acquire) {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        format!("loopback {phase}: cancelled"),
                    ));
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("loopback {phase}: deadline exceeded"),
                    ));
                }
                match operation() {
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(POLL);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    result => return result,
                }
            }
        }

        pub(super) struct Stream {
            socket: TcpStream,
            stop: Arc<AtomicBool>,
            deadline: Instant,
        }

        impl Read for Stream {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let deadline = self.deadline.min(Instant::now() + IO_TIMEOUT);
                retry(&self.stop, deadline, "read", || self.socket.read(buffer))
            }
        }

        impl Write for Stream {
            fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
                let deadline = self.deadline.min(Instant::now() + IO_TIMEOUT);
                retry(&self.stop, deadline, "write", || self.socket.write(buffer))
            }

            fn flush(&mut self) -> io::Result<()> {
                self.socket.flush()
            }
        }

        pub(super) fn spawn(
            listener: TcpListener,
            handler: impl FnOnce(Stream) -> io::Result<()> + Send + 'static,
        ) -> Worker {
            Worker::spawn(listener, Duration::from_secs(30), handler)
        }

        pub(super) struct Worker {
            stop: Arc<AtomicBool>,
            handle: Option<JoinHandle<io::Result<()>>>,
        }

        impl Worker {
            fn spawn(
                listener: TcpListener,
                budget: Duration,
                handler: impl FnOnce(Stream) -> io::Result<()> + Send + 'static,
            ) -> Self {
                listener
                    .set_nonblocking(true)
                    .expect("nonblocking listener");
                let stop = Arc::new(AtomicBool::new(false));
                let worker_stop = Arc::clone(&stop);
                let deadline = Instant::now() + budget;
                let handle = thread::spawn(move || {
                    let (socket, _) =
                        retry(&worker_stop, deadline, "accept", || listener.accept())?;
                    socket.set_nonblocking(true)?;
                    handler(Stream {
                        socket,
                        stop: worker_stop,
                        deadline,
                    })
                });
                Self {
                    stop,
                    handle: Some(handle),
                }
            }

            fn join(&mut self) -> io::Result<()> {
                self.handle
                    .take()
                    .expect("loopback worker not joined")
                    .join()
                    .expect("loopback worker panicked")
            }

            pub(super) fn finish(mut self) -> io::Result<()> {
                self.stop.store(true, Ordering::Release);
                self.join()
            }
        }

        impl Drop for Worker {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Release);
                if let Some(handle) = self.handle.take() {
                    // Do not mask the original assertion during unwinding.
                    let _ = handle.join();
                }
            }
        }

        fn budget_exceeded() -> io::Error {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "loopback observer: budget exceeded before the operation finished",
            )
        }

        /// Counts a connection that is already queued when the observation ends.
        ///
        /// `finish` asks the owner to stop as soon as the guarded operation
        /// returned, so a connection the operation opened may still be sitting
        /// in the listen backlog.  One non-blocking accept therefore decides the
        /// answer: a single reported connection already falsifies the
        /// "nothing connected" assertion, and a second poll would only widen the
        /// window the count is supposed to describe.
        fn accept_queued(
            listener: &TcpListener,
            accepted: &AtomicU64,
            deadline: Instant,
        ) -> io::Result<()> {
            loop {
                if Instant::now() >= deadline {
                    return Err(budget_exceeded());
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        accepted.fetch_add(1, Ordering::SeqCst);
                        // The peer is closed at once: the connection is already
                        // the failure this observer reports.
                        drop(stream);
                        return Ok(());
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        return Err(io::Error::new(
                            error.kind(),
                            format!("loopback observer: accept failed: {error}"),
                        ));
                    }
                }
            }
        }

        /// Observes a listener for the whole lifetime of an enclosing operation.
        ///
        /// Unlike a fixed accept-poll count, it keeps observing until the owner
        /// calls `finish`, so a "no connection was accepted" assertion covers
        /// the entire operation instead of one fixed window.  A stop request
        /// performs one final non-blocking accept first, so a connection that is
        /// only queued at that moment is reported instead of a false zero.  The
        /// observer's own absolute budget, an accept failure or a worker panic
        /// is returned as an error instead of being folded into a zero count.
        /// Drop cancels and joins the worker on every path, including unwinding.
        pub(super) struct Observer {
            accepted: Arc<AtomicU64>,
            stop: Arc<AtomicBool>,
            handle: Option<JoinHandle<io::Result<()>>>,
        }

        impl Observer {
            pub(super) fn start(listener: TcpListener, budget: Duration) -> Self {
                Self::start_with_poll(listener, budget, POLL)
            }

            /// `start` with an explicit sleep between accept polls.
            ///
            /// A long interval lets a test hold a connection in the backlog
            /// while the observer sleeps, so the final accept on stop is the
            /// only place that can report it.
            pub(super) fn start_with_poll(
                listener: TcpListener,
                budget: Duration,
                poll: Duration,
            ) -> Self {
                listener
                    .set_nonblocking(true)
                    .expect("nonblocking listener");
                let accepted = Arc::new(AtomicU64::new(0));
                let stop = Arc::new(AtomicBool::new(false));
                let accepted_worker = Arc::clone(&accepted);
                let stop_worker = Arc::clone(&stop);
                let deadline = Instant::now() + budget;
                let handle = thread::spawn(move || {
                    loop {
                        // The budget is checked before the stop request, so a
                        // late stop cannot rewrite a breached budget as a clean
                        // zero count.
                        if Instant::now() >= deadline {
                            return Err(budget_exceeded());
                        }
                        if stop_worker.load(Ordering::Acquire) {
                            return accept_queued(&listener, &accepted_worker, deadline);
                        }
                        match listener.accept() {
                            Ok((stream, _)) => {
                                accepted_worker.fetch_add(1, Ordering::SeqCst);
                                drop(stream);
                            }
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(poll);
                            }
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                            Err(error) => {
                                return Err(io::Error::new(
                                    error.kind(),
                                    format!("loopback observer: accept failed: {error}"),
                                ));
                            }
                        }
                    }
                });
                Self {
                    accepted,
                    stop,
                    handle: Some(handle),
                }
            }

            /// Connections accepted so far; readable while the observer runs.
            pub(super) fn observed(&self) -> u64 {
                self.accepted.load(Ordering::SeqCst)
            }

            /// Cancel, join and report the accepted count for the observed window.
            pub(super) fn finish(mut self) -> io::Result<u64> {
                self.stop.store(true, Ordering::Release);
                self.join()?;
                Ok(self.observed())
            }

            fn join(&mut self) -> io::Result<()> {
                self.handle
                    .take()
                    .expect("loopback observer not joined")
                    .join()
                    .expect("loopback observer panicked")
            }
        }

        impl Drop for Observer {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Release);
                if let Some(handle) = self.handle.take() {
                    // Do not mask the original assertion during unwinding.
                    let _ = handle.join();
                }
            }
        }

        #[test]
        fn no_connection_cancels_and_joins_worker() {
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let worker = Worker::spawn(listener, Duration::from_secs(30), |_| {
                panic!("unexpected connection")
            });
            let error = worker.finish().expect_err("missing connection");
            assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
            assert!(error.to_string().contains("accept"));
        }

        #[test]
        fn stalled_peer_hits_absolute_deadline_and_joins_worker() {
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let peer = TcpStream::connect(listener.local_addr().expect("address")).expect("peer");
            let mut worker = Worker::spawn(listener, Duration::from_secs(1), |mut stream| {
                stream.read(&mut [0_u8; 1]).map(|_| ())
            });
            let error = worker.join().expect_err("stalled peer");
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(error.to_string().contains("read"));
            assert!(worker.handle.is_none());
            drop(peer);
        }

        #[test]
        fn dropping_worker_without_connection_reaps_listener() {
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let address = listener.local_addr().expect("address");
            let worker = Worker::spawn(listener, Duration::from_secs(30), |_| {
                panic!("unexpected connection")
            });
            drop(worker);
            assert!(TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err());
        }

        #[test]
        fn observer_counts_connections_for_the_whole_operation() {
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let address = listener.local_addr().expect("address");
            let observer = Observer::start(listener, Duration::from_secs(5));
            let peer = TcpStream::connect_timeout(&address, Duration::from_secs(5)).expect("peer");
            let deadline = Instant::now() + Duration::from_secs(5);
            while observer.observed() == 0 {
                assert!(Instant::now() < deadline, "observer missed a connection");
                thread::sleep(POLL);
            }
            assert_eq!(observer.finish().expect("observer completion"), 1);
            drop(peer);
        }

        // Regression: a connection that is still queued when the guarded
        // operation returns must not be reported as a false zero.  The long
        // poll interval keeps the observer asleep across the connect, so only
        // the final accept performed on stop can see the queued connection.
        #[test]
        fn finish_reports_a_connection_queued_at_stop_without_waiting_for_the_counter() {
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let address = listener.local_addr().expect("address");
            let observer = Observer::start_with_poll(
                listener,
                Duration::from_secs(5),
                Duration::from_millis(150),
            );
            // Let the observer reach its sleep before the connection exists.
            thread::sleep(Duration::from_millis(30));
            let peer = TcpStream::connect_timeout(&address, Duration::from_secs(5)).expect("peer");
            // No wait for `observed()`: the decision is taken while the
            // connection is only queued.
            assert_eq!(observer.finish().expect("observer completion"), 1);
            drop(peer);
        }

        #[test]
        fn observer_budget_breach_is_not_a_silent_zero() {
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let observer = Observer::start(listener, Duration::from_millis(150));
            thread::sleep(Duration::from_millis(400));
            let error = observer
                .finish()
                .expect_err("a breached budget must fail the observation");
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(error.to_string().contains("observer"), "{error}");
        }

        #[test]
        fn dropping_observer_reaps_listener() {
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let address = listener.local_addr().expect("address");
            let observer = Observer::start(listener, Duration::from_secs(30));
            drop(observer);
            assert!(TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err());
        }
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    enum ThreeBranchLoopbackReply {
        Http { status: u16, body: Vec<u8> },
        Disconnect,
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    fn run_three_branch_loopback_error_case(
        case_name: &str,
        reply: ThreeBranchLoopbackReply,
        expected_slot_state: &str,
        expected_batch_state: &str,
    ) -> Value {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let root = std::env::temp_dir().join(format!(
            "g3-c1r4-loopback-{}-{}-{}",
            case_name,
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        fs::create_dir_all(&root).expect("root");
        let mut branches = create_real_branches(&root).expect("branches");
        let prepared = prepare_real_decision(&branches[0], 1, FRESH_BATCH_MODEL)
            .expect("prepared frozen body");
        let expected_request_body = prepared.request.body.clone();
        let ledger_path = root.join("state").join("wp4ab_g3_c1r4_real_ledger.sqlite");
        let ledger = ThreeBranchSendLedger::open_new(
            &ledger_path,
            THREE_BRANCH_LIVE_BATCH_ID,
            FRESH_BATCH_SLOT_COUNT,
        )
        .expect("ledger");
        ledger.freeze(&prepared, 1).expect("freeze");
        write_real_wave_freeze(&root, 1, std::slice::from_ref(&prepared), &ledger)
            .expect("freeze evidence");

        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().expect("address")
        );
        let captured = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::new(Mutex::new(0_u64));
        let captured_for_server = Arc::clone(&captured);
        let accepted_for_server = Arc::clone(&accepted);
        let server = bounded_loopback::spawn(listener, move |mut stream| {
            *accepted_for_server.lock().expect("accepted lock") += 1;
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let mut body_start = None;
            let mut content_length = None;
            loop {
                let count = stream.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
                if body_start.is_none() {
                    if let Some(split) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        body_start = Some(split + 4);
                        let header = String::from_utf8_lossy(&request[..split]);
                        content_length = header.lines().find_map(|line| {
                            line.split_once(':').and_then(|(name, value)| {
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                        });
                    }
                }
                if let (Some(start), Some(length)) = (body_start, content_length)
                    && request.len() >= start + length
                {
                    break;
                }
            }
            *captured_for_server.lock().expect("capture lock") = request;
            match reply {
                ThreeBranchLoopbackReply::Disconnect => {}
                ThreeBranchLoopbackReply::Http { status, body } => {
                    let reason = match status {
                        200 => "OK",
                        401 => "Unauthorized",
                        _ => "Error",
                    };
                    let head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(head.as_bytes())?;
                    stream.write_all(&body)?;
                }
            }
            Ok(())
        });

        let profile = real_profile_with_endpoint(FRESH_BATCH_MODEL, &endpoint, None);
        let material_digest = digest_bytes(format!("c1r4-{case_name}-material").as_bytes());
        let approval =
            real_approval(&profile, &material_digest, &digest_bytes(b"study")).expect("approval");
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            profile.clone(),
            format!("synthetic-c1r4-{case_name}-credential"),
            FRESH_BATCH_RESPONSE_ALIAS,
        );
        let error = execute_real_decision(
            &root,
            1,
            &mut branches[0],
            prepared,
            &ledger,
            &transport,
            &profile,
            &approval,
            &material_digest,
            &root.join("provider"),
        )
        .expect_err("fault must stop the batch");
        if let Err(profile_error) = profile.validate() {
            eprintln!(
                "G3 loopback {case_name}: profile validation={}",
                profile_error.code()
            );
        }
        let snapshot = ledger.snapshot().expect("ledger snapshot");
        eprintln!(
            "G3 loopback {case_name}: error={}, slot={}, batch={}, reserved={}, started={}, posts={}",
            error.code(),
            snapshot["slots"][0]["state"],
            snapshot["state"],
            snapshot["reserved_attempt_count"],
            snapshot["transport_started_count"],
            snapshot["actual_post_count"],
        );
        server.finish().expect("loopback worker completion");
        let request = captured.lock().expect("capture lock").clone();
        let split = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("request header");
        let header_text = String::from_utf8(request[..split].to_vec()).expect("ascii headers");
        let mut headers = std::collections::BTreeMap::new();
        for line in header_text.lines().skip(1) {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        assert_eq!(
            headers.get("authorization").map(String::as_str),
            Some(format!("Bearer synthetic-c1r4-{case_name}-credential").as_str())
        );
        assert!(!headers.contains_key("x-wp4ab-test-nonce"));
        let request_body = &request[split + 4..];
        assert_eq!(request_body, expected_request_body.as_slice());
        assert_eq!(snapshot["state"], expected_batch_state);
        assert_eq!(snapshot["slots"][0]["state"], expected_slot_state);
        assert_eq!(snapshot["actual_post_count"], 1);
        assert_eq!(snapshot["reserved_attempt_count"], 1);
        assert_eq!(snapshot["transport_started_count"], 1);
        let evidence = json!({
            "case": case_name,
            "error_code": error.code(),
            "accepted_connections": *accepted.lock().expect("accepted lock"),
            "authorization_header": headers.get("authorization"),
            "test_nonce_header_absent": !headers.contains_key("x-wp4ab-test-nonce"),
            "request_body_sha256": digest_bytes(request_body),
            "request_body_bytes": request_body.len(),
            "ledger": snapshot,
        });
        let _ = fs::remove_dir_all(root);
        evidence
    }

    #[test]
    fn model_task_projects_actual_forked_view_without_host_identity() {
        let view = json!({
            "Actor": {
                "identity": {"actor_id":"npc-b","location_id":"hall","kind":"npc"},
                "perceived_items": {"key-unique":{"owner_id":"hall","quantity":"1"}},
                "known_rules": ["help is allowed", "block is allowed", "control is not a branch label"],
                "view_token": "opaque-view-token",
                "world_identity": {"branch_id":"branch-g3-c1-help"},
                "foreign_actor_secret": "do-not-send"
            }
        });
        let task = decision_task(&view, 1).expect("task");
        assert_eq!(task["goal"]["goal_id"], "goal-reach-reading-room-with-key");
        assert!(task.get("request_id").is_none());
        assert!(
            task["visible_actor_view"]["Actor"]
                .get("view_token")
                .is_none()
        );
        assert!(
            task["visible_actor_view"]["Actor"]
                .get("world_identity")
                .is_none()
        );
        assert!(
            task["visible_actor_view"]["Actor"]
                .get("foreign_actor_secret")
                .is_none()
        );
        assert!(task.to_string().contains("help"));
        assert!(task.to_string().contains("block"));
        assert!(task.to_string().contains("control"));
    }

    #[test]
    fn provider_body_guard_is_structural_and_shared() {
        let view = json!({
            "Actor": {
                "identity": {"actor_id":"npc-b","location_id":"hall"},
                "known_rules": ["help/block/control are ordinary visible words"],
                "perceived_items": {"key-unique":{"owner_id":"hall","quantity":"1"}},
                "world_identity": {"branch_id":"branch-g3-c1-control"}
            }
        });
        let (_task, body) = build_shared_provider_body("offline-g3-c1-spy", &view, 1)
            .expect("shared provider body");
        let task = validate_shared_provider_body(&body, "offline-g3-c1-spy").expect("body guard");
        assert!(task.to_string().contains("help/block/control"));
        assert!(task.get("request_id").is_none());
        assert!(
            task["visible_actor_view"]["Actor"]
                .get("world_identity")
                .is_none()
        );

        let mut invalid: Value = serde_json::from_slice(&body).expect("json body");
        let user_text = invalid["messages"][1]["content"]
            .as_str()
            .expect("user content")
            .to_owned();
        let mut invalid_task: Value = serde_json::from_str(&user_text).expect("task json");
        invalid_task["request_id"] = json!("g3-c1-help-window-01");
        invalid["messages"][1]["content"] = json!(
            String::from_utf8(canonical_json(&invalid_task).expect("canonical task"))
                .expect("utf8")
        );
        let invalid_body = canonical_json(&invalid).expect("canonical body");
        assert_eq!(
            validate_shared_provider_body(&invalid_body, "offline-g3-c1-spy")
                .expect_err("request id must be rejected")
                .code(),
            "G3_C1_MODEL_TASK_HOST_METADATA"
        );
    }

    #[test]
    fn provider_body_has_fixed_model_and_hard_sampling_bounds() {
        let view = json!({
            "Actor": {
                "identity": {"actor_id":"npc-b","location_id":"hall"},
                "perceived_items": {"key-unique":{"owner_id":"hall","quantity":"1"}}
            }
        });
        let (_task, body) = build_shared_provider_body(THREE_BRANCH_APPROVED_MODEL, &view, 1)
            .expect("approved body");
        let body_value: Value = serde_json::from_slice(&body).expect("body json");
        assert_eq!(body_value["model"], THREE_BRANCH_APPROVED_MODEL);
        assert_eq!(body_value["temperature"], 0);
        assert_eq!(body_value["max_tokens"], THREE_BRANCH_MAX_COMPLETION_TOKENS);
        assert_eq!(
            build_shared_provider_body("cn:deepseek-v4.1-flash", &view, 1)
                .expect_err("model substitution must fail")
                .code(),
            "G3_C1_MODEL_BODY_PROFILE_MISMATCH"
        );
    }

    #[test]
    fn nested_private_sentinel_is_rejected_but_outer_unknown_fields_do_not_change_task() {
        let base = json!({
            "Actor": {
                "identity": {"actor_id":"npc-b","location_id":"hall"},
                "memory_items": [],
                "perceived_items": {"key-unique":{"owner_id":"hall","quantity":"1"}}
            },
            "foreign_actor_secret": "must-not-enter"
        });
        let mut with_nested_secret = base.clone();
        with_nested_secret["Actor"]["memory_items"] =
            json!([{"foreign_actor_secret":"private-npc-c-value"}]);
        let base_task = decision_task(&base, 1).expect("base task");
        assert_eq!(base_task, decision_task(&base, 1).expect("stable task"));
        assert_eq!(
            decision_task(&with_nested_secret, 1)
                .expect_err("nested private field must fail closed")
                .code(),
            "ACTOR_VIEW_RESERVED_FIELD"
        );
        assert!(!base_task.to_string().contains("must-not-enter"));
    }

    #[test]
    fn offline_protocol_fixture_covers_normal_and_fail_closed_cases() {
        let fixture = offline_protocol_cases().expect("protocol fixture");
        assert_eq!(fixture["pass"], true);
        assert_eq!(fixture["cases"].as_array().unwrap().len(), 9);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r3_real_profile_never_uses_test_nonce_for_authentication() {
        assert_eq!(
            THREE_BRANCH_LIVE_BATCH_ID,
            "G3-C1R4-20261127-FRESH-BATCH-005"
        );
        assert_eq!(FRESH_BATCH_MODEL, THREE_BRANCH_APPROVED_MODEL);
        assert!(real_profile(FRESH_BATCH_MODEL).test_permit_nonce.is_none());
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r4_fresh_batch_contract_is_exactly_one_8192_token_batch() {
        assert_eq!(
            THREE_BRANCH_LIVE_BATCH_ID,
            "G3-C1R4-20261127-FRESH-BATCH-005"
        );
        assert_eq!(THREE_BRANCH_MAX_COMPLETION_TOKENS, 8192);
        let profile = real_profile(FRESH_BATCH_MODEL);
        assert_eq!(profile.provider_alias, "workbuddy2api-local-g3-c1r4");
        assert_eq!(profile.limits.max_completion_tokens, 8192);
        let approval = real_approval(
            &profile,
            &digest_bytes(b"c1r4-material"),
            &digest_bytes(b"c1r4-study"),
        )
        .expect("approval");
        assert_eq!(approval.limits.max_completion_tokens, 8192);
        let (_task, body_bytes) = build_shared_provider_body(
            FRESH_BATCH_MODEL,
            &json!({
                "Actor": {
                    "identity": {"actor_id":"npc-b","location_id":"hall"},
                    "perceived_items": {"key-unique":{"owner_id":"hall","quantity":"1"}}
                }
            }),
            1,
        )
        .expect("body");
        let body: Value = serde_json::from_slice(&body_bytes).expect("body json");
        assert_eq!(body["max_tokens"], 8192);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r3_real_reqwest_path_sends_bearer_and_persists_decision_evidence() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let root = std::env::temp_dir().join(format!(
            "g3-c1r4-real-path-{}-{}",
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        fs::create_dir_all(&root).expect("root");
        let mut branches = create_real_branches(&root).expect("branches");
        let prepared = prepare_real_decision(&branches[0], 1, FRESH_BATCH_MODEL)
            .expect("prepared frozen body");
        let expected_request_body = prepared.request.body.clone();
        let ledger_path = root.join("state").join("wp4ab_g3_c1r4_real_ledger.sqlite");
        let ledger = ThreeBranchSendLedger::open_new(
            &ledger_path,
            THREE_BRANCH_LIVE_BATCH_ID,
            FRESH_BATCH_SLOT_COUNT,
        )
        .expect("ledger");
        ledger.freeze(&prepared, 1).expect("freeze");
        write_real_wave_freeze(&root, 1, std::slice::from_ref(&prepared), &ledger)
            .expect("freeze evidence");

        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().expect("address")
        );
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_for_server = Arc::clone(&captured);
        let content = json!({
            "kind": "act",
            "action": {"kind":"WAIT","duration_ms":1}
        })
        .to_string();
        let response = json!({
            "id": "c1r4-local-response-1",
            "model": FRESH_BATCH_RESPONSE_ALIAS,
            "choices": [{
                "message": {"role":"assistant","content":content},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 2}
        })
        .to_string();
        let response_bytes = response.as_bytes().to_vec();
        let server = bounded_loopback::spawn(listener, move |mut stream| {
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let mut body_start = None;
            let mut content_length = None;
            loop {
                let count = stream.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
                if body_start.is_none() {
                    if let Some(split) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        body_start = Some(split + 4);
                        let header = String::from_utf8_lossy(&request[..split]);
                        content_length = header.lines().find_map(|line| {
                            line.split_once(':').and_then(|(name, value)| {
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                        });
                    }
                }
                if let (Some(start), Some(length)) = (body_start, content_length)
                    && request.len() >= start + length
                {
                    break;
                }
            }
            *captured_for_server.lock().expect("capture lock") = request;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_bytes.len()
            );
            stream.write_all(head.as_bytes())?;
            stream.write_all(&response_bytes)?;
            Ok(())
        });

        let profile = real_profile_with_endpoint(FRESH_BATCH_MODEL, &endpoint, None);
        let material_digest = digest_bytes(b"c1r4-local-synthetic-fixture");
        let approval =
            real_approval(&profile, &material_digest, &digest_bytes(b"study")).expect("approval");
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            profile.clone(),
            "synthetic-c1r4-credential".into(),
            FRESH_BATCH_RESPONSE_ALIAS,
        );
        let result = execute_real_decision(
            &root,
            1,
            &mut branches[0],
            prepared,
            &ledger,
            &transport,
            &profile,
            &approval,
            &material_digest,
            &root.join("provider"),
        )
        .expect("real local path");
        server.finish().expect("loopback worker completion");
        let request = captured.lock().expect("capture lock").clone();
        let split = request
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("request header");
        let header_text = String::from_utf8(request[..split].to_vec()).expect("ascii headers");
        let mut headers = std::collections::BTreeMap::new();
        for line in header_text.lines().skip(1) {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        assert_eq!(
            headers.get("authorization").map(String::as_str),
            Some("Bearer synthetic-c1r4-credential")
        );
        assert!(!headers.contains_key("x-wp4ab-test-nonce"));
        let request_body = &request[split + 4..];
        assert_eq!(request_body, expected_request_body.as_slice());
        let expected_content_length = expected_request_body.len().to_string();
        assert_eq!(
            headers.get("content-length").map(String::as_str),
            Some(expected_content_length.as_str())
        );
        let snapshot = ledger.snapshot().expect("ledger snapshot");
        assert_eq!(snapshot["transport_started_count"], 1);
        assert_eq!(snapshot["captured_http_response_count"], 1);
        assert_eq!(snapshot["unknown_send_count"], 0);
        assert_eq!(snapshot["slots"][0]["state"], "RESPONSE_RECEIVED");
        assert_eq!(result["real_model_call"], true);
        let branch_path = branches[0].path.clone();
        let read_only = Runtime::open_read_only(&branch_path).expect("reopen read-only");
        read_only.validate().expect("reopen validation");
        drop(read_only);
        let reopened = Runtime::open(&branch_path).expect("reopen runtime");
        assert_eq!(
            reopened.status().expect("reopen status").head_seq,
            result["post_head_seq"].as_u64().expect("post head")
        );
        drop(reopened);
        if let Ok(evidence_dir) = std::env::var("G3_C1R4_LOCAL_EVIDENCE_DIR") {
            let evidence_dir = PathBuf::from(evidence_dir);
            fs::create_dir_all(&evidence_dir).expect("evidence dir");
            write_json(
                &evidence_dir.join("real_reqwest_socket_capture.json"),
                &json!({
                    "schema_version": "g3.c1r4.real-path-test-evidence/1",
                    "accepted_connections": 1,
                    "authorization_bearer_asserted": true,
                    "test_nonce_header_absent": true,
                    "request_body_sha256": digest_bytes(request_body),
                    "request_body_bytes": request_body.len(),
                    "raw_response_sha256": digest_bytes(response.as_bytes()),
                    "response_content_sha256": result["content_sha256"],
                    "ledger": snapshot,
                    "decision": result
                }),
            )
            .expect("evidence");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r4_idle_response_has_no_phantom_authority_event_range() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let root = std::env::temp_dir().join(format!(
            "g3-c1r4-idle-path-{}-{}",
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        fs::create_dir_all(&root).expect("root");
        let mut branches = create_real_branches(&root).expect("branches");
        let prepared = prepare_real_decision(&branches[0], 1, FRESH_BATCH_MODEL)
            .expect("prepared frozen body");
        let ledger_path = root.join("state").join("wp4ab_g3_c1r4_real_ledger.sqlite");
        let ledger = ThreeBranchSendLedger::open_new(
            &ledger_path,
            THREE_BRANCH_LIVE_BATCH_ID,
            FRESH_BATCH_SLOT_COUNT,
        )
        .expect("ledger");
        ledger.freeze(&prepared, 1).expect("freeze");
        write_real_wave_freeze(&root, 1, std::slice::from_ref(&prepared), &ledger)
            .expect("freeze evidence");

        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().expect("address")
        );
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_for_server = Arc::clone(&captured);
        let response = json!({
            "id": "c1r4-idle-response-1",
            "model": FRESH_BATCH_RESPONSE_ALIAS,
            "choices": [{
                "message": {"role":"assistant","content":"{\"kind\":\"idle\"}"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 2}
        })
        .to_string();
        let response_bytes = response.as_bytes().to_vec();
        let server = bounded_loopback::spawn(listener, move |mut stream| {
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let count = stream.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            *captured_for_server.lock().expect("capture lock") = request;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_bytes.len()
            );
            stream.write_all(head.as_bytes())?;
            stream.write_all(&response_bytes)?;
            Ok(())
        });

        let profile = real_profile_with_endpoint(FRESH_BATCH_MODEL, &endpoint, None);
        let material_digest = digest_bytes(b"c1r4-idle-synthetic-fixture");
        let approval =
            real_approval(&profile, &material_digest, &digest_bytes(b"study")).expect("approval");
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            profile.clone(),
            "synthetic-c1r4-idle-credential".into(),
            FRESH_BATCH_RESPONSE_ALIAS,
        );
        let before_head = prepared.pre_head_seq;
        let result = execute_real_decision(
            &root,
            1,
            &mut branches[0],
            prepared,
            &ledger,
            &transport,
            &profile,
            &approval,
            &material_digest,
            &root.join("provider"),
        )
        .expect("idle local path");
        server.finish().expect("loopback worker completion");
        assert_eq!(result["authority_receipt_present"], false);
        assert_eq!(result["authority_event_range"], json!([]));
        assert_eq!(result["pre_head_seq"], result["post_head_seq"]);
        assert_eq!(result["pre_head_seq"], before_head);
        assert!(!captured.lock().expect("capture lock").is_empty());
        let snapshot = ledger.snapshot().expect("ledger snapshot");
        assert_eq!(snapshot["slots"][0]["state"], "RESPONSE_RECEIVED");
        assert_eq!(snapshot["slots"][0]["raw_response_bytes"], response.len());
        assert_eq!(
            snapshot["slots"][0]["content_bytes"],
            br#"{"kind":"idle"}"#.len()
        );
        let branch_path = branches[0].path.clone();
        let read_only = Runtime::open_read_only(&branch_path).expect("reopen idle read-only");
        read_only.validate().expect("reopen idle validation");
        drop(read_only);
        let reopened = Runtime::open(&branch_path).expect("reopen idle runtime");
        assert_eq!(
            reopened.status().expect("reopen idle status").head_seq,
            before_head
        );
        drop(reopened);
        if let Ok(evidence_dir) = std::env::var("G3_C1R4_LOCAL_EVIDENCE_DIR") {
            let evidence_dir = PathBuf::from(evidence_dir);
            fs::create_dir_all(&evidence_dir).expect("evidence dir");
            write_json(
                &evidence_dir.join("idle_authority_range.json"),
                &json!({
                    "schema_version": "g3.c1r4.idle-authority-range/1",
                    "accepted_connections": 1,
                    "authority_receipt_present": false,
                    "authority_event_range": [],
                    "ledger": snapshot,
                    "decision": result
                }),
            )
            .expect("idle evidence");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r4_loopback_fault_matrix_uses_g3_permit_transport_and_ledger() {
        let empty_length = br#"{"id":"empty-length","model":"hy4-flash-free","choices":[{"message":{"role":"assistant","content":""},"finish_reason":"length"}],"usage":{"prompt_tokens":692,"completion_tokens":512,"completion_tokens_details":{"reasoning_tokens":512}}}"#.to_vec();
        let invalid_v2 = br#"{"kind":"act","action":{"kind":"MOVE"}}"#.to_vec();
        let cases = vec![
            (
                "empty_length_200",
                ThreeBranchLoopbackReply::Http {
                    status: 200,
                    body: empty_length,
                },
                "HTTP_RESPONSE_REJECTED",
                "STOPPED_PROVIDER_ERROR",
            ),
            (
                "unauthorized_401",
                ThreeBranchLoopbackReply::Http {
                    status: 401,
                    body: br#"{"error":"invalid_api_key"}"#.to_vec(),
                },
                "HTTP_RESPONSE_REJECTED",
                "STOPPED_PROVIDER_ERROR",
            ),
            (
                "malformed_outer",
                ThreeBranchLoopbackReply::Http {
                    status: 200,
                    body: b"{not-json".to_vec(),
                },
                "HTTP_RESPONSE_REJECTED",
                "STOPPED_PROVIDER_ERROR",
            ),
            (
                "invalid_model_decision_v2",
                ThreeBranchLoopbackReply::Http {
                    status: 200,
                    body: json!({
                        "id": "invalid-v2",
                        "model": FRESH_BATCH_RESPONSE_ALIAS,
                        "choices": [{"message":{"role":"assistant","content":String::from_utf8(invalid_v2).expect("utf8")},"finish_reason":"stop"}],
                        "usage": {"prompt_tokens":1,"completion_tokens":1}
                    })
                    .to_string()
                    .into_bytes(),
                },
                "PROTOCOL_INVALID",
                "STOPPED_PROTOCOL_INVALID",
            ),
            (
                "dropped_connection",
                ThreeBranchLoopbackReply::Disconnect,
                "OUTCOME_UNKNOWN",
                "STOPPED_UNKNOWN",
            ),
        ];
        let mut evidence = Vec::new();
        for (case_name, reply, slot_state, batch_state) in cases {
            let started = std::time::Instant::now();
            eprintln!("G3 loopback {case_name}: start");
            evidence.push(run_three_branch_loopback_error_case(
                case_name,
                reply,
                slot_state,
                batch_state,
            ));
            eprintln!("G3 loopback {case_name}: end ({:?})", started.elapsed());
        }
        if let Ok(evidence_dir) = std::env::var("G3_C1R4_LOCAL_EVIDENCE_DIR") {
            let evidence_dir = PathBuf::from(evidence_dir);
            fs::create_dir_all(&evidence_dir).expect("evidence dir");
            write_json(
                &evidence_dir.join("loopback_fault_matrix.json"),
                &json!({
                    "schema_version": "g3.c1r4.loopback-fault-matrix/1",
                    "synthetic_only": true,
                    "cases": evidence
                }),
            )
            .expect("fault matrix evidence");
        }
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r4_stale_head_and_invalid_permit_or_body_never_reserve_or_connect() {
        use std::net::TcpListener;
        use std::time::Duration;

        let cases = ["stale_head", "invalid_permit", "invalid_frozen_body"];
        let mut evidence = Vec::new();
        for case_name in cases {
            let root = std::env::temp_dir().join(format!(
                "g3-c1r4-pre-send-{}-{}-{}",
                case_name,
                std::process::id(),
                real_unix_seconds().expect("clock")
            ));
            fs::create_dir_all(&root).expect("root");
            let mut branches = create_real_branches(&root).expect("branches");
            let prepared = prepare_real_decision(&branches[0], 1, FRESH_BATCH_MODEL)
                .expect("prepared frozen body");
            let ledger_path = root.join("state").join("wp4ab_g3_c1r4_real_ledger.sqlite");
            let ledger = ThreeBranchSendLedger::open_new(
                &ledger_path,
                THREE_BRANCH_LIVE_BATCH_ID,
                FRESH_BATCH_SLOT_COUNT,
            )
            .expect("ledger");
            ledger.freeze(&prepared, 1).expect("freeze");
            write_real_wave_freeze(&root, 1, std::slice::from_ref(&prepared), &ledger)
                .expect("freeze evidence");
            if case_name == "invalid_frozen_body" {
                fs::write(
                    root.join("frozen_requests")
                        .join("wave-1-HELP01.request.json"),
                    b"{}",
                )
                .expect("mutate frozen body");
            }
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let endpoint = format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().expect("address")
            );
            // The observer keeps watching until this attempt has finished, so
            // the zero-connection assertion below covers the whole decision
            // instead of one fixed poll window, and a breached budget fails the
            // test instead of reporting a silent zero.  The budget is a
            // backstop well above the slowest observed attempt, so the observer
            // is never the reason a healthy run fails.
            let observer = bounded_loopback::Observer::start(listener, Duration::from_secs(120));
            let profile = real_profile_with_endpoint(FRESH_BATCH_MODEL, &endpoint, None);
            let approved_material = digest_bytes(b"approved-material");
            let approval = real_approval(&profile, &approved_material, &digest_bytes(b"study"))
                .expect("approval");
            if case_name == "stale_head" {
                let branch = &mut branches[0];
                let current_sim_time_ms = branch.runtime.status().expect("status").sim_time_ms;
                advance_with_wait(
                    &mut branch.runtime,
                    &branch.binding,
                    current_sim_time_ms.saturating_add(1),
                    &mut branch.log,
                    "c1r4-stale-head",
                )
                .expect("advance branch");
            }
            let transport = HttpModelTransport::new_with_approved_research_label_variant(
                profile.clone(),
                format!("synthetic-c1r4-{case_name}-credential"),
                FRESH_BATCH_RESPONSE_ALIAS,
            );
            let wrong_material = digest_bytes(b"different-material");
            let execution_material = if case_name == "invalid_permit" {
                &wrong_material
            } else {
                &approved_material
            };
            let error = execute_real_decision(
                &root,
                1,
                &mut branches[0],
                prepared,
                &ledger,
                &transport,
                &profile,
                &approval,
                execution_material,
                &root.join("provider"),
            )
            .expect_err("pre-send guard must reject");
            let accepted = observer.finish().expect("pre-send listener observer");
            let snapshot = ledger.snapshot().expect("ledger snapshot");
            assert_eq!(accepted, 0);
            assert_eq!(snapshot["state"], "FROZEN");
            assert_eq!(snapshot["actual_post_count"], 0);
            assert_eq!(snapshot["reserved_attempt_count"], 0);
            assert_eq!(snapshot["transport_started_count"], 0);
            let expected_error = match case_name {
                "stale_head" => "G3_C1R_RUNTIME_PRECONDITION_CHANGED",
                "invalid_permit" => "LOCAL_PRE_SEND_REJECTED",
                _ => "G3_C1R_FROZEN_REQUEST_MISMATCH",
            };
            assert_eq!(error.code(), expected_error);
            evidence.push(json!({
                "case": case_name,
                "error_code": error.code(),
                "accepted_connections": accepted,
                "ledger": snapshot
            }));
            let _ = fs::remove_dir_all(root);
        }
        if let Ok(evidence_dir) = std::env::var("G3_C1R4_LOCAL_EVIDENCE_DIR") {
            let evidence_dir = PathBuf::from(evidence_dir);
            fs::create_dir_all(&evidence_dir).expect("evidence dir");
            write_json(
                &evidence_dir.join("pre_send_guard_matrix.json"),
                &json!({
                    "schema_version": "g3.c1r4.pre-send-guard-matrix/1",
                    "cases": evidence
                }),
            )
            .expect("pre-send evidence");
        }
    }

    // The fixtures must report a bounded socket failure through the worker
    // result with its phase instead of panicking inside the worker thread.
    // Neither property is observable from a single runtime case, so the source
    // shape is pinned; the literals are assembled so this test cannot match its
    // own text.
    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn loopback_fixture_socket_failures_stay_in_the_worker_result() {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/three_branch_study.rs"),
        )
        .expect("fixture source");
        for forbidden in [
            concat!(".expect(", "\"request bytes\"", ")"),
            concat!(".expect(", "\"response header\"", ")"),
            concat!(".expect(", "\"response body\"", ")"),
        ] {
            assert!(
                !source.contains(forbidden),
                "G3 loopback fixtures must propagate socket failures through the \
                 bounded worker result instead of using {forbidden}"
            );
        }
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r3_local_permit_rejection_happens_before_ledger_reservation() {
        let root = std::env::temp_dir().join(format!(
            "g3-c1r4-pre-send-reject-{}-{}",
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        fs::create_dir_all(&root).expect("root");
        let mut branches = create_real_branches(&root).expect("branches");
        let prepared = prepare_real_decision(&branches[0], 1, FRESH_BATCH_MODEL).expect("prepared");
        let ledger_path = root.join("state").join("wp4ab_g3_c1r4_real_ledger.sqlite");
        let ledger = ThreeBranchSendLedger::open_new(
            &ledger_path,
            THREE_BRANCH_LIVE_BATCH_ID,
            FRESH_BATCH_SLOT_COUNT,
        )
        .expect("ledger");
        ledger.freeze(&prepared, 1).expect("freeze");
        write_real_wave_freeze(&root, 1, std::slice::from_ref(&prepared), &ledger)
            .expect("freeze evidence");
        let profile = real_profile(FRESH_BATCH_MODEL);
        let approved_material = digest_bytes(b"approved-material");
        let approval =
            real_approval(&profile, &approved_material, &digest_bytes(b"study")).expect("approval");
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            profile.clone(),
            "synthetic-c1r4-credential".into(),
            FRESH_BATCH_RESPONSE_ALIAS,
        );
        let error = execute_real_decision(
            &root,
            1,
            &mut branches[0],
            prepared,
            &ledger,
            &transport,
            &profile,
            &approval,
            &digest_bytes(b"different-material"),
            &root.join("provider"),
        )
        .expect_err("material mismatch must stop before reserve");
        assert_eq!(error.code(), "LOCAL_PRE_SEND_REJECTED");
        let snapshot = ledger.snapshot().expect("snapshot");
        assert_eq!(snapshot["state"], "FROZEN");
        assert_eq!(snapshot["actual_post_count"], 0);
        assert_eq!(snapshot["reserved_attempt_count"], 0);
        assert_eq!(snapshot["transport_started_count"], 0);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    fn test_ledger_with_slot(label: &str) -> (ThreeBranchSendLedger, PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "g3-c1r2-ledger-{}-{}-{}.sqlite",
            label,
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        let ledger = ThreeBranchSendLedger::open_new(&path, "test-batch", 1).expect("ledger");
        let connection = ledger.connection().expect("schema");
        connection
            .execute(
                "INSERT INTO g3_c1_real_slots(batch_id,slot,wave,branch,window,request_digest,request_bytes,pre_head_seq,pre_head_digest,state) VALUES ('test-batch','HELP01',1,'help',1,'sha256:test',10,0,'sha256:head','FROZEN')",
                [],
            )
            .expect("slot");
        (ledger, path)
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn captured_http_error_is_terminal_and_not_rewritable_or_retriable() {
        let (ledger, path) = test_ledger_with_slot("http401");
        ledger.reserve("HELP01").expect("reserve");
        let capture = TransportResponseCapture::new(
            "call-1",
            "sha256:req",
            401,
            "application/json",
            br#"{"error":"invalid_api_key"}"#.to_vec(),
        );
        ledger
            .record_transport_capture("HELP01", &capture, "HTTP_RESPONSE_REJECTED")
            .expect("capture");
        let snapshot = ledger.snapshot().expect("snapshot");
        assert_eq!(snapshot["state"], "STOPPED_PROVIDER_ERROR");
        assert_eq!(snapshot["captured_http_response_count"], 1);
        assert_eq!(snapshot["unknown_send_count"], 0);
        assert!(ledger.reserve("HELP01").is_err());
        assert!(
            ledger
                .record_transport_capture("HELP01", &capture, "HTTP_RESPONSE_REJECTED")
                .is_err()
        );
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r4_ledger_separates_raw_response_and_visible_content_evidence() {
        let (ledger, path) = test_ledger_with_slot("raw-content");
        ledger.reserve("HELP01").expect("reserve");
        let raw = br#"{"id":"raw-1","choices":[{"message":{"content":"{\"kind\":\"idle\"}"}}]}"#;
        let content = br#"{"kind":"idle"}"#;
        let result = ProviderResult::mock_with_raw_body(
            "call-raw-content",
            "sha256:req",
            FRESH_BATCH_MODEL,
            raw.to_vec(),
            content.to_vec(),
            crate::ProviderUsage::default(),
        )
        .expect("provider result");
        ledger
            .record_result("HELP01", "RESPONSE_RECEIVED", Some(&result), None, None)
            .expect("result");
        let slot = &ledger.snapshot().expect("snapshot")["slots"][0];
        assert_eq!(slot["raw_response_digest"], digest_bytes(raw));
        assert_eq!(slot["raw_response_bytes"], raw.len());
        assert_eq!(slot["content_digest"], digest_bytes(content));
        assert_eq!(slot["content_bytes"], content.len());
        assert!(slot.get("response_digest").is_none());
        assert!(slot.get("response_bytes").is_none());
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn true_no_response_is_unknown_and_terminal() {
        let (ledger, path) = test_ledger_with_slot("unknown");
        ledger.reserve("HELP01").expect("reserve");
        ledger
            .record_result("HELP01", "OUTCOME_UNKNOWN", None, None, Some("TIMEOUT"))
            .expect("unknown");
        let snapshot = ledger.snapshot().expect("snapshot");
        assert_eq!(snapshot["state"], "STOPPED_UNKNOWN");
        assert_eq!(snapshot["captured_http_response_count"], 0);
        assert_eq!(snapshot["unknown_send_count"], 1);
        assert!(ledger.reserve("HELP01").is_err());
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn result_and_counter_update_roll_back_together_on_sqlite_failure() {
        let (ledger, path) = test_ledger_with_slot("atomic-result");
        ledger.reserve("HELP01").expect("reserve");
        {
            let connection = ledger.connection().expect("connection");
            connection
                .execute_batch(
                    "CREATE TRIGGER fail_batch_result_update BEFORE UPDATE OF unknown_send_count ON g3_c1_real_batches BEGIN SELECT RAISE(ABORT, 'injected result failure'); END;",
                )
                .expect("fault trigger");
        }
        assert_eq!(
            ledger
                .record_result("HELP01", "OUTCOME_UNKNOWN", None, None, Some("TIMEOUT"))
                .expect_err("injected failure")
                .code(),
            "G3_C1_LEDGER_WRITE_FAILED"
        );
        let snapshot = ledger.snapshot().expect("snapshot");
        assert_eq!(snapshot["slots"][0]["state"], "SEND_ATTEMPTED");
        assert_eq!(snapshot["captured_http_response_count"], 0);
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r4_capture_and_counter_update_roll_back_together_on_sqlite_failure() {
        let (ledger, path) = test_ledger_with_slot("atomic-capture");
        ledger.reserve("HELP01").expect("reserve");
        {
            let connection = ledger.connection().expect("connection");
            connection
                .execute_batch(
                    "CREATE TRIGGER fail_batch_capture BEFORE UPDATE OF captured_http_response_count ON g3_c1_real_batches BEGIN SELECT RAISE(ABORT, 'injected capture failure'); END;",
                )
                .expect("fault trigger");
        }
        let capture = TransportResponseCapture::new(
            "capture-failure",
            "sha256:req",
            401,
            "application/json",
            br#"{"error":"invalid_api_key"}"#.to_vec(),
        );
        assert_eq!(
            ledger
                .record_transport_capture("HELP01", &capture, "HTTP_RESPONSE_REJECTED")
                .expect_err("injected capture failure")
                .code(),
            "G3_C1_LEDGER_WRITE_FAILED"
        );
        let snapshot = ledger.snapshot().expect("snapshot");
        assert_eq!(snapshot["state"], "SEND_ATTEMPTED");
        assert_eq!(snapshot["slots"][0]["state"], "SEND_ATTEMPTED");
        assert_eq!(snapshot["captured_http_response_count"], 0);
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn reserve_rejects_completed_batch_without_reentry() {
        let (ledger, path) = test_ledger_with_slot("completed-reentry");
        {
            let connection = ledger.connection().expect("connection");
            connection
                .execute(
                    "UPDATE g3_c1_real_batches SET state='COMPLETED' WHERE batch_id='test-batch'",
                    [],
                )
                .expect("complete batch");
        }
        assert_eq!(
            ledger
                .reserve("HELP01")
                .expect_err("completed reentry")
                .code(),
            "G3_C1_LEDGER_TERMINAL"
        );
        let snapshot = ledger.snapshot().expect("snapshot");
        assert_eq!(snapshot["state"], "COMPLETED");
        assert_eq!(snapshot["reserved_attempt_count"], 0);
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn stop_manifest_preserves_existing_terminal_protocol_state() {
        let root = std::env::temp_dir().join(format!(
            "g3-c1r4-stop-manifest-{}-{}",
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        fs::create_dir_all(&root).expect("root");
        let (ledger, path) = test_ledger_with_slot("stop-manifest-terminal");
        ledger
            .connection()
            .expect("connection")
            .execute(
                "UPDATE g3_c1_real_batches SET state='STOPPED_PROTOCOL_INVALID' WHERE batch_id='test-batch'",
                [],
            )
            .expect("terminal state");
        let stop = real_stop_manifest(
            &root,
            Some(&ledger),
            "PROTOCOL_INVALID",
            "preserve terminal state",
            &json!({"local_gate_ok": true}),
            1,
        )
        .expect("stop manifest");
        assert_eq!(stop["status"], "STOP_NO_POST_RETRY");
        assert_eq!(
            ledger.snapshot().expect("snapshot")["state"],
            "STOPPED_PROTOCOL_INVALID"
        );
        assert!(root.join("live_stop.json").is_file());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn c1r4_stop_manifest_preserves_existing_terminal_provider_error_state() {
        let root = std::env::temp_dir().join(format!(
            "g3-c1r4-stop-manifest-provider-error-{}-{}",
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        fs::create_dir_all(&root).expect("root");
        let (ledger, path) = test_ledger_with_slot("stop-manifest-provider-error");
        ledger.reserve("HELP01").expect("reserve");
        let capture = TransportResponseCapture::new(
            "provider-error",
            "sha256:req",
            200,
            "application/json",
            br#"{"choices":[{"finish_reason":"length","message":{"content":""}}]}"#.to_vec(),
        );
        ledger
            .record_transport_capture("HELP01", &capture, "INVALID_PROVIDER_RESPONSE")
            .expect("provider error");
        let stop = real_stop_manifest(
            &root,
            Some(&ledger),
            "INVALID_PROVIDER_RESPONSE",
            "preserve provider terminal state",
            &json!({"local_gate_ok": true}),
            1,
        )
        .expect("stop manifest");
        assert_eq!(stop["status"], "STOP_NO_POST_RETRY");
        assert_eq!(
            ledger.snapshot().expect("snapshot")["state"],
            "STOPPED_PROVIDER_ERROR"
        );
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_file(path);
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn prior_release_source_manifest_cannot_authorize_current_sources() {
        let root = std::env::temp_dir().join(format!(
            "three-branch-stale-source-{}-{}",
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        let offline_dir = root.join("offline");
        fs::create_dir_all(&offline_dir).expect("offline directory");
        let offline_gate = offline_dir.join("offline_gate.json");
        let crosswalk = root.join("crosswalk.json");
        let local_proof = root.join("synthetic-local-proof.json");
        let envelope_path = root.join("release.json");
        let pin_path = root.join("release.pin.json");
        for path in [&offline_gate, &crosswalk] {
            write_json(path, &json!({})).expect("synthetic release input");
        }
        write_json(
            &local_proof,
            &json!({
                "schema_version": "g3.c1r4.local-proof/1",
                "status": "PASS",
                "all_commands_pass": true,
                "socket_evidence": {
                    "bearer_header_asserted": true,
                    "test_nonce_header_absent": true
                }
            }),
        )
        .expect("synthetic local proof");

        let mut envelope = write_three_branch_release_envelope(
            &envelope_path,
            &offline_gate,
            &crosswalk,
            &local_proof,
        )
        .expect("current release envelope");
        verify_fresh_batch_release_envelope(
            &envelope_path,
            &offline_gate,
            &crosswalk,
            &local_proof,
        )
        .expect("current release material matches");

        // A prior envelope can be correctly hashed and match its separate
        // pin while identifying a different source tree.
        let source = &mut envelope["payload"]["source"];
        let manifest = &mut source["manifest"];
        manifest["source_tree"]["digest"] = json!(digest_bytes(b"previous source tree"));
        let source_digest = digest_value(manifest).expect("prior source manifest digest");
        source["digest"] = json!(source_digest);
        envelope["envelope_sha256"] =
            json!(digest_value(&envelope["payload"]).expect("prior payload digest"));
        write_json(&envelope_path, &envelope).expect("prior release envelope");
        write_three_branch_release_pin(&envelope_path, &pin_path).expect("prior pin");
        verify_fresh_batch_release_pin(&envelope_path, &pin_path)
            .expect("pin matches prior release");

        let error = verify_fresh_batch_release_envelope(
            &envelope_path,
            &offline_gate,
            &crosswalk,
            &local_proof,
        )
        .expect_err("prior source identity must fail the material check");
        assert_eq!(error.code(), "G3_C1R4_RELEASE_MATERIAL_MISMATCH");
        fs::remove_dir_all(root).expect("remove synthetic release inputs");
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    #[test]
    fn recomputed_release_envelope_cannot_bypass_separate_file_pin() {
        let root = std::env::temp_dir().join(format!(
            "g3-c1r4-release-pin-{}-{}",
            std::process::id(),
            real_unix_seconds().expect("clock")
        ));
        fs::create_dir_all(&root).expect("root");
        let envelope_path = root.join("release.json");
        let pin_path = root.join("release.pin.json");
        let payload = json!({
            "batch_id": THREE_BRANCH_LIVE_BATCH_ID,
            "model": FRESH_BATCH_MODEL,
            "endpoint": FRESH_BATCH_ENDPOINT,
            "response_alias": FRESH_BATCH_RESPONSE_ALIAS
        });
        write_json(
            &envelope_path,
            &json!({
                "schema_version": "g3.c1r4.release-envelope/1",
                "payload": payload,
                "envelope_sha256": digest_value(&payload).expect("payload digest")
            }),
        )
        .expect("envelope");
        write_three_branch_release_pin(&envelope_path, &pin_path).expect("pin");
        verify_fresh_batch_release_pin(&envelope_path, &pin_path).expect("valid pin");
        let edited_payload = json!({
            "batch_id": THREE_BRANCH_LIVE_BATCH_ID,
            "model": FRESH_BATCH_MODEL,
            "endpoint": FRESH_BATCH_ENDPOINT,
            "response_alias": FRESH_BATCH_RESPONSE_ALIAS,
            "edited": true
        });
        write_json(
            &envelope_path,
            &json!({
                "schema_version": "g3.c1r4.release-envelope/1",
                "payload": edited_payload,
                "envelope_sha256": digest_value(&edited_payload).expect("edited digest")
            }),
        )
        .expect("edited envelope");
        assert_eq!(
            verify_fresh_batch_release_pin(&envelope_path, &pin_path)
                .expect_err("edited self-recomputed envelope must fail")
                .code(),
            "G3_C1R4_RELEASE_PIN_FILE_MISMATCH"
        );
        let _ = fs::remove_dir_all(root);
    }
}
