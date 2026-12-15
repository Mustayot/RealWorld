//! Shared actor decision decoding and captured-response transitions.

use crate::open_wire::OpenProposalDraft;
use crate::research_domain::RESEARCH_PROTOCOL_VERSION;
use crate::{
    Action, ActionIntent, ActionStep, Error, OpenRuntime, OpenSubmission, PendingCall,
    ProviderResult, ResearchCommitRequest, ResearchHost, ResearchRole, Result, RoleOutput,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const MODEL_DECISION_WIRE_V1: &str = "G1_MODEL_DECISION_V1";
pub const MODEL_DECISION_WIRE_V2: &str = "G1_MODEL_DECISION_V2";
const MODEL_DECISION_DECODER_VERSION: &str = "research-model-decision-wire-v1/1";
pub(crate) const MODEL_DECISION_DECODER_VERSION_V2: &str = "research-model-decision-wire-v2/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum ModelDecisionAction {
    MOVE {
        destination_id: String,
    },
    TRANSFER {
        item_id: String,
        to_actor_id: String,
    },
    COMMUNICATE {
        recipient_ids: Vec<String>,
        channel: String,
        speech_text: String,
    },
    WAIT {
        duration_ms: u64,
    },
    INTERACT {
        target_id: String,
        affordance_id: String,
        #[serde(default)]
        arguments: BTreeMap<String, String>,
    },
    CLARIFY {
        missing_fields: Vec<String>,
    },
}

impl ModelDecisionAction {
    pub(crate) fn into_action(&self) -> Action {
        match self {
            Self::MOVE { destination_id } => Action::Move {
                destination_id: destination_id.clone(),
            },
            Self::TRANSFER {
                item_id,
                to_actor_id,
            } => Action::Transfer {
                item_id: item_id.clone(),
                to_actor_id: to_actor_id.clone(),
            },
            Self::COMMUNICATE {
                recipient_ids,
                channel,
                speech_text,
            } => Action::Communicate {
                recipient_ids: recipient_ids.clone(),
                channel: channel.clone(),
                speech_text: speech_text.clone(),
            },
            Self::WAIT { duration_ms } => Action::Wait {
                duration_ms: *duration_ms,
            },
            Self::INTERACT {
                target_id,
                affordance_id,
                arguments,
            } => Action::Interact {
                target_id: target_id.clone(),
                affordance_id: affordance_id.clone(),
                arguments: arguments.clone(),
            },
            Self::CLARIFY { missing_fields } => Action::Clarify {
                missing_fields: missing_fields.clone(),
            },
        }
    }

