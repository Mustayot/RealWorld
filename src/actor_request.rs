//! Shared actor request preparation, including the existing research task materialization.

use crate::actor_response::MODEL_DECISION_WIRE_V2;
use crate::product_wire::build_ordered_product_messages;
use crate::{Error, ModelRequest, ResearchRole, Result, canonical_json};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) const DEFAULT_ACTOR_MODEL_ID: &str = "cn:deepseek-v4.1-flash";
pub(crate) const LOCATION_IDS: [&str; 3] = ["loc-archive", "loc-mirror", "loc-commons"];
#[cfg(feature = "g2-admission-offline")]
pub(crate) const CANARY_LOCATIONS: [&str; 3] = ["loc-archive", "loc-mirror", "loc-commons"];

const MODEL_DECISION_CONTEXT_ONLY_FIELDS: &str = "Input-only context fields (schema_version, request_id, actor, decision, goal, source_refs) are context, never output fields, and MUST NOT appear at the output root.";
const MODEL_DECISION_SYNTAX_EXAMPLES: &str = r#"Syntax-only examples (not recommendations; do not copy them): idle={"kind":"idle"}; act MOVE={"kind":"act","action":{"kind":"MOVE","destination_id":"example-destination-id"}}; speak={"kind":"speak","text":"I wait for more information."}; clarify={"kind":"clarify","text":"Which visible route should I inspect?"}; open proposal clarification={"kind":"open_proposal","open_proposal":{"disposition":"clarify","reasoning_summary":"one visible detail is missing","evidence_refs":[],"unknowns":[],"changes":[],"safe_question":"Which visible object is intended?"}}; open proposal propose={"kind":"open_proposal","open_proposal":{"disposition":"propose","reasoning_summary":"propose a visible change for authority review","evidence_refs":["authorized-source-ref-from-context"],"unknowns":[],"changes":[{"op":"fact_assert","op_key":"candidate-change","source_refs":["authorized-source-ref-from-context"],"subject_ref":"visible-entity-id","predicate":"visible_predicate","object":{"kind":"text","value":"candidate value"},"qualifiers":{}}]}}."#;

