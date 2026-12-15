//! Product actor-step orchestration and product-only outcome reporting.
//!
//! ProductSession owns actor selection, durable slots and audience; the host
//! and runtime retain reservation, response capture and commit authority.

use crate::actor_request::{PlayerChoiceContract, actor_decision_request_with_product_state};
use crate::actor_response::{
    ModelDecisionNormalization, MultiActorProviderExchange, accept_normalized_actor_response,
    commit_actor_provider_action, derive_player_audit_summary, normalize_captured_actor_response,
    normalize_captured_player_response, normalize_group_speech,
};
use crate::open_wire::OpenProposalDraft;
use crate::product_wire::{
    ProductPromptLayout, ProductProviderWire, finalize_product_provider_request,
};
use crate::research_context::{AuthoritativePublicSource, ResearchSource};
use crate::research_domain::digest_bytes;
use crate::{
    Action, ActionIntent, ActionStep, AuthContext, Error, ModelRequest, OpenRuntime,
    OpenSubmission, OpenSubmissionStatus, PendingCall, ProviderSendReservation,
    ResearchCommitRequest, ResearchHost, ResearchRole, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Model alias used by the product actor decision request.
pub(crate) const PRODUCT_WIRE_TOKEN_CEILING: u32 = 32_768;

pub const PRODUCT_ACTOR_MODEL_ID: &str = "fixture:product-actor";

/// A single scheduled actor call. The session owns the durable cursor and
/// assigns a stable, unique job/slot pair for each session, branch, round and
/// actor. `step_index` is forwarded to the existing provider callback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductActorCallIdentity {
    pub session_id: String,
    pub branch_id: String,
    pub round: u64,
    pub actor_id: String,
    pub step_index: usize,
    pub job_id: String,
    pub slot_id: String,
}

/// Actor-authorized context built against the current OpenRuntime projection.
/// The caller supplies public topology and receipt-backed scoped sources.
pub struct ProductActorCallContext<'a> {
    pub material_digest: &'a str,
    pub authoritative_public_sources: &'a [AuthoritativePublicSource],
    pub scoped_sources: &'a [ResearchSource],
    /// A host-built, actor-only state view.  It is injected into the final
    /// product prompt after the research envelope has been assembled, so the
    /// model receives the current position and recent outcomes without being
    /// given another actor's private state.
    pub product_actor_state: &'a Value,
    /// Recipients are selected from the authoritative projection by the
    /// product host; the model never supplies its own audience.
    pub communication_recipient_ids: &'a [String],
    /// Receipt refs used to bind the durable experience update to material
    /// this actor was actually allowed to observe.
    pub mind_receipt_refs: &'a [String],
    /// Completion limit sent on the wire and checked against the provider permit.
    pub max_tokens: u32,
}

/// Host-side audit summary. Player text should come from OpenRuntime::read_player.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductActorCallSummary {
    pub identity: ProductActorCallIdentity,
    pub call_id: String,
    pub pending_request_digest: String,
    pub context_digest: String,
    pub provider_request_digest: String,
    pub provider_request_id: String,
    pub provider_mode: String,
    pub reported_model: String,
    pub external_request: bool,
    pub real_model_call: bool,
    pub raw_body_digest: String,
    pub content_digest: String,
    pub role_output_kind: String,
    /// A player-safe semantic rendering of the accepted model decision. The
    /// complete raw response remains in the response-capture evidence; this
    /// field exists so the product UI can show the actual conversation/action
    /// without dumping the technical envelope.
    pub decision: Value,
    pub role_output_digest: String,
    pub capture_receipt_id: String,
    pub derived_receipt_id: String,
    pub research_record_digest: String,
    pub call_state: String,
    pub authority: Option<ProductActorAuthoritySummary>,
}

/// Persisted submission and execution metadata for a typed action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductActorAuthoritySummary {
    pub open_job_id: String,
    pub submission_status: String,
    /// Stable lower-case status for product consumers.  Unlike the
    /// submission debug label, this makes accepted/rejected explicit while
    /// retaining the existing field for compatibility.
    pub authority_status: String,
    pub intent_id: String,
    pub proposal_digest: Option<String>,
    pub execution_status: Option<String>,
    pub event_id: Option<String>,
    pub event_seq: Option<u64>,
    pub event_digest: Option<String>,
}

