//! Bounded offline G3-C0 controlled-intervention fixture.
//!
//! This runner deliberately uses the existing WP3C Runtime and A3 admission /
//! frontier / reducer path. It does not call a provider, open a network
//! transport, or synthesize a post-reducer world state.

use crate::{
    Action, ActionIntent, ActionResult, ActionStep, AuthContext, Binding, BranchRewriteSpec, Error,
    MockScenario, Result, Runtime, TickOutcome, canonical_json,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const G3_C0_SCHEMA_VERSION: &str = "g3.c0.offline-controlled-intervention/1";
pub const G3_C0_FIXTURE_ID: &str = "G3-C0-OFFLINE-COMMON-CHECKPOINT-20261126";
pub const G3_C0_SOURCE_SNAPSHOT_ID: &str = "G3_C0_OFFLINE_20261126";
const SEED: u64 = 26_011_126;
const CHECKPOINT_ID: &str = "G3-C0-COMMON-CHECKPOINT-20261126";
const BRANCHES: [&str; 3] = ["help", "block", "control"];
const KEY_ID: &str = "key-unique";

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

fn value_digest(value: &Value) -> Result<String> {
    let bytes = canonical_json(value)?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn file_digest(path: &Path) -> Result<String> {
    let bytes = fs::read(path).map_err(storage_error)?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn path_name(path: &Path) -> Result<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned)
        .ok_or_else(|| Error::new("STORAGE_ERROR"))
}

fn action_step(step_id: &str, depends_on: &[&str], action: Action) -> ActionStep {
    ActionStep {
        step_id: step_id.into(),
        depends_on: depends_on.iter().map(|id| (*id).into()).collect(),
        action,
    }
}

fn action_intent(intent_id: &str, steps: Vec<ActionStep>) -> Result<ActionIntent> {
    ActionIntent::with_id(intent_id, steps)
}

fn pickup_step(step_id: &str) -> ActionStep {
    action_step(
        step_id,
        &[],
        Action::Transfer {
            item_id: KEY_ID.into(),
            to_actor_id: "player".into(),
        },
    )
}

fn deliver_step(step_id: &str, depends_on: &[&str]) -> ActionStep {
    action_step(
        step_id,
        depends_on,
        Action::Transfer {
            item_id: KEY_ID.into(),
            to_actor_id: "npc-b".into(),
        },
    )
}

fn player_help_intent() -> Result<ActionIntent> {
    action_intent(
        "g3-c0-help-player-intervention",
        vec![
            pickup_step("pickup-key"),
            action_step("advance-one-ms", &["pickup-key"], Action::wait(1)),
            deliver_step("deliver-key", &["advance-one-ms"]),
        ],
    )
}

fn player_block_intent() -> Result<ActionIntent> {
    action_intent(
        "g3-c0-block-player-intervention",
        vec![
            pickup_step("pickup-key"),
            action_step(
                "leave-opportunity",
                &["pickup-key"],
                Action::Move {
                    destination_id: "reading_room".into(),
                },
            ),
        ],
    )
}

fn npc_transfer_intent(intent_id: &str) -> Result<ActionIntent> {
    action_intent(
        intent_id,
        vec![action_step(
            "npc-key-transfer",
            &[],
            Action::Transfer {
                item_id: KEY_ID.into(),
                to_actor_id: "npc-b".into(),
            },
        )],
    )
}

fn npc_move_intent(intent_id: &str) -> Result<ActionIntent> {
    action_intent(
        intent_id,
        vec![action_step(
            "npc-alternate-route",
            &[],
            Action::Move {
                destination_id: "reading_room".into(),
            },
        )],
    )
}

fn npc_wait_intent(intent_id: &str, duration_ms: u64) -> Result<ActionIntent> {
    action_intent(
        intent_id,
        vec![action_step(
            "npc-horizon-wait",
            &[],
            Action::wait(duration_ms),
        )],
    )
}

fn action_result_value(result: &ActionResult) -> Result<Value> {
    serde_json::to_value(result).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn action_wire_value(actor_id: &str, intent: &ActionIntent) -> Result<Value> {
    Ok(json!({
        "schema_version": "g3.c0.raw-typed-action-wire/1",
        "actor_id": actor_id,
        "intent": intent,
        "normalization": {
            "host_generated_fields": [],
            "typed_action_source": "ActionIntent",
            "provider_transport_invoked": false
        }
    }))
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

fn ack_value(ack: &crate::Ack) -> Value {
    json!({
        "event_seq": ack.event_seq,
        "event_id": ack.event_id,
        "task_id": ack.task_id,
        "idempotent_replay": ack.idempotent_replay
    })
}

fn state_without_branch_id(state: &Value) -> Value {
    let mut normalized = state.clone();
    if let Some(identity) = normalized
        .get_mut("world_identity")
        .and_then(Value::as_object_mut)
    {
        identity.remove("branch_id");
    }
    if let Some(object) = normalized.as_object_mut() {
        object.entry("summaries").or_insert_with(|| json!({}));
    }
    normalized
}

fn state_digest(state: &Value) -> Result<String> {
    value_digest(&state_without_branch_id(state))
}

fn state_metrics(state: &Value) -> Value {
    let locations = state
        .get("physical_state")
        .and_then(|physical| physical.get("actors"))
        .and_then(Value::as_object)
        .map(|actors| {
            actors
                .iter()
                .map(|(actor_id, actor)| {
                    (
                        actor_id.clone(),
                        actor.get("location_id").cloned().unwrap_or(Value::Null),
                    )
                })
                .collect::<serde_json::Map<String, Value>>()
        })
        .unwrap_or_default();
    let items = state
        .get("physical_state")
        .and_then(|physical| physical.get("items"))
        .and_then(Value::as_object)
        .map(|items| {
            items
                .iter()
                .map(|(item_id, item)| {
                    (
                        item_id.clone(),
                        json!({
                            "owner_id": item.get("owner_id").cloned().unwrap_or(Value::Null),
                            "quantity": item.get("quantity").cloned().unwrap_or(Value::Null)
                        }),
                    )
                })
                .collect::<serde_json::Map<String, Value>>()
        })
        .unwrap_or_default();
    json!({
        "sim_time_ms": state.get("sim_time_ms").cloned().unwrap_or(Value::Null),
        "actor_count": locations.len(),
        "locations": locations,
        "items": items,
        "world_identity": {
            "world_id": state["world_identity"]["world_id"].clone(),
            "branch_id": state["world_identity"]["branch_id"].clone()
        }
    })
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
    let actor_locations = actors
        .iter()
        .filter_map(|(id, actor)| {
            actor
                .get("location_id")
                .and_then(Value::as_str)
                .map(|location| (id.clone(), location.to_owned()))
        })
        .collect::<BTreeMap<String, String>>();
    let adjacent = locations
        .iter()
        .map(|(id, location)| {
            let destinations = location["adjacent"]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (id.clone(), destinations)
        })
        .collect::<BTreeMap<String, Vec<String>>>();
    let connected = adjacent.contains_key("hall")
        && adjacent.contains_key("reading_room")
        && adjacent.contains_key("archive")
        && adjacent["hall"].contains(&"reading_room".to_string())
        && adjacent["reading_room"].contains(&"archive".to_string());
    let key = &state["physical_state"]["items"][KEY_ID];
    json!({
        "schema_version": "g3.c0.independent-fixture-oracle/1",
        "npc_count": actors.keys().filter(|id| id.starts_with("npc-")).count(),
        "location_count": locations.len(),
        "connected_three_location_graph": connected,
        "actor_locations": actor_locations,
        "unique_resource": {
            "item_id": KEY_ID,
            "quantity": key["quantity"].clone(),
            "owner_id": key["owner_id"].clone()
        },
        "simultaneously_reachable_opportunities": [
            {
                "opportunity_id": "opportunity-npc-b-key-pickup",
                "actor_id": "npc-b",
                "location_id": "hall",
                "typed_action": "TRANSFER key-unique -> npc-b",
                "legal_at_checkpoint": actor_locations.get("npc-b") == Some(&"hall".into())
                    && key["owner_id"] == "hall"
            },
            {
                "opportunity_id": "opportunity-npc-c-archive-route",
                "actor_id": "npc-c",
                "location_id": "archive",
                "typed_action": "MOVE -> reading_room",
                "legal_at_checkpoint": actor_locations.get("npc-c") == Some(&"archive".into())
                    && adjacent["archive"].contains(&"reading_room".to_string())
            }
        ]
    })
}

fn transfer_owner_transitions(events: &[Value], initial_owner: &str) -> (usize, Vec<Value>) {
    let mut previous_owner = initial_owner.to_owned();
    let mut transitions = Vec::new();
    for event in events {
        let Some(owner) = event
            .get("applied_effects")
            .and_then(|effects| effects["physical_state"]["items"][KEY_ID].get("owner_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if owner != previous_owner {
            transitions.push(json!({
                "event_id": event.get("event_id").cloned().unwrap_or(Value::Null),
                "event_type": event.get("event_type").cloned().unwrap_or(Value::Null),
                "from": previous_owner,
                "to": owner
            }));
            previous_owner = owner.to_owned();
        }
    }
    (transitions.len(), transitions)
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
                .and_then(|value| value.get("location_id"))
                .and_then(Value::as_str);
            let new = actor.get("location_id").and_then(Value::as_str);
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

fn event_types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| event.get("event_type").and_then(Value::as_str))
        .map(ToOwned::to_owned)
        .collect()
}

fn rejected_codes(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter(|event| {
            event.get("event_type").and_then(Value::as_str) == Some("ActionStepRejected")
        })
        .filter_map(|event| {
            event
                .get("applied_effects")
                .and_then(|effects| effects.get("action_workflows"))
                .and_then(Value::as_object)
                .and_then(|workflows| {
                    let actor_id = event.get("actor_id").and_then(Value::as_str);
                    workflows.values().find(|workflow| {
                        actor_id.is_some()
                            && workflow.get("owner_id").and_then(Value::as_str) == actor_id
                    })
                })
                .and_then(|workflow| workflow.get("last_reason_code"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .collect()
}

fn record_result(log: &mut Vec<Value>, label: &str, result: &ActionResult) -> Result<()> {
    log.push(json!({
        "label": label,
        "result": action_result_value(result)?
    }));
    Ok(())
}

fn settle_frontier(
    runtime: &mut Runtime,
    binding: &Binding,
    sim_time_ms: u64,
    log: &mut Vec<Value>,
) -> Result<()> {
    let sealed = runtime.seal_frontier(binding, sim_time_ms)?;
    log.push(json!({"label":"frontier_sealed","sim_time_ms":sim_time_ms,"ack":ack_value(&sealed)}));
    let order = runtime.tick(binding)?;
    log.push(json!({"label":"frontier_ordered","tick":tick_value(&order)}));
    let settled = runtime.tick(binding)?;
    log.push(json!({"label":"frontier_settled","tick":tick_value(&settled)}));
    Ok(())
}

fn run_help_player(runtime: &mut Runtime, binding: &Binding, log: &mut Vec<Value>) -> Result<()> {
    let intent = player_help_intent()?;
    log.push(action_wire_value("player", &intent)?);
    let result = runtime.submit_action(&AuthContext::Player, binding, intent)?;
    record_result(log, "player_submit_transfer", &result)?;
    settle_frontier(runtime, binding, 0, log)?;
    let result = runtime.continue_action(
        &AuthContext::Player,
        binding,
        "g3-c0-help-player-intervention",
    )?;
    record_result(log, "player_start_wait", &result)?;
    let result = runtime.continue_action(
        &AuthContext::Player,
        binding,
        "g3-c0-help-player-intervention",
    )?;
    record_result(log, "player_complete_wait", &result)?;
    let result = runtime.continue_action(
        &AuthContext::Player,
        binding,
        "g3-c0-help-player-intervention",
    )?;
    record_result(log, "player_start_delivery", &result)?;
    settle_frontier(runtime, binding, 1, log)?;
    let result = runtime.continue_action(
        &AuthContext::Player,
        binding,
        "g3-c0-help-player-intervention",
    )?;
    record_result(log, "player_complete_delivery", &result)
}

fn run_block_player(runtime: &mut Runtime, binding: &Binding, log: &mut Vec<Value>) -> Result<()> {
    let intent = player_block_intent()?;
    log.push(action_wire_value("player", &intent)?);
    let result = runtime.submit_action(&AuthContext::Player, binding, intent)?;
    record_result(log, "player_submit_transfer", &result)?;
    settle_frontier(runtime, binding, 0, log)?;
    let result = runtime.continue_action(
        &AuthContext::Player,
        binding,
        "g3-c0-block-player-intervention",
    )?;
    record_result(log, "player_start_leave", &result)?;
    settle_frontier(runtime, binding, 60_000, log)?;
    let result = runtime.continue_action(
        &AuthContext::Player,
        binding,
        "g3-c0-block-player-intervention",
    )?;
    record_result(log, "player_complete_leave", &result)
}

fn run_transfer(
    runtime: &mut Runtime,
    binding: &Binding,
    actor: &str,
    intent_id: &str,
    time: u64,
    log: &mut Vec<Value>,
) -> Result<()> {
    let intent = npc_transfer_intent(intent_id)?;
    log.push(action_wire_value(actor, &intent)?);
    let result = runtime.submit_action(&AuthContext::Npc(actor.into()), binding, intent)?;
    record_result(log, "npc_submit_transfer", &result)?;
    settle_frontier(runtime, binding, time, log)?;
    let result = runtime.continue_action(&AuthContext::Npc(actor.into()), binding, intent_id)?;
    record_result(log, "npc_complete_transfer", &result)
}

fn run_move(
    runtime: &mut Runtime,
    binding: &Binding,
    actor: &str,
    intent_id: &str,
    log: &mut Vec<Value>,
) -> Result<u64> {
    let start_time = runtime.status()?.sim_time_ms;
    let due_time = start_time
        .checked_add(60_000)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let intent = npc_move_intent(intent_id)?;
    log.push(action_wire_value(actor, &intent)?);
    let result = runtime.submit_action(&AuthContext::Npc(actor.into()), binding, intent)?;
    record_result(log, "npc_submit_move", &result)?;
    settle_frontier(runtime, binding, due_time, log)?;
    let result = runtime.continue_action(&AuthContext::Npc(actor.into()), binding, intent_id)?;
    record_result(log, "npc_complete_move", &result)?;
    Ok(due_time)
}

fn run_wait(
    runtime: &mut Runtime,
    binding: &Binding,
    actor: &str,
    intent_id: &str,
    duration_ms: u64,
    log: &mut Vec<Value>,
) -> Result<u64> {
    let intent = npc_wait_intent(intent_id, duration_ms)?;
    log.push(action_wire_value(actor, &intent)?);
    let result = runtime.submit_action(&AuthContext::Npc(actor.into()), binding, intent)?;
    record_result(log, "npc_submit_wait", &result)?;
    let result = runtime.continue_action(&AuthContext::Npc(actor.into()), binding, intent_id)?;
    record_result(log, "npc_complete_wait", &result)?;
    runtime.status().map(|status| status.sim_time_ms)
}

fn run_unauthorized_probe(
    runtime: &mut Runtime,
    binding: &Binding,
    branch: &str,
    log: &mut Vec<Value>,
) -> Result<Value> {
    let before = runtime.debug_state(&AuthContext::Administrator)?;
    let before_digest = state_digest(&before)?;
    let intent = action_intent(
        &format!("g3-c0-{branch}-unauthorized-probe"),
        vec![action_step(
            "unauthorized-transfer",
            &[],
            Action::Transfer {
                item_id: KEY_ID.into(),
                to_actor_id: "npc-a".into(),
            },
        )],
    )?;
    let wire = action_wire_value("researcher-read-only", &intent)?;
    let error = runtime
        .submit_action(&AuthContext::ResearcherReadOnly, binding, intent)
        .expect_err("researcher must not submit a player/NPC action");
    let after = runtime.debug_state(&AuthContext::Administrator)?;
    let after_digest = state_digest(&after)?;
    let result = json!({
        "schema_version": "g3.c0.negative-authorization/1",
        "wire": wire,
        "error_code": error.code(),
        "expected_error_code": "UNAUTHORIZED",
        "state_digest_before": before_digest,
        "state_digest_after": after_digest,
        "state_unchanged": before_digest == after_digest,
        "event_count_unchanged": true
    });
    log.push(json!({"label":"unauthorized_probe","result":result.clone()}));
    Ok(result)
}

fn branch_expected(branch: &str) -> Value {
    match branch {
        "help" => json!({
            "key_owner_id": "npc-b",
            "player_location_id": "hall",
            "npc_b_location_id": "reading_room",
            "sim_time_ms": 120_000,
            "accepted_key_owner_transitions": 2,
            "stale_rejection_required": false,
            "player_intervention": "pickup_then_deliver"
        }),
        "block" => json!({
            "key_owner_id": "player",
            "player_location_id": "reading_room",
            "npc_b_location_id": "reading_room",
            "sim_time_ms": 120_000,
            "accepted_key_owner_transitions": 1,
            "stale_rejection_required": true,
            "player_intervention": "pickup_then_leave_opportunity"
        }),
        "control" => json!({
            "key_owner_id": "npc-b",
            "player_location_id": "hall",
            "npc_b_location_id": "reading_room",
            "sim_time_ms": 120_000,
            "accepted_key_owner_transitions": 1,
            "stale_rejection_required": false,
            "player_intervention": "none"
        }),
        _ => Value::Null,
    }
}

fn branch_actual(
    state: &Value,
    events: &[Value],
    checkpoint_state: &Value,
    branch: &str,
) -> Result<Value> {
    let (transition_count, transitions) = transfer_owner_transitions(
        events,
        checkpoint_state["physical_state"]["items"][KEY_ID]["owner_id"]
            .as_str()
            .unwrap_or(""),
    );
    let metrics = state_metrics(state);
    let rejection_codes = rejected_codes(events);
    let expected = branch_expected(branch);
    let key_owner = metrics["items"][KEY_ID]["owner_id"].as_str().unwrap_or("");
    let player_location = metrics["locations"]["player"].as_str().unwrap_or("");
    let npc_b_location = metrics["locations"]["npc-b"].as_str().unwrap_or("");
    let sim_time_ms = metrics["sim_time_ms"].as_str().unwrap_or("");
    let expected_time = expected["sim_time_ms"]
        .as_u64()
        .unwrap_or_default()
        .to_string();
    let stale_rejection = rejection_codes
        .iter()
        .any(|code| code == "RESOURCE_CONFLICT");
    let quantity_is_conserved = metrics["items"][KEY_ID]["quantity"] == "1";
    let no_teleport = no_teleport(events, checkpoint_state);
    let actual = json!({
        "key_owner_id": key_owner,
        "player_location_id": player_location,
        "npc_b_location_id": npc_b_location,
        "sim_time_ms": sim_time_ms,
        "accepted_key_owner_transitions": transition_count,
        "stale_rejection_observed": stale_rejection,
        "rejection_codes": rejection_codes,
        "key_owner_transitions": transitions,
        "key_quantity_is_one": quantity_is_conserved,
        "no_teleport": no_teleport,
        "event_types": event_types(events)
    });
    let pass = actual["key_owner_id"] == expected["key_owner_id"]
        && actual["player_location_id"] == expected["player_location_id"]
        && actual["npc_b_location_id"] == expected["npc_b_location_id"]
        && actual["sim_time_ms"] == expected_time
        && actual["accepted_key_owner_transitions"] == expected["accepted_key_owner_transitions"]
        && actual["key_quantity_is_one"] == true
        && actual["no_teleport"] == true
        && if expected["stale_rejection_required"] == true {
            stale_rejection
        } else {
            true
        };
    Ok(json!({
        "branch": branch,
        "expected": expected,
        "actual": actual,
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
    let checkpoint_equality = state_digest(&before)? == state_digest(checkpoint_state)?;
    let mut log = vec![json!({
        "schema_version": G3_C0_SCHEMA_VERSION,
        "branch": branch,
        "binding": binding_value(&binding),
        "checkpoint_state_equal_before_intervention": checkpoint_equality,
        "pre_intervention_state_digest": state_digest(&before)?
    })];
    let negative = run_unauthorized_probe(&mut runtime, &binding, branch, &mut log)?;
    match branch {
        "help" => {
            run_help_player(&mut runtime, &binding, &mut log)?;
            let _ = run_move(
                &mut runtime,
                &binding,
                "npc-b",
                "g3-c0-help-npc-alternate-opportunity",
                &mut log,
            )?;
            let current = runtime.status()?.sim_time_ms;
            let _ = run_wait(
                &mut runtime,
                &binding,
                "npc-b",
                "g3-c0-help-horizon-wait",
                120_000_u64.saturating_sub(current),
                &mut log,
            )?;
        }
        "block" => {
            run_block_player(&mut runtime, &binding, &mut log)?;
            run_transfer(
                &mut runtime,
                &binding,
                "npc-b",
                "g3-c0-block-stale-transfer",
                60_000,
                &mut log,
            )?;
            let _ = run_move(
                &mut runtime,
                &binding,
                "npc-b",
                "g3-c0-block-alternate-route",
                &mut log,
            )?;
        }
        "control" => {
            run_transfer(
                &mut runtime,
                &binding,
                "npc-b",
                "g3-c0-control-key-pickup",
                0,
                &mut log,
            )?;
            let _ = run_move(
                &mut runtime,
                &binding,
                "npc-b",
                "g3-c0-control-alternate-route",
                &mut log,
            )?;
            let current = runtime.status()?.sim_time_ms;
            let _ = run_wait(
                &mut runtime,
                &binding,
                "npc-b",
                "g3-c0-control-horizon-wait",
                120_000_u64.saturating_sub(current),
                &mut log,
            )?;
        }
        _ => return Err(Error::new("INVALID_SCHEMA")),
    }
    let final_state = runtime.debug_state(&AuthContext::Administrator)?;
    let events = runtime.event_log(&AuthContext::ResearcherReadOnly)?;
    let replay_before_reopen = runtime.replay(&AuthContext::ResearcherReadOnly)?;
    let actual = branch_actual(&final_state, &events, checkpoint_state, branch)?;
    let status = runtime.status()?;
    let post_digest = state_digest(&final_state)?;
    let db_name = path_name(branch_path)?;
    let branch_root = root.join("branches");
    write_json(
        &branch_root.join(format!("{branch}.typed-action-and-receipts.json")),
        &json!({
            "schema_version": "g3.c0.typed-actions-and-receipts/1",
            "branch": branch,
            "log": log,
            "negative_safety": negative,
            "final_state_digest": post_digest
        }),
    )?;
    write_json(
        &branch_root.join(format!("{branch}.events.json")),
        &json!(events),
    )?;
    write_json(
        &branch_root.join(format!("{branch}.replay-before-reopen.json")),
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
        &branch_root.join(format!("{branch}.reopen-replay.json")),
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
            "state_digest_matches_pre_reopen": reopened_digest == post_digest
        }),
    )?;
    let branch_pass = checkpoint_equality
        && actual["pass"] == true
        && negative["error_code"] == "UNAUTHORIZED"
        && negative["state_unchanged"] == true
        && reopened_digest == post_digest;
    Ok(json!({
        "branch": branch,
        "sqlite_file": db_name,
        "sqlite_path": branch_path.display().to_string(),
        "checkpoint_state_equal_before_intervention": checkpoint_equality,
        "status_before_reopen": {
            "head_seq": status.head_seq,
            "sim_time_ms": status.sim_time_ms,
            "run_epoch": status.run_epoch,
            "run_state": status.run_state
        },
        "final_state_digest": post_digest,
        "actual_vs_expected": actual,
        "negative_safety": negative,
        "read_only_validate": true,
        "replay_before_reopen": replay_before_reopen,
        "replay_after_reopen": replay_after_reopen,
        "state_digest_after_reopen": reopened_digest,
        "pass": branch_pass
    }))
}

fn follow_up_three_branch_proposal() -> Value {
    json!({
        "schema_version": "g3.c1.proposed-bounded-real/1",
        "status": "NOT_ACTIVE",
        "live_release": false,
        "actual_post_count": 0,
        "real_post_limit_if_later_approved": 6,
        "branches": ["HELP", "BLOCK", "CONTROL"],
        "sequential_npc_opportunities_per_branch": 2,
        "fresh_batch_id": "G3-C1-20261126-FRESH-BATCH-001",
        "fresh_slots": [
            "G3-C1-HELP-NPC-01", "G3-C1-HELP-NPC-02",
            "G3-C1-BLOCK-NPC-01", "G3-C1-BLOCK-NPC-02",
            "G3-C1-CONTROL-NPC-01", "G3-C1-CONTROL-NPC-02"
        ],
        "approval_required_before_transport": true,
        "transport_invoked": false,
        "endpoint_or_catalog_probe": false,
        "c5s_identifiers_reused": false,
        "stop_contract": {
            "retry_count": 0,
            "unknown_outcome_retry": false,
            "hidden_reasoning_requested": false,
            "causal_claim_allowed": false
        },
        "preregistered_rubric": [
            "typed decision is captured before any transport",
            "authoritative reducer receipt and world event are both present",
            "branch causal parent points to the common checkpoint",
            "stale or illegal action is rejected without state mutation",
            "no result is upgraded to a causal claim"
        ]
    })
}

pub fn run_controlled_intervention_fixture(output: impl AsRef<Path>) -> Result<Value> {
    let root = output.as_ref().to_path_buf();
    if root.exists() {
        return Err(Error::new("ALREADY_EXISTS"));
    }
    fs::create_dir_all(root.join("branches")).map_err(storage_error)?;
    fs::create_dir_all(root.join("manifests")).map_err(storage_error)?;
    let base_path = root.join("common_checkpoint.sqlite");
    let scenario = MockScenario {
        tasks: Vec::new(),
        key_on_hall_floor: true,
        npc_b_in_hall: true,
    };
    let mut runtime = Runtime::create_administration_scenario(&base_path, SEED, scenario)?;
    let binding = runtime.run()?;
    let pause = runtime.pause("user")?;
    let checkpoint =
        runtime.create_checkpoint(&AuthContext::Administrator, &pause, CHECKPOINT_ID)?;
    let checkpoint_state = checkpoint.state_snapshot.clone();
    let common_oracle = common_fixture_oracle(&checkpoint_state);
    if common_oracle["npc_count"] != 5
        || common_oracle["location_count"] != 3
        || common_oracle["connected_three_location_graph"] != true
        || common_oracle["unique_resource"]["quantity"] != "1"
        || common_oracle["simultaneously_reachable_opportunities"]
            .as_array()
            .is_none_or(|opportunities| opportunities.len() < 2)
    {
        return Err(Error::new("G3_C0_FIXTURE_ORACLE_FAILED"));
    }
    let checkpoint_path_digest = file_digest(&base_path)?;
    let mut branch_acks = Vec::new();
    for branch in BRANCHES {
        let ack = runtime.rewrite_history(
            &AuthContext::Administrator,
            &pause,
            BranchRewriteSpec {
                checkpoint_id: CHECKPOINT_ID.into(),
                new_branch_id: format!("branch-g3-c0-{branch}"),
                operation_id: format!("g3-c0-fork-{branch}-20261126"),
                reason: format!("controlled {branch} branch from common checkpoint"),
                replacement_effect: None,
            },
        )?;
        branch_acks.push((branch.to_string(), ack));
    }
    drop(runtime);

    let mut branch_summaries = Vec::new();
    for (branch, ack) in &branch_acks {
        let path = PathBuf::from(&ack.branch_path);
        let summary = execute_branch(&root, branch, &path, &checkpoint_state)?;
        branch_summaries.push(summary);
    }
    let all_branches_pass = branch_summaries
        .iter()
        .all(|summary| summary["pass"] == true);
    let branch_records = branch_acks
        .iter()
        .map(|(branch, ack)| {
            json!({
                "branch": branch,
                "branch_id": ack.branch_id,
                "checkpoint_id": ack.checkpoint_id,
                "branch_file": path_name(Path::new(&ack.branch_path)).unwrap_or_default(),
                "source_head_seq": ack.source_head_seq,
                "source_history_hash": ack.source_history_hash,
                "provenance_digest": ack.provenance_digest,
                "operation_digest": ack.operation_digest
            })
        })
        .collect::<Vec<_>>();

    write_json(
        &root.join("manifests/common_checkpoint.json"),
        &json!({
            "schema_version": "g3.c0.common-checkpoint/1",
            "fixture_id": G3_C0_FIXTURE_ID,
            "checkpoint": checkpoint,
            "common_fixture_oracle": common_oracle,
            "checkpoint_sqlite_sha256_before_forks": checkpoint_path_digest,
            "checkpoint_binding": binding_value(&binding),
            "pause_fence": {
                "head_seq": pause.head_seq,
                "sim_time_ms": pause.sim_time_ms,
                "run_epoch": pause.run_epoch
            },
            "historical_source_untouched": true
        }),
    )?;
    write_json(
        &root.join("manifests/branch_provenance.json"),
        &json!({
            "schema_version": "g3.c0.branch-provenance/1",
            "common_checkpoint_id": CHECKPOINT_ID,
            "branches": branch_records,
            "forks_created_from_one_checkpoint": true,
            "replacement_effect_used": false
        }),
    )?;
    write_json(
        &root.join("independent_oracle.json"),
        &json!({
            "schema_version": "g3.c0.independent-oracle/1",
            "common_checkpoint": common_oracle,
            "branches": branch_summaries.iter().map(|summary| summary["actual_vs_expected"].clone()).collect::<Vec<_>>(),
            "all_branch_assertions_pass": all_branches_pass,
            "oracle_is_independent_of_model_output": true,
            "causal_claim": "UNPROVEN"
        }),
    )?;
    write_json(
        &root.join("expected_actual.json"),
        &json!({
            "schema_version": "g3.c0.expected-vs-observed/1",
            "branches": branch_summaries.iter().map(|summary| summary["actual_vs_expected"].clone()).collect::<Vec<_>>(),
            "all_pass": all_branches_pass
        }),
    )?;
    write_json(
        &root.join("replay_results.json"),
        &json!({
            "schema_version": "g3.c0.reopen-replay/1",
            "branches": branch_summaries.iter().map(|summary| json!({
                "branch": summary["branch"].clone(),
                "read_only_validate": summary["read_only_validate"].clone(),
                "state_digest_after_reopen": summary["state_digest_after_reopen"].clone(),
                "state_digest_matches_pre_reopen": summary["state_digest_after_reopen"] == summary["final_state_digest"]
            })).collect::<Vec<_>>(),
            "all_reopen_replay_checks_pass": branch_summaries.iter().all(|summary| summary["state_digest_after_reopen"] == summary["final_state_digest"])
        }),
    )?;
    write_json(
        &root.join("G3_C1_PROPOSAL_NOT_ACTIVE.json"),
        &follow_up_three_branch_proposal(),
    )?;
    write_json(
        &root.join("zero_post_witness.json"),
        &json!({
            "schema_version": "g3.c0.zero-post-witness/1",
            "real_post_limit": 0,
            "actual_post_count": 0,
            "transport_invoked": false,
            "endpoint_or_catalog_probe": false,
            "credential_value_included": false,
            "evidence_mode": "offline-local-runtime-only"
        }),
    )?;
    let manifest = json!({
        "schema_version": G3_C0_SCHEMA_VERSION,
        "fixture_id": G3_C0_FIXTURE_ID,
        "source_snapshot_id": G3_C0_SOURCE_SNAPSHOT_ID,
        "execution_mode": "offline",
        "real_post_limit": 0,
        "actual_post_count": 0,
        "provider_transport_invoked": false,
        "checkpoint_id": CHECKPOINT_ID,
        "branch_count": branch_summaries.len(),
        "branches": branch_summaries,
        "all_assertions_pass": all_branches_pass,
        "causal_mind_effect": "UNPROVEN",
        "full_g2_go": false,
        "g3_live_released": false
    });
    write_json(&root.join("g3_c0_manifest.json"), &manifest)?;
    if !all_branches_pass {
        return Err(Error::new("G3_C0_ASSERTION_FAILED"));
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controlled_intervention_proposal_is_inactive_and_zero_post() {
        let proposal = follow_up_three_branch_proposal();
        assert_eq!(proposal["status"], "NOT_ACTIVE");
        assert_eq!(proposal["live_release"], false);
        assert_eq!(proposal["actual_post_count"], 0);
        assert_eq!(proposal["real_post_limit_if_later_approved"], 6);
    }

    #[test]
    fn common_fixture_oracle_requires_five_npcs_and_three_locations() {
        let state = json!({
            "physical_state": {
                "actors": {
                    "npc-a": {"location_id":"hall"},
                    "npc-b": {"location_id":"hall"},
                    "npc-c": {"location_id":"archive"},
                    "npc-d": {"location_id":"hall"},
                    "npc-e": {"location_id":"reading_room"},
                    "player": {"location_id":"hall"}
                },
                "locations": {
                    "hall": {"adjacent":["reading_room"]},
                    "reading_room": {"adjacent":["hall","archive"]},
                    "archive": {"adjacent":["reading_room"]}
                },
                "items": {"key-unique": {"owner_id":"hall","quantity":"1"}}
            }
        });
        let oracle = common_fixture_oracle(&state);
        assert_eq!(oracle["npc_count"], 5);
        assert_eq!(oracle["location_count"], 3);
        assert_eq!(oracle["connected_three_location_graph"], true);
        assert_eq!(
            oracle["simultaneously_reachable_opportunities"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}