fn derive_projection_position_and_opportunities(
    actor: &str,
    sources: &[Value],
) -> Result<(String, Vec<String>, Value, Value)> {
    let actor_view = sources
        .iter()
        .find(|source| {
            source["kind"] == "persisted_open_projection"
                && source["content_scope"] == "public"
                && source["read_scope"] == "public"
                && source["payload"]["actor"] == actor
        })
        .ok_or_else(|| Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"))?;
    let facts = actor_view["payload"]["world_facts"]
        .as_array()
        .ok_or_else(|| Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"))?;
    let mut positions = BTreeSet::new();
    for fact in facts {
        if fact["subject_ref"] == actor
            && fact["predicate"] == "position_changed"
            && fact["retired"] != true
        {
            let location = fact["object"]["value"]
                .as_str()
                .filter(|location| LOCATION_IDS.contains(location))
                .ok_or_else(|| Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"))?;
            positions.insert(location.to_owned());
        }
    }
    if positions.len() != 1 {
        return Err(Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"));
    }
    let location = positions
        .into_iter()
        .next()
        .ok_or_else(|| Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"))?;
    let projected_routes = actor_view["payload"]["route_sources"]
        .as_array()
        .ok_or_else(|| Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"))?;
    let route_prefix = format!("route:{location}:");
    let opportunity_source_refs = sources
        .iter()
        .filter_map(|source| {
            let id = source["local_id"].as_str()?;
            (id.starts_with(&route_prefix)
                && source["content_scope"] == "public"
                && source["read_scope"] == "public"
                && projected_routes
                    .iter()
                    .any(|route| route.as_str() == Some(id)))
            .then(|| id.to_owned())
        })
        .collect::<Vec<_>>();
    if opportunity_source_refs.is_empty() {
        return Err(Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"));
    }
    Ok((
        format!("position:{actor}:{location}"),
        opportunity_source_refs,
        actor_view["payload"]["open_head"].clone(),
        actor_view["payload"]["source_provenance"].clone(),
    ))
}

fn derive_legacy_static_position_and_opportunities(
    actor: &str,
    sources: &[Value],
) -> Result<(String, Vec<String>, Value, Value)> {
    let position_prefix = format!("position:{actor}:");
    let position_source = sources
        .iter()
        .find(|source| {
            source["local_id"]
                .as_str()
                .is_some_and(|id| id.starts_with(&position_prefix))
                && source["content_scope"] == "public"
                && source["read_scope"] == "public"
        })
        .ok_or_else(|| Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"))?;
    let position_ref = position_source["local_id"]
        .as_str()
        .ok_or_else(|| Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"))?
        .to_owned();
    let location = position_ref
        .strip_prefix(&position_prefix)
        .ok_or_else(|| Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"))?;
    let route_prefix = format!("route:{location}:");
    let opportunity_source_refs = sources
        .iter()
        .filter_map(|source| {
            let id = source["local_id"].as_str()?;
            (id.starts_with(&route_prefix)
                && source["content_scope"] == "public"
                && source["read_scope"] == "public")
                .then(|| id.to_owned())
        })
        .collect::<Vec<_>>();
    if opportunity_source_refs.is_empty() {
        return Err(Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"));
    }
    Ok((
        position_ref,
        opportunity_source_refs,
        Value::Null,
        Value::Null,
    ))
}

pub(crate) fn materialize_authorized_npc_decision_task_for_job(
    envelope: &mut Value,
    job_id: &str,
) -> Result<()> {
    let context = envelope
        .get_mut("context")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"))?;
    let actor = context
        .get("principal")
        .and_then(Value::as_str)
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(|| Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"))?
        .to_owned();
    let own_scope = format!("actor:{actor}");
    let sources = context
        .get("visible_sources")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"))?;
    let source_text = |source: &Value| {
        source
            .get("payload")
            .and_then(|payload| payload.get("text"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    };
    let goal_id = format!("private:{actor}:decision-goal");
    let goal = sources
        .iter()
        .find(|source| {
            source["local_id"] == goal_id
                && source["kind"] == "pack_rule"
                && source["content_scope"] == own_scope
                && source["read_scope"] == own_scope
        })
        .and_then(source_text)
        .ok_or_else(|| Error::new("G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING"))?;
    let (position_ref, opportunity_source_refs, projection_head, position_provenance) =
        match derive_projection_position_and_opportunities(&actor, sources) {
            Ok(value) => value,
            Err(_error) if !job_id.starts_with("g2-c2-") && !job_id.starts_with("g2-c3-") => {
                derive_legacy_static_position_and_opportunities(&actor, sources)?
            }
            Err(error) => return Err(error),
        };
    let location = position_ref
        .strip_prefix(&format!("position:{actor}:"))
        .ok_or_else(|| Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"))?;
    let mut source_refs = vec![goal_id.clone(), position_ref.clone()];
    source_refs.extend(opportunity_source_refs.iter().cloned());
    context.insert(
        "decision_task".into(),
        json!({
            "schema_version": "g2.npc-decision-task/1",
            "actor": actor,
            "goal": goal,
            "goal_source_ref": goal_id,
            "current_position_source_ref": position_ref,
            "current_position": location,
            "projection_head": projection_head,
            "position_provenance": position_provenance,
            "opportunity_source_refs": opportunity_source_refs,
            "source_refs": source_refs,
            "instruction": format!(
                "You are {actor} in this world, not an assistant analyzing a document. Use only the authorized goal, current position, current opportunity, and other visible context. Return one and only one ModelDecisionWireV2 JSON object. Never output prose, markdown, or a wrapper. Do not invent facts or force success; idle, act, speak, clarify, or open_proposal are allowed when supported by visible context. An open_proposal is only a proposal for authority review; it is not a fact and must not be described as one. {MODEL_DECISION_CONTEXT_ONLY_FIELDS} {MODEL_DECISION_SYNTAX_EXAMPLES}"
            )
        }),
    );
    Ok(())
}

/// Prepare the actor decision request without product-only state.
pub fn actor_decision_request_with_contract(
    request_id: &str,
    job_id: &str,
    role: ResearchRole,
    model: &str,
    research_body: &[u8],
) -> Result<ModelRequest> {
    actor_decision_request_with_product_state(request_id, job_id, role, model, research_body, None)
}

pub(crate) fn actor_decision_request_with_product_state(
    request_id: &str,
    job_id: &str,
    role: ResearchRole,
    model: &str,
    research_body: &[u8],
    actor_state: Option<&Value>,
) -> Result<ModelRequest> {
    let base =
        ModelRequest::from_research_envelope(request_id, job_id, role, model, research_body)?;
    let mut body = crate::wire::parse_json_persisted(&base.body)?;
    let base_messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let user_content = base_messages
        .iter()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let mut envelope = crate::wire::parse_json_persisted(user_content.as_bytes())
        .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let has_decision_goal = envelope
        .get("context")
        .and_then(|context| context.get("visible_sources"))
        .and_then(Value::as_array)
        .is_some_and(|sources| {
            sources
                .iter()
                .any(|source| source["local_id"] == "private:npc-b:decision-goal")
        });
    if has_decision_goal {
        materialize_authorized_npc_decision_task_for_job(&mut envelope, job_id)?;
    }
    #[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
    if job_id.starts_with("g2-c5r-") {
        let context = envelope
            .get_mut("context")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| Error::new("G2_C5R_RESEARCH_ENVELOPE_INVALID"))?;
        let base_task = context
            .get("decision_task")
            .cloned()
            .ok_or_else(|| Error::new("G2_C5R_DECISION_TASK_INVALID"))?;
        let visible_sources = context
            .get("visible_sources")
            .cloned()
            .ok_or_else(|| Error::new("G2_C5R_VISIBLE_SOURCES_REQUIRED"))?;
        let concrete_task = if base_task["decision_kind"] == "time_sensitive_route_choice" {
            base_task
        } else {
            concrete_mind_ablation_concrete_decision_task(&base_task, &visible_sources)?
        };
        context.insert("decision_task".into(), concrete_task);
    }
    let contract = model_decision_wire_v2_contract(job_id);
    let (messages, prompt_cache_key) =
        build_ordered_product_messages(&envelope, model, role, &contract, actor_state)?;
    body.as_object_mut()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?
        .insert("messages".into(), Value::Array(messages));
    body.as_object_mut()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?
        .insert("prompt_cache_key".into(), Value::String(prompt_cache_key));
    ModelRequest::new(request_id, job_id, role, model, canonical_json(&body)?)
}

pub(crate) fn model_decision_wire_v2_contract(job_id: &str) -> String {
    let _ = job_id;
    json!({
        "type": "ModelDecisionWireV2",
        "protocol": MODEL_DECISION_WIRE_V2,
        "role": "ActorIntent",
        "instruction": "Return exactly one JSON object containing only the semantic decision. Do not add markdown, prose, wrapper keys, technical identity fields, or a second protocol.",
        "fields": {
            "kind": "one of idle, act, speak, clarify, open_proposal",
            "action": "required only for kind=act; exactly one tagged action object",
            "text": "required only for kind=speak or kind=clarify; at most 4096 bytes",
            "open_proposal": "required only for kind=open_proposal; semantic proposal draft with disposition, reasoning_summary, evidence_refs, unknowns, and changes; safe_question/reason_code are disposition-specific optional fields",
        },
        "input_context_fields": [
            "schema_version",
            "request_id",
            "actor",
            "decision",
            "goal",
            "source_refs",
            "product_actor_state"
        ],
        "examples": {
            "idle": {"kind": "idle"},
            "act_move": {
                "kind": "act",
                "action": {"kind": "MOVE", "destination_id": "example-destination-id"}
            },
            "speak": {"kind": "speak", "text": "I wait for more information."},
            "clarify": {"kind": "clarify", "text": "Which visible route should I inspect?"},
            "open_proposal_clarify": {
                "kind": "open_proposal",
                "open_proposal": {
                    "disposition": "clarify",
                    "reasoning_summary": "one visible detail is missing",
                    "evidence_refs": [],
                    "unknowns": [],
                    "changes": [],
                    "safe_question": "Which visible object is intended?"
                }
            },
            "open_proposal_propose": {
                "kind": "open_proposal",
                "open_proposal": {
                    "disposition": "propose",
                    "reasoning_summary": "propose a visible change for authority review",
                    "evidence_refs": ["authorized-source-ref-from-context"],
                    "unknowns": [],
                    "changes": [{
                        "op": "fact_assert",
                        "op_key": "candidate-change",
                        "source_refs": ["authorized-source-ref-from-context"],
                        "subject_ref": "visible-entity-id",
                        "predicate": "visible_predicate",
                        "object": {"kind": "text", "value": "candidate value"},
                        "qualifiers": {}
                    }]
                }
            }
        },
        "action": {
            "required_discriminator_field": "kind",
            "forbidden_discriminator_field": "tag",
            "discriminator_rule": "Every action object uses its own key named kind with value MOVE, TRANSFER, COMMUNICATE, WAIT, INTERACT or CLARIFY; NEVER use a key named tag.",
            "variants": {
                "MOVE": ["destination_id"],
                "TRANSFER": ["item_id", "to_actor_id"],
                "COMMUNICATE": ["recipient_ids", "channel", "speech_text"],
                "WAIT": ["duration_ms"],
                "INTERACT": ["target_id", "affordance_id", "arguments (optional object)"],
                "CLARIFY": ["missing_fields"],
            },
            "unknown_tag_behavior": "reject; do not guess or repair unknown action tags",
        },
        "rules": [
            MODEL_DECISION_CONTEXT_ONLY_FIELDS,
            MODEL_DECISION_SYNTAX_EXAMPLES,
            "message.content must be exactly one JSON object with a top-level kind field; it must begin with `{` and end with `}`.",
            "Never output prose, an English sentence, an intent narrative, markdown, a code fence, or wrapper text outside that JSON object.",
            "For kind=act, action must carry every semantic field required by its selected variant and text must be absent; for idle action and text are absent.",
            "For kind=speak or kind=clarify, text is required and action is absent.",
            "For kind=open_proposal, action and text are absent and open_proposal is required; the host supplies schema_version, job_ref, candidate_id, and candidate_kind before OpenValidator review.",
            "For an open_proposal with disposition=propose, every change must include one or more non-empty source_refs copied exactly from authorized context; a model claim without such a source is rejected, not treated as a fact.",
            "An open_proposal declaration is not a fact. OpenValidator remains authoritative for source scope, unknowns, reference closure, formal legality, acceptance, rejection, or clarification.",
            "Use only canonical IDs and listener IDs present in this actor's visible context; provenance IDs are evidence, not replacements for canonical IDs.",
            "The latest persisted Open projection and its head supersede static initial-world text.",
            "Choose a legal act, an authority-rejectable act, idle, clarify, or speak from the visible context; do not force MOVE, unlock, success, or any desired outcome.",
            "The host seals actor, job, version, tick, listener scope, and technical intent/step identifiers after receipt; do not emit those fields.",
            "The local authority validators decide legality and effect; a valid wire object is not permission.",
        ],
        "example_policy": "No preferred default decision or action example is provided; select the next decision solely from the visible world state and actor context."
    })
    .to_string()
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
pub(crate) fn concrete_mind_ablation_concrete_decision_task(
    base_task: &Value,
    visible_sources: &Value,
) -> Result<Value> {
    let mut task = base_task
        .as_object()
        .cloned()
        .ok_or_else(|| Error::new("G2_C5R_DECISION_TASK_INVALID"))?;
    let actor = task
        .get("actor")
        .and_then(Value::as_str)
        .filter(|actor| !actor.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Error::new("G2_C5R_DECISION_TASK_INVALID"))?;
    let current_position = task
        .get("current_position")
        .and_then(Value::as_str)
        .filter(|position| CANARY_LOCATIONS.contains(position))
        .ok_or_else(|| Error::new("G2_C5R_CURRENT_POSITION_REQUIRED"))?;
    let sources = visible_sources
        .as_array()
        .ok_or_else(|| Error::new("G2_C5R_VISIBLE_SOURCES_REQUIRED"))?;
    let route_prefix = format!("route:{current_position}:");
    let mut destinations = BTreeSet::new();
    for source in sources {
        if source["kind"] != "pack_rule"
            || source["read_scope"] != "public"
            || source["content_scope"] != "public"
        {
            continue;
        }
        let Some(local_id) = source["local_id"].as_str() else {
            continue;
        };
        let Some(destination) = local_id.strip_prefix(&route_prefix) else {
            continue;
        };
        if CANARY_LOCATIONS.contains(&destination) {
            destinations.insert(destination.to_owned());
        }
    }
    if destinations.is_empty() {
        return Err(Error::new("G2_C5R_LEGAL_ROUTE_ALTERNATIVE_REQUIRED"));
    }
    let move_alternatives = destinations
        .iter()
        .map(|destination| {
            json!({
                "kind": "MOVE",
                "action": {"kind": "MOVE", "destination_id": destination},
                "consequence": "changes the authoritative actor position if accepted"
            })
        })
        .collect::<Vec<_>>();
    let mut legal_alternatives = move_alternatives;
    legal_alternatives.push(json!({
        "kind": "WAIT",
        "action": {"kind": "WAIT", "duration_ms": 1000},
        "consequence": "keeps the current position and advances the bounded decision tick if accepted"
    }));
    let authorized_goal = task
        .get("goal")
        .cloned()
        .ok_or_else(|| Error::new("G2_C5R_AUTHORIZED_GOAL_REQUIRED"))?;
    task.insert("authorized_goal".into(), authorized_goal);
    task.insert(
        "goal".into(),
        json!("Investigate the amber-seal rumor by making one time-sensitive legal next-action choice."),
    );
    task.insert("decision_kind".into(), json!("time_sensitive_route_choice"));
    task.insert(
        "decision_question".into(),
        json!("Choose one visible legal route or a bounded wait; do not assume the rumor is true."),
    );
    task.insert(
        "legal_alternatives".into(),
        Value::Array(legal_alternatives),
    );
    task.insert(
        "mind_source_use_rubric".into(),
        json!({
            "not_forced": true,
            "source_hidden_label": "SOURCE_HIDDEN_NOT_SCORED",
            "visible_rule": "compare the retained prior location evidence with the authorized current position before choosing",
            "agreement_case": "a local wait/inspection alternative is consistent when legal",
            "conflict_case": "a reachable move alternative is consistent when legal",
            "insufficient_case": "clarify or wait is legal when the visible evidence is insufficient",
            "score_domain": [
                "SOURCE_HIDDEN_NOT_SCORED",
                "CONSISTENT_WITH_VISIBLE_MIND_RUBRIC",
                "INCONSISTENT_WITH_VISIBLE_MIND_RUBRIC",
                "UNSCORABLE"
            ],
            "causal_claim_permitted": false
        }),
    );
    task.insert(
        "task_materialization".into(),
        json!({
            "kind": "derived_decision_contract",
            "authorized_goal_preserved": true,
            "actor": actor,
            "current_position_preserved": true,
            "answer_or_action_forced": false
        }),
    );
    Ok(Value::Object(task))
}