impl ProductActorAuthoritySummary {
    // Only the actor's own validated, empty proposal and the matching
    // terminal verdict count as a deliberate decision not to act.
    pub(crate) fn declined(&self, decision: &Value) -> bool {
        let draft = &decision["proposal"];
        self.event_id.is_none()
            && self.proposal_digest.is_some()
            && decision["kind"] == "open_proposal"
            && draft["changes"].as_array().is_some_and(Vec::is_empty)
            && matches!(
                (
                    draft["disposition"].as_str(),
                    self.authority_status.as_str()
                ),
                (Some("reject"), "rejected") | (Some("clarify"), "clarify")
            )
    }
}

/// Run one actor decision through a caller-supplied, already authorized transport.
///
/// The session must durably claim the slot before calling and reconcile its
/// cursor with the two stores on reopen. Treat errors after reservation as a
/// stop for that slot and reconcile from persisted evidence without resending.
/// The callback receives the real reservation and must use the existing
/// permit and response capture sink for transport.
pub fn run_product_actor_step<F>(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    identity: &ProductActorCallIdentity,
    context: ProductActorCallContext<'_>,
    provider: F,
) -> Result<ProductActorCallSummary>
where
    F: FnMut(
        usize,
        &str,
        &PendingCall,
        &ModelRequest,
        &ProviderSendReservation,
        &mut ResearchHost,
    ) -> Result<MultiActorProviderExchange>,
{
    run_product_actor_step_with_layout(
        runtime,
        host,
        identity,
        context,
        ProductProviderWire {
            model: PRODUCT_ACTOR_MODEL_ID,
            layout: ProductPromptLayout::OrderedRoles,
            chat_extensions: true,
            actor_json_object: false,
            player_cause_only_v2: false,
            player_bound_action_v3: false,
            protocol: crate::provider::ProviderProtocol::ChatCompletions,
            chat_parameters: crate::provider::ChatParameterPolicy::default(),
        },
        None,
        None,
        provider,
    )
}

/// One linear transition. Only captured, matching responses leave this
/// function. No retry branch, credential logic or alternate transport here.
pub(crate) fn capture_once(
    host: &mut ResearchHost,
    pending: &PendingCall,
    request: &ModelRequest,
    limit: Option<u64>,
    interrupt: Option<&std::sync::atomic::AtomicBool>,
    exchange: impl FnOnce(
        &ProviderSendReservation,
        &mut ResearchHost,
    ) -> Result<MultiActorProviderExchange>,
) -> Result<MultiActorProviderExchange> {
    let check = || {
        if interrupt.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
            Err(Error::new("PRODUCT_INTERRUPTED"))
        } else {
            Ok(())
        }
    };
    #[cfg(test)]
    crate::product_demo::consequence_tests::cut("before-reserve");
    check()?;
    let reservation = host.reserve_product_provider_send(
        &pending.call_id,
        &request.request_digest,
        &request.body,
        limit,
    )?;
    let captured = exchange(&reservation, host)?;
    let result = &captured.result;
    if result.request_digest != request.request_digest {
        return Err(Error::new("PROVIDER_PERMIT_REQUEST_DIGEST_MISMATCH"));
    }
    host.capture_provider_response(&pending.call_id, &pending.request_digest, result)?;
    if result.finish_reason != "stop" || result.transport_status != 200 {
        let error = Error::new("INVALID_PROVIDER_RESPONSE");
        host.record_protocol_invalid_response(
            &pending.call_id,
            &pending.request_digest,
            result,
            error.code(),
        )?;
        return Err(error);
    }
    #[cfg(test)]
    crate::product_demo::consequence_tests::cut("after-capture");
    check()?;
    Ok(captured)
}