    fn kind_name(&self) -> &'static str {
        match self {
            Self::MOVE { .. } => "MOVE",
            Self::TRANSFER { .. } => "TRANSFER",
            Self::COMMUNICATE { .. } => "COMMUNICATE",
            Self::WAIT { .. } => "WAIT",
            Self::INTERACT { .. } => "INTERACT",
            Self::CLARIFY { .. } => "CLARIFY",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDecisionWireV1 {
    pub version: String,
    pub job_id: String,
    pub kind: String,
    pub action: Option<ModelDecisionAction>,
    pub text: String,
    pub requested_listener_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ModelDecisionNormalization {
    pub output: RoleOutput,
    pub action_intent: Option<ActionIntent>,
    pub semantic_kind: String,
    pub open_proposal: Option<OpenProposalDraft>,
    pub mapping_result: Value,
}

impl ModelDecisionWireV1 {
    pub fn normalize(
        &self,
        role: ResearchRole,
        expected_job_id: &str,
    ) -> Result<ModelDecisionNormalization> {
        if self.version != MODEL_DECISION_WIRE_V1
            || self.job_id != expected_job_id
            || self.text.len() > 4096
            || self.requested_listener_ids.len() > 32
            || !matches!(self.kind.as_str(), "idle" | "act" | "speak" | "clarify")
            || !self.requested_listener_ids.is_empty()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let (action_intent, normalized_text, action_kind) = match self.kind.as_str() {
            "act" => {
                let wire_action = self
                    .action
                    .as_ref()
                    .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
                let action_kind = wire_action.kind_name();
                let intent_id = format!("{expected_job_id}-intent");
                let step_id = format!("{expected_job_id}-step-0");
                let intent = ActionIntent::with_id(
                    intent_id.clone(),
                    vec![ActionStep {
                        step_id: step_id.clone(),
                        depends_on: Vec::new(),
                        action: wire_action.into_action(),
                    }],
                )?;
                let text =
                    serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                (
                    Some(intent),
                    text,
                    Some(json!({
                        "wire_action_kind": action_kind,
                        "generated_intent_id": intent_id,
                        "generated_step_id": step_id,
                    })),
                )
            }
            _ if self.action.is_none() => (None, self.text.clone(), None),
            _ => return Err(Error::new("INVALID_SCHEMA")),
        };
        let output = RoleOutput {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            job_id: expected_job_id.into(),
            kind: self.kind.clone(),
            text: normalized_text,
            requested_listener_ids: Vec::new(),
        };
        output.validate(role, expected_job_id)?;
        if let Some(intent) = &action_intent {
            intent.validate()?;
        }
        Ok(ModelDecisionNormalization {
            output,
            action_intent,
            semantic_kind: self.kind.clone(),
            open_proposal: None,
            mapping_result: json!({
                "result": "normalized",
                "decoder_version": MODEL_DECISION_DECODER_VERSION,
                "wire_schema": MODEL_DECISION_WIRE_V1,
                "kind": self.kind,
                "semantic_kind": self.kind,
                "technical_ids_generated": action_kind,
            }),
        })
    }
}

pub fn normalize_model_decision_content(
    content: &[u8],
    role: ResearchRole,
    expected_job_id: &str,
) -> Result<ModelDecisionNormalization> {
    let decision: ModelDecisionWireV1 =
        serde_json::from_slice(content).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    decision.normalize(role, expected_job_id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDecisionWireV2 {
    pub kind: String,
    #[serde(default)]
    pub action: Option<ModelDecisionAction>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub open_proposal: Option<OpenProposalDraft>,
}

impl ModelDecisionWireV2 {
    pub fn normalize(
        &self,
        role: ResearchRole,
        expected_job_id: &str,
    ) -> Result<ModelDecisionNormalization> {
        if self.kind.is_empty()
            || self.text.as_ref().is_some_and(|text| text.len() > 4096)
            || (self.kind != "open_proposal" && self.open_proposal.is_some())
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let (
            semantic_kind,
            output_kind,
            action_intent,
            normalized_text,
            action_kind,
            open_proposal,
        ) = match self.kind.as_str() {
            "act" => {
                if self.text.is_some() {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                let wire_action = self
                    .action
                    .as_ref()
                    .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
                let action_kind = wire_action.kind_name();
                let intent_id = format!("{expected_job_id}-intent");
                let step_id = format!("{expected_job_id}-step-0");
                let intent = ActionIntent::with_id(
                    intent_id.clone(),
                    vec![ActionStep {
                        step_id: step_id.clone(),
                        depends_on: Vec::new(),
                        action: wire_action.into_action(),
                    }],
                )?;
                let text =
                    serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                (
                    "act",
                    "act",
                    Some(intent),
                    text,
                    Some(json!({
                        "semantic_action_kind": action_kind,
                        "host_generated_intent_id": intent_id,
                        "host_generated_step_id": step_id,
                    })),
                    None,
                )
            }
            "idle" => {
                if self.action.is_some() || self.text.is_some() {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                ("idle", "idle", None, "idle".into(), None, None)
            }
            "speak" | "clarify" => {
                if self.action.is_some() {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                let text = self
                    .text
                    .clone()
                    .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
                (
                    self.kind.as_str(),
                    self.kind.as_str(),
                    None,
                    text,
                    None,
                    None,
                )
            }
            "open_proposal" => {
                if self.action.is_some() || self.text.is_some() {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                let proposal = self
                    .open_proposal
                    .clone()
                    .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
                proposal.validate()?;
                let proposal_digest = proposal.digest()?;
                (
                    "open_proposal",
                    "act",
                    None,
                    format!("open_proposal:{proposal_digest}"),
                    Some(json!({
                        "semantic_kind": "open_proposal",
                        "proposal_digest": proposal_digest,
                    })),
                    Some(proposal),
                )
            }
            _ => return Err(Error::new("INVALID_SCHEMA")),
        };
        let output = RoleOutput {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            job_id: expected_job_id.into(),
            kind: output_kind.into(),
            text: normalized_text,
            requested_listener_ids: Vec::new(),
        };
        output.validate(role, expected_job_id)?;
        if let Some(intent) = &action_intent {
            intent.validate()?;
        }
        Ok(ModelDecisionNormalization {
            output,
            action_intent,
            semantic_kind: semantic_kind.into(),
            open_proposal: open_proposal.clone(),
            mapping_result: json!({
                "result": "normalized",
                "decoder_version": MODEL_DECISION_DECODER_VERSION_V2,
                "wire_schema": MODEL_DECISION_WIRE_V2,
                "model_kind": self.kind,
                "semantic_kind": semantic_kind,
                "technical_fields_sealed_by_host": true,
                "host_generated": action_kind,
                "open_proposal": open_proposal,
            }),
        })
    }
}

pub fn normalize_model_decision_content_v2(
    content: &[u8],
    role: ResearchRole,
    expected_job_id: &str,
) -> Result<ModelDecisionNormalization> {
    let decision: ModelDecisionWireV2 =
        serde_json::from_slice(content).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    decision.normalize(role, expected_job_id)
}

#[derive(Debug, Clone)]
pub struct MultiActorProviderExchange {
    pub result: ProviderResult,
    pub decision_basis: Value,
    pub provider_mode: String,
    pub model_label_status: String,
    pub external_request: bool,
    pub real_model_call: bool,
    pub diagnostics: Option<Value>,
}

// The inner error is a recorded provider protocol failure. The historical
// runner turns it into a stop report while the product propagates the code.
pub(crate) fn normalize_captured_actor_response(
    host: &mut ResearchHost,
    pending: &PendingCall,
    result: &ProviderResult,
) -> Result<Result<ModelDecisionNormalization>> {
    let normalized = normalize_model_decision_content_v2(
        &result.content_bytes,
        ResearchRole::ActorIntent,
        &pending.job_id,
    );
    record_normalization(host, pending, result, normalized)
}

/// An optional attention judgment on public group speech only. This cannot
/// select an audience, change a role output, or release a prior response.
pub(crate) fn normalize_group_speech(
    host: &mut ResearchHost,
    pending: &PendingCall,
    result: &ProviderResult,
    listeners: &[String],
) -> Result<Result<ModelDecisionNormalization>> {
    let normalized = (|| {
        let invalid = || Error::new("INVALID_SCHEMA");
        let mut raw =
            crate::wire::parse_json_strict(&result.content_bytes).map_err(|_| invalid())?;
        let aside = raw.as_object_mut().ok_or_else(invalid)?.remove("aside_to");
        let wire: ModelDecisionWireV2 = serde_json::from_value(raw).map_err(|_| invalid())?;
        let mut normalized = wire.normalize(ResearchRole::ActorIntent, &pending.job_id)?;
        if let Some(aside) = aside {
            let id = aside.as_str().ok_or_else(invalid)?;
            if normalized.semantic_kind != "speak"
                || id == "player"
                || !listeners.iter().any(|actor| actor == id)
                || !listeners.iter().any(|actor| actor == "player")
            {
                return Err(invalid());
            }
            normalized.mapping_result["aside_to"] = aside;
            normalized.mapping_result["decoder_version"] = json!(GROUP_SPEECH_DECODER);
        }
        Ok(normalized)
    })();
    record_normalization(host, pending, result, normalized)
}

const GROUP_SPEECH_DECODER: &str = "product-group-speech-v2/1";

/// Only ordinary player turns carry the additional choice judgment.
/// Decode the inner V2 decision unchanged; never rewrite captured bytes or
/// broaden the grammar accepted by research or independent actors.
pub(crate) fn normalize_captured_player_response(
    host: &mut ResearchHost,
    bound: bool,
    pending: &PendingCall,
    result: &ProviderResult,
) -> Result<Result<ModelDecisionNormalization>> {
    let normalized = (|| {
        let invalid = || Error::new("INVALID_SCHEMA");
        let mut raw =
            crate::wire::parse_json_strict(&result.content_bytes).map_err(|_| invalid())?;
        let choice = raw
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("player_choice");
        // The general change enum may discard unknown fields. Never let a
        // second instruction disappear inside an otherwise bound effect.
        let supplied = bound.then(|| raw["open_proposal"]["changes"].clone());
        let wire: ModelDecisionWireV2 = serde_json::from_value(raw).map_err(|_| invalid())?;
        let mut normalized = wire.normalize(ResearchRole::ActorIntent, &pending.job_id)?;
        if supplied
            .is_some_and(|changes| changes != normalized.mapping_result["open_proposal"]["changes"])
        {
            return Err(invalid());
        }
        if let Some(choice) = choice {
            if !choice.is_object() {
                return Err(invalid());
            }
            normalized.mapping_result["player_choice"] = choice;
            normalized.mapping_result["decoder_version"] = json!(PLAYER_CHOICE_DECODER);
        }
        Ok(normalized)
    })();
    record_normalization(host, pending, result, normalized)
}

const PLAYER_CHOICE_DECODER: &str = "product-player-choice-v2/1";
pub(crate) const PLAYER_CAUSE_ONLY_V2: &str = "product-player-choice-v2/2";
pub(crate) const PLAYER_BOUND_ACTION_V3: &str = "product-player-choice-v2/3";

/// Derive the audit prefix only after the exact host input and the model's
/// complete ordered effects have passed the ordinary player checks. The
/// original capture remains intact; standard normalization binds the new
/// summary into the proposal and role output digests before approval.
pub(crate) fn derive_player_audit_summary(
    current: &mut ModelDecisionNormalization,
    job_id: &str,
    summary: String,
    bound: bool,
) -> Result<()> {
    let mut draft = current
        .open_proposal
        .clone()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
    if bound {
        let [crate::OpenChange::FactAssert { qualifiers, .. }] = draft.changes.as_mut_slice()
        else {
            return Err(Error::new("INVALID_SCHEMA"));
        };
        if qualifiers
            .insert("cause".into(), draft.reasoning_summary.clone())
            .is_some()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    draft.reasoning_summary = summary;
    let mut derived = ModelDecisionWireV2 {
        kind: "open_proposal".into(),
        action: None,
        text: None,
        open_proposal: Some(draft),
    }
    .normalize(ResearchRole::ActorIntent, job_id)?;
    derived.mapping_result["player_choice"] = current.mapping_result["player_choice"].clone();
    derived.mapping_result["decoder_version"] = json!(if bound {
        PLAYER_BOUND_ACTION_V3
    } else {
        PLAYER_CAUSE_ONLY_V2
    });
    derived.mapping_result["host_derivation"] = json!({
        "field": "open_proposal.reasoning_summary",
        "prefix": "bound_player_input",
        "cause": "validated_provider_summary"
    });
    if bound {
        derived.mapping_result["host_derivation"]["additional_field"] =
            json!("open_proposal.changes[0].qualifiers.cause");
    }
    *current = derived;
    Ok(())
}

fn record_normalization(
    host: &mut ResearchHost,
    pending: &PendingCall,
    result: &ProviderResult,
    normalized: Result<ModelDecisionNormalization>,
) -> Result<Result<ModelDecisionNormalization>> {
    if let Err(error) = &normalized {
        host.record_protocol_invalid_response(
            &pending.call_id,
            &pending.request_digest,
            result,
            error.code(),
        )?;
    }
    Ok(normalized)
}

pub(crate) fn accept_normalized_actor_response(
    host: &mut ResearchHost,
    pending: &PendingCall,
    result: ProviderResult,
    normalization: &ModelDecisionNormalization,
) -> Result<crate::RoleOutcome> {
    host.accept_derived_role_output(
        &pending.call_id,
        &pending.request_digest,
        result,
        normalization.output.clone(),
        if normalization.mapping_result["decoder_version"] == PLAYER_BOUND_ACTION_V3 {
            PLAYER_BOUND_ACTION_V3
        } else if normalization
            .mapping_result
            .get("host_derivation")
            .is_some()
        {
            PLAYER_CAUSE_ONLY_V2
        } else if normalization.mapping_result.get("player_choice").is_some() {
            PLAYER_CHOICE_DECODER
        } else if normalization.mapping_result.get("aside_to").is_some() {
            GROUP_SPEECH_DECODER
        } else {
            MODEL_DECISION_DECODER_VERSION_V2
        },
        MODEL_DECISION_WIRE_V2,
        normalization.mapping_result.clone(),
    )
}

pub(crate) fn commit_actor_provider_action(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    outcome: &crate::RoleOutcome,
    research: ResearchCommitRequest,
) -> Result<OpenSubmission> {
    let ticket = host.prepare_provider_commit(outcome)?;
    runtime.commit_provider_role_outcome(host, &ticket, outcome, research)
}