pub(crate) fn run_product_actor_step_with_layout<F>(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    identity: &ProductActorCallIdentity,
    context: ProductActorCallContext<'_>,
    wire: ProductProviderWire<'_>,
    live_call_limit: Option<u64>,
    interrupt: Option<&std::sync::atomic::AtomicBool>,
    mut provider: F,
) -> Result<ProductActorCallSummary>
where
    F: FnMut(
        usize,
        &str,
        &PendingCall,
        &ModelRequest,
        &ProviderSendReservation,
        &mut ResearchHost,
    ) -> Result<MultiActorProviderExchange>,
{
    if identity.session_id.is_empty()
        || identity.job_id.is_empty()
        || identity.slot_id.is_empty()
        || identity.actor_id.is_empty()
        || !(1..=PRODUCT_WIRE_TOKEN_CEILING).contains(&context.max_tokens)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let projection = runtime.projection()?;
    let open_epoch = runtime.run_epoch();
    let head = host.head();
    if identity.branch_id != head.branch_id
        || identity.branch_id != projection.branch_id
        || projection.world_id != head.world_id
        || projection.pack_digest != head.pack_digest
    {
        return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
    }
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            host,
            ResearchRole::ActorIntent,
            &identity.job_id,
            &identity.actor_id,
            context.material_digest,
            context.authoritative_public_sources,
            context.scoped_sources,
        )
        .map_err(|error| {
            if error.code() == "STORAGE_ERROR" {
                Error::new("ACTOR_PREPARE_STORAGE_ERROR")
            } else {
                error
            }
        })?;
    let ordinary = context.product_actor_state["ordinary_play"]["schema"] == "ordinary/1";
    // Bind before sending. This identifies one specific interpretation task,
    // not a bearer credential, permission, or judgment about what it means.
    let reference;
    let player_choice = if !ordinary || identity.actor_id != "player" {
        PlayerChoiceContract::Literal
    } else if wire.player_bound_action_v3 {
        reference = digest_bytes(&crate::canonical_json(&json!([
            crate::actor_response::PLAYER_BOUND_ACTION_V3,
            identity,
            open_epoch,
            projection.head_digest,
            pending.call_id,
            pending.request_digest,
            context.material_digest,
            context.product_actor_state
        ]))?);
        PlayerChoiceContract::Bound(&reference)
    } else if wire.player_cause_only_v2 {
        PlayerChoiceContract::CauseOnly
    } else {
        PlayerChoiceContract::Literal
    };
    let request = actor_decision_request_with_product_state(
        &pending.call_id,
        &pending.job_id,
        pending.role,
        wire.model,
        &pending.request_bytes,
        Some(context.product_actor_state),
        player_choice,
    )?;
    let request = finalize_product_provider_request(request, context.max_tokens, wire)?;
    let exchange = capture_once(
        host,
        &pending,
        &request,
        live_call_limit,
        interrupt,
        |reservation, host| {
            provider(
                identity.step_index,
                &identity.actor_id,
                &pending,
                &request,
                reservation,
                host,
            )
        },
    )?;
    let result = exchange.result;
    let mut normalization = if ordinary && identity.actor_id == "player" {
        normalize_captured_player_response(
            host,
            matches!(player_choice, PlayerChoiceContract::Bound(_)),
            &pending,
            &result,
        )??
    } else if ordinary && context.product_actor_state["ordinary_play"]["group_speech"] == true {
        normalize_group_speech(host, &pending, &result, context.communication_recipient_ids)??
    } else {
        normalize_captured_actor_response(host, &pending, &result)??
    };
    let mut decision = product_decision_value(&normalization)?;
    if let Some(aside) = normalization.mapping_result.get("aside_to") {
        decision["aside_to"] = aside.clone();
    }
    // Semantic speech/idle also use the prepared snapshot, rather than
    // silently applying a response to a newer Open head.
    if runtime.run_epoch() != open_epoch || runtime.is_paused()? {
        return Err(Error::new("STALE_EPOCH"));
    }
    if ordinary {
        let judgment = check_ordinary_decision(
            identity,
            &context,
            &decision,
            &normalization.mapping_result["player_choice"],
            normalization.open_proposal.as_ref(),
            player_choice,
        )
        .and_then(|summary| {
            if let Some(summary) = summary {
                derive_player_audit_summary(
                    &mut normalization,
                    &pending.job_id,
                    summary,
                    matches!(player_choice, PlayerChoiceContract::Bound(_)),
                )?;
                decision = product_decision_value(&normalization)?;
            }
            Ok(())
        });
        if let Err(error) = judgment {
            // These checks concern only the captured decision and its already
            // bound input. They do not grant authority or repair the response.
            if matches!(error.code(), "UNAUTHORIZED_ACTION_FACT" | "INVALID_SCHEMA") {
                host.record_protocol_invalid_response(
                    &pending.call_id,
                    &pending.request_digest,
                    &result,
                    error.code(),
                )?;
            }
            return Err(error);
        }
    }
    let output_kind = normalization.semantic_kind.clone();
    let output_text = normalization.output.text.clone();
    let action_intent = normalization.action_intent.clone();
    let open_proposal = normalization.open_proposal.clone();
    let outcome = accept_normalized_actor_response(host, &pending, result.clone(), &normalization)?;
    host.verify_product_open_context(&outcome, &runtime.projection()?)?;
    let authority = if let Some(proposal) = open_proposal {
        let experience = product_experience_update(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            &outcome,
            &decision,
            context.mind_receipt_refs,
        )?;
        let submission = commit_actor_open_proposal(
            runtime,
            host,
            &outcome,
            &proposal,
            ResearchCommitRequest {
                record_id: format!("product-actor-open-record:{}", pending.job_id),
                scheduler_key: identity.slot_id.clone(),
                actor_id: identity.actor_id.clone(),
                mind_update: None,
            },
        )?;
        persist_product_experience(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            experience.as_ref(),
            submission.event.as_ref(),
        )?;
        Some(product_open_proposal_summary(submission, &proposal)?)
    } else if let Some(intent) = action_intent {
        let experience = product_experience_update(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            &outcome,
            &decision,
            context.mind_receipt_refs,
        )?;
        let submission = commit_actor_provider_action(
            runtime,
            host,
            &outcome,
            ResearchCommitRequest {
                record_id: format!("product-actor-record:{}", pending.job_id),
                scheduler_key: identity.slot_id.clone(),
                actor_id: identity.actor_id.clone(),
                mind_update: None,
            },
        )?;
        persist_product_experience(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            experience.as_ref(),
            submission.event.as_ref(),
        )?;
        Some(product_authority_summary(runtime, submission, &intent)?)
    } else if output_kind == "speak" && !context.communication_recipient_ids.is_empty() {
        // A semantic `speak` is still a real product action.  The research
        // ledger records what the model said, while this trusted host bridge
        // writes the same text through OpenRuntime so every authorized
        // listener receives an utterance_record.
        host.commit_provider_semantic_observation(
            &outcome,
            serde_json::to_value(identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            json!({"context_digest": pending.context_digest}),
        )?;
        let intent = product_actor_intent(
            &identity.actor_id,
            &pending.call_id,
            Action::Communicate {
                recipient_ids: context.communication_recipient_ids.to_vec(),
                channel: "speech".into(),
                speech_text: output_text.clone(),
            },
        )?;
        let experience = product_experience_update(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            &outcome,
            &decision,
            context.mind_receipt_refs,
        )?;
        let auth = if identity.actor_id == "player" {
            AuthContext::Player
        } else {
            AuthContext::Npc(identity.actor_id.clone())
        };
        let submission = runtime.product_submit_actor_action(
            auth,
            &output_text,
            intent.clone(),
            Some(ResearchCommitRequest {
                record_id: format!("product-actor-speech-record:{}", pending.call_id),
                scheduler_key: identity.slot_id.clone(),
                actor_id: identity.actor_id.clone(),
                mind_update: None,
            }),
        )?;
        persist_product_experience(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            experience.as_ref(),
            submission.event.as_ref(),
        )?;
        Some(product_authority_summary(runtime, submission, &intent)?)
    } else if output_kind == "idle" && identity.actor_id != "player" {
        // Persist an NPC idle decision as a bounded wait. Player idle is
        // observational only: it must not force a player intervention.
        // Fixed rounds still charge this duration. In scheduled play the
        // receipt is a standby decision, not a periodic request for another turn.
        host.commit_provider_semantic_observation(
            &outcome,
            serde_json::to_value(identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            json!({"context_digest": pending.context_digest}),
        )?;
        #[cfg(test)]
        crate::product_demo::consequence_tests::cut("consumed-before-idle");
        let intent = product_actor_intent(
            &identity.actor_id,
            &pending.call_id,
            Action::Wait {
                duration_ms: 30_000,
            },
        )?;
        let experience = product_experience_update(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            &outcome,
            &decision,
            context.mind_receipt_refs,
        )?;
        let submission = runtime.product_submit_actor_action(
            AuthContext::Npc(identity.actor_id.clone()),
            "idle: wait 30 seconds",
            intent.clone(),
            Some(ResearchCommitRequest {
                record_id: format!("product-actor-idle-record:{}", pending.call_id),
                scheduler_key: identity.slot_id.clone(),
                actor_id: identity.actor_id.clone(),
                mind_update: None,
            }),
        )?;
        persist_product_experience(
            runtime,
            &identity.actor_id,
            &identity.slot_id,
            experience.as_ref(),
            submission.event.as_ref(),
        )?;
        Some(product_authority_summary(runtime, submission, &intent)?)
    } else {
        host.commit_provider_semantic_observation(
            &outcome,
            serde_json::to_value(identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            json!({"context_digest": pending.context_digest}),
        )?;
        None
    };
    // An authority rejection is not a captured abstention: it must leave
    // the world completely untouched, including its scheduling projection.
    if authority.as_ref().is_none_or(|a| a.declined(&decision)) {
        #[cfg(test)]
        crate::product_demo::consequence_tests::cut("consumed-before-yield");
        runtime.settle_product_abstention(&projection, &identity.actor_id, &identity.slot_id)?;
    }
    let call_state = host
        .call_state(&pending.call_id)?
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    Ok(ProductActorCallSummary {
        identity: identity.clone(),
        capture_receipt_id: format!(
            "provider-capture:{}:{}",
            pending.call_id, result.raw_body_digest
        ),
        derived_receipt_id: format!(
            "model-decision:{}:{}",
            pending.call_id, outcome.output_digest
        ),
        call_id: pending.call_id,
        pending_request_digest: pending.request_digest,
        context_digest: pending.context_digest,
        provider_request_digest: request.request_digest,
        provider_request_id: result.provider_request_id,
        provider_mode: exchange.provider_mode,
        reported_model: result.reported_model,
        external_request: exchange.external_request,
        real_model_call: exchange.real_model_call,
        raw_body_digest: result.raw_body_digest,
        content_digest: digest_bytes(&result.content_bytes),
        role_output_kind: output_kind,
        decision,
        role_output_digest: outcome.output_digest,
        research_record_digest: host.head().record_digest.clone(),
        call_state,
        authority,
    })
}

/// A typed reply may implement the first explicit step, not a different one.
/// A choice judgment is not a grant: verify the quoted text, host audience
/// and complete set of effects independently of the model's explanation.
fn check_ordinary_decision(
    identity: &ProductActorCallIdentity,
    context: &ProductActorCallContext<'_>,
    decision: &Value,
    choice: &Value,
    proposal: Option<&OpenProposalDraft>,
    player_choice: PlayerChoiceContract<'_>,
) -> Result<Option<String>> {
    if proposal.is_some_and(|proposal| {
        proposal.changes.iter().any(|change| {
            // A raw wait cannot advance the ordinary clock; a custody
            // replacement must name the current fact.
            matches!(change, crate::OpenChange::ActionWait { .. })
                || matches!(change, crate::OpenChange::FactAssert { predicate, qualifiers, .. }
                    if predicate == "ownership_transferred" && !qualifiers.contains_key("previous"))
        })
    }) {
        return Err(Error::new("UNAUTHORIZED_ACTION_FACT"));
    }
    if identity.actor_id == "player" {
        if let PlayerChoiceContract::Bound(reference) = player_choice
            && decision["kind"] == "open_proposal"
            && decision["proposal"]["disposition"] == "propose"
        {
            return bound_player_effect(
                context.product_actor_state,
                &decision["proposal"],
                choice,
                reference,
            )
            .map(Some);
        }
        return check_player_response(
            context.product_actor_state,
            context.communication_recipient_ids,
            decision,
            choice,
            matches!(player_choice, PlayerChoiceContract::CauseOnly),
        );
    }
    Ok(None)
}

/// A v3 reference never authorizes a bundle or an independent world
/// process. The trusted Open validator still decides admission, including
/// issuer, evidence scope, ownership, destination, local laws and time.
fn bound_player_effect(
    state: &Value,
    proposal: &Value,
    choice: &Value,
    reference: &str,
) -> Result<String> {
    let invalid = || Error::new("UNAUTHORIZED_ACTION_FACT");
    let input = state["player_intent"]["original_text"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(invalid)?;
    let cause = proposal["reasoning_summary"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(invalid)?;
    let [change] = proposal["changes"]
        .as_array()
        .ok_or_else(invalid)?
        .as_slice()
    else {
        return Err(invalid());
    };
    if change["op"] != "fact_assert"
        || !matches!(
            change["predicate"].as_str(),
            Some("ownership_transferred" | "position_changed" | "lock_state")
        )
        || change["qualifiers"]
            .as_object()
            .is_none_or(|q| q.len() != 1 || !q.contains_key("previous"))
        || choice != &json!({"attempt_ref":reference,"consequences":[change["op_key"]]})
    {
        return Err(invalid());
    }
    let previous = &change["qualifiers"]["previous"];
    let witnessed = state["ordinary_play"]["facts"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .any(|fact| {
            let receipt = &fact["receipt_id"];
            &fact["fact_id"] == previous
                && receipt.is_string()
                && change["source_refs"]
                    .as_array()
                    .is_some_and(|ids| ids.contains(receipt))
                && proposal["evidence_refs"]
                    .as_array()
                    .is_some_and(|ids| ids.contains(receipt))
                && if change["predicate"] == "lock_state" {
                    fact["predicate"] == "ownership_transferred"
                } else {
                    fact["subject_ref"] == change["subject_ref"]
                        && fact["predicate"] == change["predicate"]
                }
        });
    if !witnessed {
        return Err(invalid());
    }
    Ok(format!("{input}: {cause}"))
}

fn check_player_response(
    state: &Value,
    listeners: &[String],
    decision: &Value,
    choice: &Value,
    cause_only: bool,
) -> Result<Option<String>> {
    let plan = &state["player_intent"];
    let input = plan["original_text"]
        .as_str()
        .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
    let action = &decision["action"];
    let quoted = |text: &Value| {
        text.as_str().is_some_and(|s| {
            !s.trim().is_empty()
                && (s == input
                    || input
                        .split_once([':', '：'])
                        .is_some_and(|(_, body)| body.trim() == s)
                    || [('"', '"'), ('“', '”'), ('「', '」')]
                        .iter()
                        .any(|&(start, end)| {
                            let mut rest = input;
                            while let Some((body, tail)) = rest
                                .split_once(start)
                                .and_then(|(_, body)| body.split_once(end))
                            {
                                if body == s {
                                    return true;
                                }
                                rest = tail;
                            }
                            false
                        }))
        })
    };
    let speech = |text: &Value, audience: &Value, channel: &Value| {
        let Some(recipients) = listener_set(audience) else {
            return false;
        };
        quoted(text)
            && plan["exact_hint"].is_null()
            && recipients
                .iter()
                .all(|id| listeners.iter().any(|listener| listener.as_str() == *id))
            && choice.as_object().is_some_and(|fields| fields.len() == 3)
            && choice["speech"] == *text
            && choice["channel"] == *channel
            && listener_set(&choice["listeners"]) == Some(recipients)
    };
    if decision["kind"] == "open_proposal" {
        return player_effects(input, &decision["proposal"], choice, cause_only);
    }
    let allowed = match decision["kind"].as_str() {
        Some("speak") => speech(&decision["text"], &json!(listeners), &json!("speech")),
        Some("act") if action["kind"] == "COMMUNICATE" => speech(
            &action["speech_text"],
            &action["recipient_ids"],
            &action["channel"],
        ),
        Some("act") if choice.is_null() => {
            let step = &plan["steps"][0];
            step["condition"].is_null()
                && action == &step["action"]
                && (plan["exact_hint"]["steps"][0]["action"] == *action
                    || (plan["steps"]
                        .as_array()
                        .is_some_and(|steps| steps.len() > 1)
                        && step["text"]
                            .as_str()
                            .is_some_and(|first| input.starts_with(first))))
        }
        Some("idle" | "clarify") => choice.is_null(),
        _ => false,
    };
    if !allowed {
        return Err(Error::new("UNAUTHORIZED_ACTION_FACT"));
    }
    Ok(None)
}

// Order is not part of the audience. Reject duplicates rather than
// silently coalescing malformed delivery lists.
fn listener_set(value: &Value) -> Option<BTreeSet<&str>> {
    let ids = value.as_array()?;
    let unique: BTreeSet<_> = ids.iter().map(Value::as_str).collect::<Option<_>>()?;
    (!unique.is_empty() && unique.len() == ids.len()).then_some(unique)
}

fn player_effects(
    input: &str,
    proposal: &Value,
    choice: &Value,
    cause_only: bool,
) -> Result<Option<String>> {
    let invalid = || Error::new("UNAUTHORIZED_ACTION_FACT");
    let changes = proposal["changes"].as_array().ok_or_else(invalid)?;
    let judgment = proposal["reasoning_summary"].as_str().and_then(|summary| {
        if cause_only {
            Some(summary)
        } else {
            summary
                .strip_prefix(input)?
                .strip_prefix([':', '：'])
                .map(str::trim)
        }
    });
    let mut operative = false;
    for change in changes {
        if matches!(
            change["op"].as_str(),
            Some("utterance_record" | "action_wait" | "actor_activate" | "local_rule_enact")
        ) {
            return Err(invalid());
        }
        if matches!(
            change["predicate"].as_str(),
            Some("position_changed" | "ownership_transferred" | "lock_state")
        ) {
            operative = true;
            if judgment.is_none_or(|cause| cause.trim().is_empty())
                || judgment != change["qualifiers"]["cause"].as_str()
            {
                return Err(invalid());
            }
        }
    }
    if !operative && choice.is_null() {
        return Ok(None);
    }
    let effects: Vec<_> = changes.iter().map(|change| &change["op_key"]).collect();
    if effects.is_empty() || choice != &json!({"attempt":input, "consequences":effects}) {
        return Err(invalid());
    }
    if cause_only && operative {
        Ok(Some(format!("{input}: {}", judgment.ok_or_else(invalid)?)))
    } else {
        Ok(None)
    }
}

fn product_actor_intent(actor_id: &str, call_id: &str, action: Action) -> Result<ActionIntent> {
    let digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(format!("{actor_id}:{call_id}").as_bytes()))
    );
    ActionIntent::with_id(
        format!("product-actor-intent-{}", &digest[..32]),
        vec![ActionStep {
            step_id: format!("product-actor-step-{}", &digest[..32]),
            depends_on: Vec::new(),
            action,
        }],
    )
}

fn product_experience_update(
    runtime: &OpenRuntime,
    actor_id: &str,
    scheduler_key: &str,
    outcome: &crate::RoleOutcome,
    decision: &Value,
    receipt_refs: &[String],
) -> Result<Option<crate::ResearchMindUpdate>> {
    if receipt_refs.is_empty() {
        return Ok(None);
    }
    let before_version = runtime
        .mind_state(actor_id)?
        .as_ref()
        .and_then(|state| state.get("after_version"))
        .and_then(Value::as_str)
        .unwrap_or("0")
        .parse::<u64>()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let after_version = before_version
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let content = serde_json::to_string(&json!({
        "schema": "realworld-demo.experience-memory/1",
        "actor_id": actor_id,
        "scheduler_key": scheduler_key,
        "decision": decision,
        "provider_output_kind": outcome.output.kind,
        "provider_output_text": outcome.output.text,
        "source_receipt_refs": receipt_refs,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    Ok(Some(crate::ResearchMindUpdate {
        actor_id: actor_id.into(),
        before_version: before_version.to_string(),
        after_version: after_version.to_string(),
        content,
        receipt_refs: receipt_refs.to_vec(),
    }))
}

fn product_authority_summary(
    runtime: &OpenRuntime,
    submission: OpenSubmission,
    intent: &ActionIntent,
) -> Result<ProductActorAuthoritySummary> {
    let event = submission.event.as_ref();
    let execution_status = runtime
        .research_action_intent_execution(&intent.intent_id)?
        .map(|execution| {
            execution["status"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))
        })
        .transpose()?;
    if event.is_some() && execution_status.is_none() {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let authority_status = match execution_status.as_deref() {
        Some("rejected") => "rejected",
        Some("executed" | "partial_replanned") => "accepted",
        _ => open_submission_authority_status(submission.status),
    };
    Ok(ProductActorAuthoritySummary {
        open_job_id: submission.job_id,
        submission_status: format!("{:?}", submission.status),
        authority_status: authority_status.into(),
        intent_id: intent.intent_id.clone(),
        proposal_digest: None,
        execution_status,
        event_id: event.map(|event| event.event_id.clone()),
        event_seq: event.map(|event| event.seq),
        event_digest: event.map(|event| event.event_digest.clone()),
    })
}

fn product_open_proposal_summary(
    submission: OpenSubmission,
    proposal: &OpenProposalDraft,
) -> Result<ProductActorAuthoritySummary> {
    let event = submission.event.as_ref();
    Ok(ProductActorAuthoritySummary {
        open_job_id: submission.job_id,
        submission_status: format!("{:?}", submission.status),
        authority_status: open_submission_authority_status(submission.status).into(),
        intent_id: String::new(),
        proposal_digest: Some(proposal.digest()?),
        execution_status: None,
        event_id: event.map(|event| event.event_id.clone()),
        event_seq: event.map(|event| event.seq),
        event_digest: event.map(|event| event.event_digest.clone()),
    })
}

fn open_submission_authority_status(status: OpenSubmissionStatus) -> &'static str {
    match status {
        OpenSubmissionStatus::Accepted | OpenSubmissionStatus::IdempotentReplay => "accepted",
        OpenSubmissionStatus::Rejected => "rejected",
        OpenSubmissionStatus::Clarify => "clarify",
        OpenSubmissionStatus::Rejudge => "rejudge",
        OpenSubmissionStatus::Queued => "queued",
    }
}

fn product_decision_value(normalization: &ModelDecisionNormalization) -> Result<Value> {
    if let Some(proposal) = normalization.open_proposal.as_ref() {
        return Ok(json!({
            "kind": "open_proposal",
            "proposal": serde_json::to_value(proposal)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        }));
    }
    if normalization.semantic_kind == "act" {
        let action = normalization
            .action_intent
            .as_ref()
            .and_then(|intent| intent.steps.first())
            .map(|step| serde_json::to_value(&step.action))
            .transpose()
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        Ok(json!({"kind": "act", "action": action}))
    } else if normalization.semantic_kind == "idle" {
        Ok(json!({"kind": "idle"}))
    } else {
        Ok(json!({
            "kind": normalization.semantic_kind,
            "text": normalization.output.text,
        }))
    }
}

fn commit_actor_open_proposal(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    outcome: &crate::RoleOutcome,
    proposal: &OpenProposalDraft,
    research: ResearchCommitRequest,
) -> Result<OpenSubmission> {
    let ticket = host.prepare_provider_commit(outcome)?;
    runtime.commit_provider_open_proposal(host, &ticket, outcome, proposal, research)
}

/// Persist the model's receipt-backed experience independently of the stable
/// structured mind.  The latter is updated only by the explicit
/// MindInterpreter flow in product_demo.rs.
fn persist_product_experience(
    runtime: &OpenRuntime,
    actor_id: &str,
    scheduler_key: &str,
    experience: Option<&crate::ResearchMindUpdate>,
    event_ref: Option<&crate::AcceptedOpenEventRef>,
) -> Result<()> {
    let Some(experience) = experience else {
        return Ok(());
    };
    let content = crate::wire::parse_json_persisted(experience.content.as_bytes())?;
    let digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(experience.content.as_bytes()))
    );
    let memory_id = format!("product-experience:{scheduler_key}:{digest}");
    runtime.append_product_experience(
        actor_id,
        &memory_id,
        &experience.receipt_refs,
        &content,
        event_ref,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor_response::normalize_model_decision_content_v2;

    #[test]
    fn directed_quotation_preserves_words_and_the_unique_listener_set() {
        let listeners = ["reader".to_owned(), "keeper".to_owned()];
        let reply = json!({"kind":"act", "action":{"kind":"COMMUNICATE","recipient_ids":listeners,
            "channel":"whisper", "speech_text":"Thanks"}});
        let mut choice =
            json!({"speech":"Thanks","channel":"whisper","listeners":["keeper","reader"]});
        for input in [
            "I whisper “Thanks” to them.",
            "I whisper 「Thanks」。",
            "I whisper \"Thanks\".",
        ] {
            let state = json!({"player_intent":{"original_text":input}});
            assert!(
                check_player_response(&state, &listeners, &reply, &choice, false).is_ok(),
                "{input}"
            );
        }
        let other = json!({"player_intent":{"original_text":"I whisper “Thanks for waiting”."}});
        assert!(check_player_response(&other, &listeners, &reply, &choice, false).is_err());
        let state = json!({"player_intent":{"original_text":"I whisper “Thanks” to them."}});
        for ids in [
            json!(["keeper", "keeper"]),
            json!(["keeper"]),
            json!(["keeper", "reader", "outsider"]),
        ] {
            choice["listeners"] = ids;
            assert!(check_player_response(&state, &listeners, &reply, &choice, false).is_err());
        }
    }

    #[test]
    fn product_decision_preserves_explicit_proposal_rejection() {
        let content = serde_json::to_vec(&json!({
            "kind": "open_proposal",
            "open_proposal": {
                "disposition": "reject",
                "reasoning_summary": "insufficient visible evidence",
                "evidence_refs": [],
                "unknowns": [],
                "changes": [],
                "reason_code": "MODEL_UNCERTAIN"
            }
        }))
        .unwrap();
        let normalized =
            normalize_model_decision_content_v2(&content, ResearchRole::ActorIntent, "product-job")
                .unwrap();
        let decision = product_decision_value(&normalized).unwrap();
        assert_eq!(decision["kind"], "open_proposal");
        assert_eq!(decision["proposal"]["disposition"], "reject");
        assert_eq!(decision["proposal"]["reason_code"], "MODEL_UNCERTAIN");
        assert!(normalized.action_intent.is_none());
        assert_eq!(
            open_submission_authority_status(OpenSubmissionStatus::Rejected),
            "rejected"
        );
    }
}
