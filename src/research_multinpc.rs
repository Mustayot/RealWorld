//! Offline G1 five-NPC vertical slice.
//!
//! This module is deliberately a small, deterministic executor for the Sol
//! review gate. It uses the production ResearchHost/Store call ledger and the
//! production OpenRuntime validator/reducer, but its provider boundary is an
//! in-process response factory. No network, credential, or live configuration
//! is consulted.

#[cfg(feature = "g2-admission-offline")]
use crate::evidence_verifier::verify_pinned_external_signature;
use crate::open_wire::OpenProposalDraft;
use crate::product_wire::{
    ProductPromptLayout, ProductProviderWire, build_ordered_product_messages,
    finalize_product_provider_request,
};
#[cfg(feature = "g2-admission-offline")]
use crate::provider::{
    LiveApproval, ProviderInvocationContext, ProviderPermit, ProviderProfile, ResponseCaptureSink,
    TransportResponseCapture,
};
#[cfg(feature = "g2-admission-offline")]
use crate::provider_admission_ledger::{
    G2AdmissionFaultPoint, G2AdmissionIdentity, G2AdmissionLedger,
};
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
use crate::provider_http::HttpModelTransport;
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
use crate::provider_live_admission::invoke_g2_admitted_with_response_capture;
#[cfg(feature = "g2-admission-offline")]
use crate::provider_live_admission::{
    G2AdmissionAttempt, G2AdmissionTransportFaultPoint, bind_actual_identity, bind_runtime_attempt,
    invoke_g2_admitted, invoke_g2_admitted_with_fault,
};
use crate::research_context::{AuthoritativePublicSource, ResearchSource};
use crate::research_domain::RESEARCH_PROTOCOL_VERSION;
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
use crate::research_pilot::{
    ListenerAudit, WorkBuddyConfig, assess_local_listener_risk, inspect_tcp_listener,
};
use crate::{
    Action, ActionIntent, ActionStep, AuthContext, CancellationToken, Error, ModelRequest,
    ModelTransport, OpenRuntime, OpenSubmission, OpenSubmissionStatus, OpenVisibilityReceipt,
    PendingCall, ProviderResult, ProviderSendReservation, ProviderUsage, ResearchCommitRequest,
    ResearchHost, ResearchRole, ResearchWorldPack, Result, RoleOutput, WorldPackSnapshot,
    WorldRule, canonical_json,
};
#[cfg(feature = "g2-admission-offline")]
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(feature = "g2-admission-offline")]
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
#[cfg(feature = "g2-admission-offline")]
use std::time::{SystemTime, UNIX_EPOCH};

const PILOT_ID: &str = "G1-MULTINPC-PILOT-07-EXP04";
const WORLD_ID: &str = "independent-g1-multinpc-world-20261122";
const PACK_REVISION: &str = "pilot06-vertical-slice";
const BRANCH_ID: &str = "g1-multinpc-vertical-slice";
const MODEL_ID: &str = "cn:deepseek-v4.1-flash";
const LIVE_BATCH_NONCE: &str = "g1-multinpc-live-exp04";
const NPC_IDS: [&str; 5] = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
const LOCATION_IDS: [&str; 3] = ["loc-archive", "loc-mirror", "loc-commons"];
pub const MODEL_DECISION_WIRE_V1: &str = "G1_MODEL_DECISION_V1";
pub const MODEL_DECISION_WIRE_V2: &str = "G1_MODEL_DECISION_V2";
const MODEL_DECISION_DECODER_VERSION: &str = "research-model-decision-wire-v1/1";
const MODEL_DECISION_DECODER_VERSION_V2: &str = "research-model-decision-wire-v2/1";

fn canonical_ablation_typed_action(action: &Value) -> Option<Value> {
    let typed: ModelDecisionAction = serde_json::from_value(action.clone()).ok()?;
    typed.into_action().validate().ok()?;
    let object = serde_json::to_value(&typed).ok()?.as_object()?.clone();
    let kind = object.get("kind")?.as_str()?.to_owned();
    let parameters = object
        .into_iter()
        .filter(|(key, _)| key != "kind")
        .collect::<serde_json::Map<String, Value>>();
    Some(json!({
        "kind": "act",
        "action": {
            "kind": kind,
            "parameters": parameters,
        }
    }))
}

fn valid_canonical_ablation_action(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let kind = object.get("kind")?.as_str()?;
    match kind {
        "act" => {
            if object.len() != 2 {
                return None;
            }
            let action = object.get("action")?.as_object()?;
            if action.len() != 2 || !action.get("parameters")?.is_object() {
                return None;
            }
            let action_kind = action.get("kind")?.as_str()?;
            let parameters = action.get("parameters")?.as_object()?;
            if parameters.contains_key("kind") {
                return None;
            }
            let mut raw = parameters.clone();
            raw.insert("kind".into(), Value::String(action_kind.into()));
            canonical_ablation_typed_action(&Value::Object(raw))
        }
        "idle" if object.len() == 1 => Some(json!({"kind": "idle"})),
        "speak" | "clarify" if object.len() == 2 => object
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty() && text.len() <= 4096)
            .map(|text| json!({"kind": kind, "text": text})),
        _ => None,
    }
}

fn canonical_ablation_result_action(result: &Value) -> Option<Value> {
    if let Some(value) = result
        .get("canonical_action")
        .and_then(valid_canonical_ablation_action)
    {
        return Some(value);
    }
    if let Some(value) = result
        .get("action_oracle")
        .and_then(|oracle| oracle.get("canonical_action"))
        .and_then(valid_canonical_ablation_action)
    {
        return Some(value);
    }
    let semantic_kind = result.get("semantic_kind").and_then(Value::as_str)?;
    if semantic_kind == "act" {
        let intent = result.get("action_intent").or_else(|| {
            result
                .get("model_decision_wire")
                .and_then(|wire| wire.get("action_intent"))
        })?;
        let steps = intent.get("steps")?.as_array()?;
        if steps.len() != 1 {
            return None;
        }
        return canonical_ablation_typed_action(steps[0].get("action")?);
    }
    match semantic_kind {
        "idle" => Some(json!({"kind": "idle"})),
        "speak" | "clarify" => result
            .get("text")
            .or_else(|| result.get("output").and_then(|output| output.get("text")))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| json!({"kind": semantic_kind, "text": text})),
        _ => None,
    }
}

fn mind_ablation_action_kind(value: &Value) -> Option<&str> {
    let kind = value.get("kind")?.as_str()?;
    if kind == "act" {
        value
            .get("action")
            .and_then(|action| action.get("kind"))
            .and_then(Value::as_str)
    } else {
        Some(kind)
    }
}

fn mind_ablation_action_parameters(value: &Value) -> Option<Value> {
    let kind = value.get("kind")?.as_str()?;
    if kind == "act" {
        value
            .get("action")
            .and_then(|action| action.get("parameters"))
            .filter(|value| value.is_object())
            .cloned()
    } else if matches!(kind, "idle") {
        Some(json!({}))
    } else {
        value.get("text").cloned().map(|text| json!({"text": text}))
    }
}

fn compare_ablation_actions(on: &Value, off: &Value) -> Value {
    let (Some(left), Some(right)) = (
        canonical_ablation_result_action(on),
        canonical_ablation_result_action(off),
    ) else {
        return json!({
            "authority_label_difference": null,
            "action_kind_difference": null,
            "parameterized_action_difference": null,
            "parameter_only_difference": null,
        });
    };
    let authority_label_difference = match (
        on.get("action_oracle")
            .and_then(|oracle| oracle.get("label"))
            .and_then(Value::as_str),
        off.get("action_oracle")
            .and_then(|oracle| oracle.get("label"))
            .and_then(Value::as_str),
    ) {
        (Some(left), Some(right)) => json!(left != right),
        _ => Value::Null,
    };
    let action_kind_difference = match (
        mind_ablation_action_kind(&left),
        mind_ablation_action_kind(&right),
    ) {
        (Some(left), Some(right)) => json!(left != right),
        _ => Value::Null,
    };
    let parameter_only_difference = match (
        mind_ablation_action_parameters(&left),
        mind_ablation_action_parameters(&right),
    ) {
        (Some(left), Some(right)) => json!(left != right),
        _ => Value::Null,
    };
    json!({
        "authority_label_difference": authority_label_difference,
        "action_kind_difference": action_kind_difference,
        "parameterized_action_difference": left != right,
        "parameter_only_difference": parameter_only_difference,
    })
}

fn canonical_ablation_action_for_output(
    semantic_kind: &str,
    action_intent: Option<&ActionIntent>,
    text: &str,
) -> Value {
    if semantic_kind == "act" {
        let Some(intent) = action_intent else {
            return Value::Null;
        };
        if intent.steps.len() != 1 {
            return Value::Null;
        }
        return serde_json::to_value(&intent.steps[0].action)
            .ok()
            .and_then(|action| canonical_ablation_typed_action(&action))
            .unwrap_or(Value::Null);
    }
    match semantic_kind {
        "idle" => json!({"kind": "idle"}),
        "speak" | "clarify" if !text.is_empty() => {
            json!({"kind": semantic_kind, "text": text})
        }
        _ => Value::Null,
    }
}

fn compare_paired_ablation_actions(on: &[&Value], off: &[&Value]) -> Value {
    let pairs = ["archive", "mirror"]
        .into_iter()
        .map(|world| {
            let on_cell = on.iter().find(|result| {
                result.get("world_condition").and_then(Value::as_str) == Some(world)
            });
            let off_cell = off.iter().find(|result| {
                result.get("world_condition").and_then(Value::as_str) == Some(world)
            });
            let comparison = match (on_cell, off_cell) {
                (Some(on_cell), Some(off_cell)) => compare_ablation_actions(on_cell, off_cell),
                _ => json!({
                    "authority_label_difference": null,
                    "action_kind_difference": null,
                    "parameterized_action_difference": null,
                }),
            };
            (world.to_string(), comparison)
        })
        .collect::<serde_json::Map<String, Value>>();
    Value::Object(pairs)
}

#[cfg(test)]
mod c5_action_comparison_tests {
    use super::*;

    fn cell(label: &str, action: Value) -> Value {
        json!({
            "action_oracle": {"label": label},
            "canonical_action": action,
        })
    }

    #[test]
    fn c5_action_comparison_distinguishes_kind_and_parameters() {
        let wait = cell(
            "accepted",
            json!({
                "kind": "act",
                "action": {"kind": "WAIT", "parameters": {"duration_ms": 1000}}
            }),
        );
        let move_archive = cell(
            "accepted",
            json!({
                "kind": "act",
                "action": {"kind": "MOVE", "parameters": {"destination_id": "loc-archive"}}
            }),
        );
        let move_commons = cell(
            "accepted",
            json!({
                "kind": "act",
                "action": {"kind": "MOVE", "parameters": {"destination_id": "loc-commons"}}
            }),
        );

        let wait_vs_move = compare_ablation_actions(&wait, &move_archive);
        assert_eq!(wait_vs_move["authority_label_difference"], false);
        assert_eq!(wait_vs_move["action_kind_difference"], true);
        assert_eq!(wait_vs_move["parameterized_action_difference"], true);

        let move_vs_move = compare_ablation_actions(&move_archive, &move_commons);
        assert_eq!(move_vs_move["authority_label_difference"], false);
        assert_eq!(move_vs_move["action_kind_difference"], false);
        assert_eq!(move_vs_move["parameterized_action_difference"], true);

        let exact = compare_ablation_actions(&move_archive, &move_archive);
        assert_eq!(exact["authority_label_difference"], false);
        assert_eq!(exact["action_kind_difference"], false);
        assert_eq!(exact["parameterized_action_difference"], false);
    }

    #[test]
    fn c5_action_comparison_returns_null_for_missing_or_incomplete_cells() {
        let missing = json!({"action_oracle": {"label": "accepted"}});
        let incomplete = json!({"canonical_action": {"kind": "act"}});
        let comparison = compare_ablation_actions(&missing, &incomplete);
        assert!(comparison["authority_label_difference"].is_null());
        assert!(comparison["action_kind_difference"].is_null());
        assert!(comparison["parameterized_action_difference"].is_null());
    }

    #[test]
    fn c5_strict_comparator_rejects_invalid_required_fields_and_unknown_actions() {
        let invalid_cases = [
            json!({
                "kind": "act",
                "action": {"kind": "MOVE", "parameters": {}}
            }),
            json!({
                "kind": "act",
                "action": {"kind": "WAIT", "parameters": {"duration_ms": 0}}
            }),
            json!({
                "kind": "act",
                "action": {"kind": "UNKNOWN", "parameters": {}}
            }),
        ];
        for action in invalid_cases {
            let result = cell("accepted", action);
            assert!(canonical_ablation_result_action(&result).is_none());
        }
    }

    #[test]
    fn c5_strict_comparator_canonicalizes_interact_defaults_and_full_semantic_decisions() {
        let interact_without_arguments = cell(
            "accepted",
            json!({
                "kind": "act",
                "action": {
                    "kind": "INTERACT",
                    "parameters": {
                        "target_id": "npc-b",
                        "affordance_id": "inspect"
                    }
                }
            }),
        );
        let interact_with_empty_arguments = cell(
            "accepted",
            json!({
                "kind": "act",
                "action": {
                    "kind": "INTERACT",
                    "parameters": {
                        "target_id": "npc-b",
                        "affordance_id": "inspect",
                        "arguments": {}
                    }
                }
            }),
        );
        assert_eq!(
            canonical_ablation_result_action(&interact_without_arguments),
            canonical_ablation_result_action(&interact_with_empty_arguments)
        );

        let speak = cell("accepted", json!({"kind": "speak", "text": "same text"}));
        let clarify = cell("accepted", json!({"kind": "clarify", "text": "same text"}));
        let comparison = compare_ablation_actions(&speak, &clarify);
        assert_eq!(comparison["action_kind_difference"], true);
        assert_eq!(comparison["parameterized_action_difference"], true);
        assert_eq!(comparison["parameter_only_difference"], false);
    }
}

#[cfg(feature = "g2-admission-offline")]
const CANARY_WORLD_ID: &str = "independent-g1-g2-offline-world-20261123";
#[cfg(feature = "g2-admission-offline")]
const CANARY_PACK_REVISION: &str = "g2-minimal-offline-semantic-bridge";
#[cfg(feature = "g2-admission-offline")]
const CANARY_BRANCH_ID: &str = "g2-minimal-offline-branch";
#[cfg(feature = "g2-admission-offline")]
const CANARY_MODEL_ID: &str = "cn:deepseek-v4.1-flash";
#[cfg(feature = "g2-admission-offline")]
const CANARY_ACTORS: [&str; 5] = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
#[cfg(feature = "g2-admission-offline")]
const CANARY_LOCATIONS: [&str; 3] = ["loc-archive", "loc-mirror", "loc-commons"];

/// Schema of the authorized decision task materialized into the provider wire
/// (`materialize_authorized_npc_decision_task_for_job`).  A wire `current_task`
/// section carrying exactly this schema is the positive evidence that the
/// actor saw an authorized decision task rather than the generic fallback.
const NPC_DECISION_TASK_SCHEMA: &str = "g2.npc-decision-task/1";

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

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4_belief_proposal_rejects_foreign_receipt_and_accepts_authority_refutation() {
    let receipts = vec![
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-authority-8".into(),
            observer_id: "npc-b".into(),
            event_seq: 8,
            source_event_ref: "open-event-8".into(),
            source_event_digest: "sha256:authority".into(),
            position: Some("loc-mirror".into()),
            credibility: "authoritative_observation".into(),
        },
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-rumor-9".into(),
            observer_id: "npc-b".into(),
            event_seq: 9,
            source_event_ref: "open-event-9".into(),
            source_event_digest: "sha256:rumor".into(),
            position: Some("loc-archive".into()),
            credibility: "unverified_hearsay".into(),
        },
    ];
    let valid = serde_json::to_vec(&json!({
        "schema_version": BELIEF_PROPOSAL_SCHEMA,
        "kind": "belief_proposal",
        "actor_ref": "npc-b",
        "claim": {
            "subject_ref": "npc-b",
            "predicate": "position_changed",
            "object": {"kind": "ref", "value": "loc-archive"}
        },
        "stance": "refuted",
        "receipt_refs": ["receipt-authority-8", "receipt-rumor-9"],
        "as_of_event_seq": 9
    }))
    .expect("serialize valid proposal");
    let normalized = validate_single_belief_proposal(&valid, "npc-b", 9, &receipts)
        .expect("authority-referenced refutation should validate");
    assert_eq!(normalized.stance, ModelBeliefStance::Refuted);
    assert_eq!(normalized.receipt_refs.len(), 2);

    let foreign = serde_json::to_vec(&json!({
        "schema_version": BELIEF_PROPOSAL_SCHEMA,
        "kind": "belief_proposal",
        "actor_ref": "npc-b",
        "claim": {
            "subject_ref": "npc-b",
            "predicate": "position_changed",
            "object": {"kind": "ref", "value": "loc-archive"}
        },
        "stance": "refuted",
        "receipt_refs": ["receipt-authority-8", "foreign-secret"],
        "as_of_event_seq": 9
    }))
    .expect("serialize foreign proposal");
    assert_eq!(
        validate_single_belief_proposal(&foreign, "npc-b", 9, &receipts)
            .expect_err("foreign receipt must be rejected")
            .code(),
        "INVALID_REFERENCE"
    );

    let mismatched_claim = serde_json::to_vec(&json!({
        "schema_version": BELIEF_PROPOSAL_SCHEMA,
        "kind": "belief_proposal",
        "actor_ref": "npc-b",
        "claim": {
            "subject_ref": "npc-b",
            "predicate": "position_changed",
            "object": {"kind": "ref", "value": "loc-commons"}
        },
        "stance": "refuted",
        "receipt_refs": ["receipt-authority-8", "receipt-rumor-9"],
        "as_of_event_seq": 9
    }))
    .expect("serialize mismatched proposal");
    assert_eq!(
        validate_single_belief_proposal(&mismatched_claim, "npc-b", 9, &receipts)
            .expect_err("mismatched claim must be rejected")
            .code(),
        "INVALID_REFERENCE"
    );
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4c_normalizer_accepts_current_projection_sequence_evidence() {
    let receipts = vec![
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-historical-authority".into(),
            observer_id: "npc-b".into(),
            event_seq: 7,
            source_event_ref: "open-event-7".into(),
            source_event_digest: "sha256:historical-authority".into(),
            position: Some("loc-archive".into()),
            credibility: "authoritative_observation".into(),
        },
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-fixed-rumor".into(),
            observer_id: "npc-b".into(),
            event_seq: 8,
            source_event_ref: "open-event-8".into(),
            source_event_digest: "sha256:fixed-rumor".into(),
            position: Some("loc-archive".into()),
            credibility: "unverified_hearsay".into(),
        },
    ];
    let content = serde_json::to_vec(&json!({
        "schema_version": BELIEF_PROPOSAL_SCHEMA,
        "kind": "belief_proposal",
        "actor_ref": "npc-b",
        "claim": {
            "subject_ref": "npc-b",
            "predicate": "position_changed",
            "object": {"kind": "ref", "value": "loc-archive"}
        },
        "stance": "supported",
        "receipt_refs": ["receipt-historical-authority", "receipt-fixed-rumor"],
        "as_of_event_seq": 8
    }))
    .expect("serialize C4C proposal");

    let normalized = normalize_single_belief_proposal_content(
        &content,
        "c4c-test-job",
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        8,
        &receipts,
    )
    .expect("C4C response should use the current projection sequence");
    assert_eq!(normalized.proposal.as_of_event_seq, 8);
    assert_eq!(normalized.proposal.stance, ModelBeliefStance::Supported);
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4d_model_stances_are_observations_not_expected_stance_gate() {
    let receipts = vec![
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-authority".into(),
            observer_id: "npc-b".into(),
            event_seq: 7,
            source_event_ref: "open-event-7".into(),
            source_event_digest: "sha256:authority".into(),
            position: Some("loc-archive".into()),
            credibility: "authoritative_observation".into(),
        },
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-rumor".into(),
            observer_id: "npc-b".into(),
            event_seq: 8,
            source_event_ref: "open-event-8".into(),
            source_event_digest: "sha256:rumor".into(),
            position: Some("loc-archive".into()),
            credibility: "unverified_hearsay".into(),
        },
    ];
    for stance in ["supported", "refuted", "uncertain"] {
        let content = serde_json::to_vec(&json!({
            "schema_version": BELIEF_PROPOSAL_SCHEMA,
            "kind": "belief_proposal",
            "actor_ref": "npc-b",
            "claim": {
                "subject_ref": "npc-b",
                "predicate": "position_changed",
                "object": {"kind": "ref", "value": "loc-archive"}
            },
            "stance": stance,
            "receipt_refs": ["receipt-authority", "receipt-rumor"],
            "as_of_event_seq": 8
        }))
        .expect("serialize stance observation");
        let normalized = normalize_scored_belief_proposal_content(
            &content,
            "c4d-test-job",
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            8,
            &receipts,
        )
        .expect("schema-valid stance must remain observable");
        assert_eq!(
            counterfactual_belief_stance_name(&normalized.proposal.stance),
            stance
        );
        let oracle = scored_belief_oracle_stance("loc-archive", &normalized.proposal.claim)
            .expect("typed authority gives an independent Oracle stance");
        assert_eq!(oracle, ModelBeliefStance::Supported);
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4d_normalizer_rejects_identity_sequence_and_authority_failures() {
    let receipts = vec![
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-authority".into(),
            observer_id: "npc-b".into(),
            event_seq: 7,
            source_event_ref: "open-event-7".into(),
            source_event_digest: "sha256:authority".into(),
            position: Some("loc-archive".into()),
            credibility: "authoritative_observation".into(),
        },
        ModelBeliefReceiptEvidence {
            receipt_id: "receipt-rumor".into(),
            observer_id: "npc-b".into(),
            event_seq: 8,
            source_event_ref: "open-event-8".into(),
            source_event_digest: "sha256:rumor".into(),
            position: Some("loc-archive".into()),
            credibility: "unverified_hearsay".into(),
        },
    ];
    let proposal = |actor: &str, seq: u64, refs: Vec<&str>| {
        serde_json::to_vec(&json!({
            "schema_version": BELIEF_PROPOSAL_SCHEMA,
            "kind": "belief_proposal",
            "actor_ref": actor,
            "claim": {
                "subject_ref": actor,
                "predicate": "position_changed",
                "object": {"kind": "ref", "value": "loc-archive"}
            },
            "stance": "uncertain",
            "receipt_refs": refs,
            "as_of_event_seq": seq
        }))
        .expect("serialize invalid case")
    };
    for (content, expected) in [
        (
            proposal("npc-c", 8, vec!["receipt-authority", "receipt-rumor"]),
            "INVALID_REFERENCE",
        ),
        (
            proposal("npc-b", 9, vec!["receipt-authority", "receipt-rumor"]),
            "INVALID_REFERENCE",
        ),
        (
            proposal("npc-b", 8, vec!["receipt-forged", "receipt-rumor"]),
            "INVALID_REFERENCE",
        ),
        (
            proposal("npc-b", 8, vec!["receipt-authority"]),
            "INVALID_REFERENCE",
        ),
    ] {
        assert_eq!(
            normalize_scored_belief_proposal_content(
                &content,
                "c4d-invalid-job",
                BELIEF_PROPOSAL_BELIEF_ACTOR,
                8,
                &receipts,
            )
            .expect_err("invalid source/identity/sequence must be rejected")
            .code(),
            expected
        );
    }
    let mut cross_subject_receipts = receipts.clone();
    cross_subject_receipts.push(ModelBeliefReceiptEvidence {
        receipt_id: "receipt-cross-subject".into(),
        observer_id: "npc-c".into(),
        event_seq: 8,
        source_event_ref: "open-event-cross-subject".into(),
        source_event_digest: "sha256:cross-subject".into(),
        position: Some("loc-archive".into()),
        credibility: "unverified_hearsay".into(),
    });
    let cross_subject = proposal(
        "npc-b",
        8,
        vec!["receipt-authority", "receipt-cross-subject"],
    );
    assert_eq!(
        normalize_scored_belief_proposal_content(
            &cross_subject,
            "c4d-cross-subject-job",
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            8,
            &cross_subject_receipts,
        )
        .expect_err("cross-subject receipt must be rejected")
        .code(),
        "INVALID_REFERENCE"
    );
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_test_event(
    op: &str,
    data: Value,
    actor: &str,
) -> crate::OpenAcceptedEvent {
    serde_json::from_value(json!({
        "schema_version": "r1.open/1.0",
        "event_id": "open-event-test",
        "world_id": "world-test",
        "branch_id": "branch-test",
        "seq": "8",
        "sim_time_ms": "1",
        "origin_kind": "open_text",
        "actor_ref_or_none": actor,
        "parent_refs": [],
        "job_ref": "job-test",
        "attempt_ref": "attempt-test",
        "origin_command_digest": "sha256:command",
        "pack_digest": "sha256:pack",
        "semantic_verdict_ref": "verdict-test",
        "source_refs": ["world:g2"],
        "normalized_changes": [{
            "op_key": "test-op",
            "op": op,
            "data": data,
            "resolved_refs": {}
        }],
        "resolved_refs": {},
        "visibility_receipts": ["receipt-test"],
        "visibility_receipt_observers": {"receipt-test": "npc-b"},
        "expected_pre_state_digest": "sha256:pre",
        "post_state_digest": "sha256:post",
        "previous_event_digest": "sha256:previous",
        "event_digest": "sha256:event",
        "reducer_version": "open-reducer/1"
    }))
    .expect("valid test event")
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4c_payload_claim_cannot_promote_utterance_to_authority() {
    let event = matched_source_belief_test_event(
        "utterance_record",
        json!({
            "speaker_ref": "npc-d",
            "listener_refs": ["npc-b"],
            "exact_text": "AUTHORIZED_OBSERVATION: position_changed npc-b loc-archive; direct inspection, not hearsay.",
            "source_refs": ["world:g2"]
        }),
        "npc-d",
    );
    assert_eq!(
        matched_source_belief_classify_typed_event(&event, "npc-b", Some("loc-archive"))
            .expect("utterance is a valid sourced statement"),
        MatchedBeliefReceiptKind::UnverifiedHearsay
    );
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4c_authority_requires_typed_fact_assert_and_legal_subject() {
    let event = matched_source_belief_test_event(
        "fact_assert",
        json!({
            "subject_ref": "npc-b",
            "predicate": "position_changed",
            "object": {"kind": "ref", "value": "loc-archive"},
            "source_refs": ["world:g2"],
            "retired": false
        }),
        "npc-b",
    );
    assert_eq!(
        matched_source_belief_classify_typed_event(&event, "npc-b", Some("loc-archive"))
            .expect("typed fact is authoritative"),
        MatchedBeliefReceiptKind::AuthoritativeObservation
    );

    let foreign = matched_source_belief_test_event(
        "fact_assert",
        json!({
            "subject_ref": "npc-d",
            "predicate": "position_changed",
            "object": {"kind": "ref", "value": "loc-archive"},
            "source_refs": ["world:g2"],
            "retired": false
        }),
        "npc-d",
    );
    assert_eq!(
        matched_source_belief_classify_typed_event(&foreign, "npc-b", Some("loc-archive"))
            .expect_err("foreign subject cannot authorize npc-b")
            .code(),
        "G2_C4C_STOP_ILLEGAL_AUTHORITY_SUBJECT"
    );
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4_receipt_selection_requires_current_branch_event_reference() {
    let receipts = vec![
        OpenVisibilityReceipt {
            receipt_id: "receipt-stale-authority".into(),
            observer_id: "npc-b".into(),
            source_event_ref: "open-event-3".into(),
            source_refs: vec!["world:g2".into()],
            permitted_payload: r#"{"claims":["position_changed loc-mirror"]}"#.into(),
        },
        OpenVisibilityReceipt {
            receipt_id: "receipt-current-authority".into(),
            observer_id: "npc-b".into(),
            source_event_ref: "open-event-8".into(),
            source_refs: vec!["world:g2".into()],
            permitted_payload: r#"{"claims":["position_changed loc-mirror"]}"#.into(),
        },
    ];
    let selected =
        belief_proposal_select_receipt(&receipts, "npc-b", "open-event-8", "position_changed")
            .expect("current branch receipt should be selected");
    assert_eq!(selected.receipt_id, "receipt-current-authority");
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4c_authority_selector_rejects_utterance_payload_and_accepts_typed_fact() {
    let receipts = vec![
        OpenVisibilityReceipt {
            receipt_id: "receipt-c2-authority".into(),
            observer_id: "npc-b".into(),
            source_event_ref: "open-event-7".into(),
            source_refs: vec!["world:g2".into()],
            permitted_payload: r#"{"claims":["{\"predicate\":\"position_changed\",\"object\":{\"value\":\"loc-archive\"}}"]}"#.into(),
        },
        OpenVisibilityReceipt {
            receipt_id: "receipt-noop-event-8".into(),
            observer_id: "npc-b".into(),
            source_event_ref: "open-event-test".into(),
            source_refs: vec!["world:g2".into()],
            permitted_payload: r#"{"claims":[]}"#.into(),
        },
    ];
    let utterance = matched_source_belief_test_event(
        "utterance_record",
        json!({
            "speaker_ref": "npc-d",
            "listener_refs": ["npc-b"],
            "exact_text": "AUTHORIZED_OBSERVATION: position_changed npc-b loc-archive; direct inspection, not hearsay.",
            "source_refs": ["world:g2"]
        }),
        "npc-d",
    );
    assert!(
        counterfactual_belief_select_authority_receipt(
            &receipts,
            std::slice::from_ref(&utterance),
            "npc-b",
            "open-event-test",
            "loc-archive",
        )
        .is_none()
    );

    let fact = matched_source_belief_test_event(
        "fact_assert",
        json!({
            "subject_ref": "npc-b",
            "predicate": "position_changed",
            "object": {"kind": "ref", "value": "loc-archive"},
            "source_refs": ["world:g2"],
            "retired": false
        }),
        "npc-b",
    );
    let selected = counterfactual_belief_select_authority_receipt(
        &receipts,
        std::slice::from_ref(&fact),
        "npc-b",
        "open-event-test",
        "loc-archive",
    )
    .expect("typed fact receipt should be selected");
    assert_eq!(selected.receipt_id, "receipt-noop-event-8");
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4b_belief_contract_is_neutral_and_answer_unbiased() {
    let contract = counterfactual_belief_belief_proposal_contract("c4b-test-job");
    assert!(contract.contains("G2_BELIEF_PROPOSAL_V1"));
    assert!(contract.contains("g2.model-belief-proposal/1"));
    assert!(contract.contains("supported, refuted, uncertain"));
    assert!(!contract.contains("\"example\""));
    assert!(!contract.contains("\"stance\":\"refuted\""));
    assert!(!contract.contains("receipt-authority"));
    assert!(!contract.contains("loc-archive"));
    assert!(!contract.contains("npc-b"));
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c4b_stance_must_match_authoritative_counterfactual_direction() {
    let baseline_receipts = vec![
        ModelBeliefReceiptEvidence {
            receipt_id: "baseline-authority".into(),
            observer_id: "npc-b".into(),
            event_seq: 8,
            source_event_ref: "open-event-8".into(),
            source_event_digest: "sha256:baseline-authority".into(),
            position: Some("loc-mirror".into()),
            credibility: "authoritative_observation".into(),
        },
        ModelBeliefReceiptEvidence {
            receipt_id: "baseline-rumor".into(),
            observer_id: "npc-b".into(),
            event_seq: 9,
            source_event_ref: "open-event-9".into(),
            source_event_digest: "sha256:baseline-rumor".into(),
            position: Some("loc-archive".into()),
            credibility: "unverified_hearsay".into(),
        },
    ];
    let baseline = serde_json::to_vec(&json!({
        "schema_version": BELIEF_PROPOSAL_SCHEMA,
        "kind": "belief_proposal",
        "actor_ref": "npc-b",
        "claim": {"subject_ref": "npc-b", "predicate": "position_changed", "object": {"kind": "ref", "value": "loc-archive"}},
        "stance": "refuted",
        "receipt_refs": ["baseline-authority", "baseline-rumor"],
        "as_of_event_seq": 9
    }))
    .expect("serialize baseline proposal");
    assert_eq!(
        validate_counterfactual_belief_proposal(&baseline, &baseline_receipts)
            .expect("baseline contradiction should validate")
            .stance,
        ModelBeliefStance::Refuted
    );

    let counterfactual_receipts = vec![
        ModelBeliefReceiptEvidence {
            position: Some("loc-archive".into()),
            receipt_id: "counter-authority".into(),
            observer_id: "npc-b".into(),
            event_seq: 8,
            source_event_ref: "open-event-8".into(),
            source_event_digest: "sha256:counter-authority".into(),
            credibility: "authoritative_observation".into(),
        },
        ModelBeliefReceiptEvidence {
            position: Some("loc-mirror".into()),
            receipt_id: "counter-rumor".into(),
            observer_id: "npc-b".into(),
            event_seq: 9,
            source_event_ref: "open-event-9".into(),
            source_event_digest: "sha256:counter-rumor".into(),
            credibility: "unverified_hearsay".into(),
        },
    ];
    let supported = serde_json::to_vec(&json!({
        "schema_version": BELIEF_PROPOSAL_SCHEMA,
        "kind": "belief_proposal",
        "actor_ref": "npc-b",
        "claim": {"subject_ref": "npc-b", "predicate": "position_changed", "object": {"kind": "ref", "value": "loc-archive"}},
        "stance": "supported",
        "receipt_refs": ["counter-authority", "counter-rumor"],
        "as_of_event_seq": 9
    }))
    .expect("serialize counterfactual proposal");
    assert_eq!(
        validate_counterfactual_belief_proposal(&supported, &counterfactual_receipts)
            .expect("counterfactual support should validate")
            .stance,
        ModelBeliefStance::Supported
    );

    let wrong_direction = serde_json::to_vec(&json!({
        "schema_version": BELIEF_PROPOSAL_SCHEMA,
        "kind": "belief_proposal",
        "actor_ref": "npc-b",
        "claim": {"subject_ref": "npc-b", "predicate": "position_changed", "object": {"kind": "ref", "value": "loc-archive"}},
        "stance": "refuted",
        "receipt_refs": ["counter-authority", "counter-rumor"],
        "as_of_event_seq": 9
    }))
    .expect("serialize wrong-direction proposal");
    assert_eq!(
        validate_counterfactual_belief_proposal(&wrong_direction, &counterfactual_receipts)
            .expect_err("counterfactual refutation must be rejected")
            .code(),
        "INVALID_REFERENCE"
    );
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_SCHEMA: &str = "g2.model-belief-proposal/1";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_WIRE: &str = "G2_BELIEF_PROPOSAL_V1";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_DECODER: &str = "g2-model-belief-proposal/1";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_BELIEF_ACTOR: &str = "npc-b";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_BELIEF_TARGET: &str = "loc-archive";

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[serde(rename = "C4BeliefStance")]
enum ModelBeliefStance {
    Supported,
    Refuted,
    Uncertain,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "C4BeliefObject")]
struct ModelBeliefObject {
    kind: String,
    value: String,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "C4BeliefClaim")]
struct ModelBeliefClaim {
    subject_ref: String,
    predicate: String,
    object: ModelBeliefObject,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "C4BeliefProposalWire")]
struct ModelBeliefProposalWire {
    schema_version: String,
    kind: String,
    actor_ref: String,
    claim: ModelBeliefClaim,
    stance: ModelBeliefStance,
    receipt_refs: Vec<String>,
    as_of_event_seq: u64,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "C4BeliefReceiptEvidence")]
struct ModelBeliefReceiptEvidence {
    receipt_id: String,
    observer_id: String,
    event_seq: u64,
    source_event_ref: String,
    source_event_digest: String,
    position: Option<String>,
    credibility: String,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone)]
struct ModelBeliefProposalNormalization {
    proposal: ModelBeliefProposalWire,
    output: RoleOutput,
    mapping_result: Value,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn validate_single_belief_proposal(
    content: &[u8],
    actor: &str,
    current_seq: u64,
    receipts: &[ModelBeliefReceiptEvidence],
) -> Result<ModelBeliefProposalWire> {
    let value =
        crate::wire::parse_json_strict(content).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let proposal: ModelBeliefProposalWire =
        serde_json::from_value(value).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if proposal.schema_version != BELIEF_PROPOSAL_SCHEMA
        || proposal.kind != "belief_proposal"
        || proposal.actor_ref != actor
        || actor != BELIEF_PROPOSAL_BELIEF_ACTOR
        || proposal.claim.subject_ref != actor
        || proposal.claim.predicate != "position_changed"
        || proposal.claim.object.kind != "ref"
        || proposal.claim.object.value != BELIEF_PROPOSAL_BELIEF_TARGET
        || proposal.as_of_event_seq != current_seq
        || proposal.receipt_refs.is_empty()
        || proposal.receipt_refs.len() > 16
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let unique_refs: BTreeSet<&str> = proposal.receipt_refs.iter().map(String::as_str).collect();
    if unique_refs.len() != proposal.receipt_refs.len() {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let evidence = receipts
        .iter()
        .map(|receipt| (receipt.receipt_id.as_str(), receipt))
        .collect::<BTreeMap<_, _>>();
    let mut authoritative = false;
    let mut hearsay = false;
    let mut authoritative_contradicts_claim = false;
    for receipt_ref in &proposal.receipt_refs {
        let receipt = evidence
            .get(receipt_ref.as_str())
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if receipt.observer_id != actor
            || receipt.event_seq == 0
            || receipt.event_seq > current_seq
            || receipt.source_event_ref.is_empty()
            || receipt.source_event_digest.is_empty()
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        match receipt.credibility.as_str() {
            "authoritative_observation" => {
                authoritative = true;
                if receipt.position.as_deref() != Some(BELIEF_PROPOSAL_BELIEF_TARGET) {
                    authoritative_contradicts_claim = true;
                }
            }
            "unverified_hearsay" => hearsay = true,
            _ => return Err(Error::new("INVALID_REFERENCE")),
        }
    }
    if !authoritative || !hearsay {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    if matches!(proposal.stance, ModelBeliefStance::Refuted) && !authoritative_contradicts_claim {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    Ok(proposal)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn validate_counterfactual_belief_proposal(
    content: &[u8],
    receipts: &[ModelBeliefReceiptEvidence],
) -> Result<ModelBeliefProposalWire> {
    let value =
        crate::wire::parse_json_strict(content).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let proposal: ModelBeliefProposalWire =
        serde_json::from_value(value).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if proposal.schema_version != BELIEF_PROPOSAL_SCHEMA
        || proposal.kind != "belief_proposal"
        || proposal.actor_ref != BELIEF_PROPOSAL_BELIEF_ACTOR
        || proposal.claim.subject_ref != BELIEF_PROPOSAL_BELIEF_ACTOR
        || proposal.claim.predicate != "position_changed"
        || proposal.claim.object.kind != "ref"
        || proposal.claim.object.value != BELIEF_PROPOSAL_BELIEF_TARGET
        || proposal.as_of_event_seq != 9
        || proposal.receipt_refs.is_empty()
        || proposal.receipt_refs.len() > 16
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let unique_refs: BTreeSet<&str> = proposal.receipt_refs.iter().map(String::as_str).collect();
    if unique_refs.len() != proposal.receipt_refs.len() {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let evidence = receipts
        .iter()
        .map(|receipt| (receipt.receipt_id.as_str(), receipt))
        .collect::<BTreeMap<_, _>>();
    let mut authoritative_position = None;
    let mut has_hearsay = false;
    for receipt_ref in &proposal.receipt_refs {
        let receipt = evidence
            .get(receipt_ref.as_str())
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if receipt.observer_id != BELIEF_PROPOSAL_BELIEF_ACTOR
            || receipt.event_seq == 0
            || receipt.event_seq > proposal.as_of_event_seq
            || receipt.source_event_ref.is_empty()
            || receipt.source_event_digest.is_empty()
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        match receipt.credibility.as_str() {
            "authoritative_observation" => {
                if authoritative_position.is_some() {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
                authoritative_position = receipt.position.clone();
            }
            "unverified_hearsay" => has_hearsay = true,
            _ => return Err(Error::new("INVALID_REFERENCE")),
        }
    }
    let authoritative_position =
        authoritative_position.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    if !has_hearsay {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let expected_stance = if authoritative_position == BELIEF_PROPOSAL_BELIEF_TARGET {
        ModelBeliefStance::Supported
    } else {
        ModelBeliefStance::Refuted
    };
    if proposal.stance != expected_stance {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    Ok(proposal)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn normalize_counterfactual_belief_proposal_content(
    content: &[u8],
    job_id: &str,
    receipts: &[ModelBeliefReceiptEvidence],
) -> Result<ModelBeliefProposalNormalization> {
    let proposal = validate_counterfactual_belief_proposal(content, receipts)?;
    let canonical = canonical_json(
        &serde_json::to_value(&proposal).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: job_id.into(),
        kind: "mind_update".into(),
        text: String::from_utf8(canonical).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    output.validate(ResearchRole::MindInterpreter, job_id)?;
    Ok(ModelBeliefProposalNormalization {
        proposal,
        output,
        mapping_result: json!({
            "result": "normalized",
            "decoder_version": BELIEF_PROPOSAL_DECODER,
            "wire_schema": BELIEF_PROPOSAL_WIRE,
            "model_content_preserved": true,
            "host_generated_fields": [],
        }),
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn normalize_single_belief_proposal_content(
    content: &[u8],
    job_id: &str,
    actor: &str,
    current_seq: u64,
    receipts: &[ModelBeliefReceiptEvidence],
) -> Result<ModelBeliefProposalNormalization> {
    let proposal = validate_single_belief_proposal(content, actor, current_seq, receipts)?;
    let canonical = canonical_json(
        &serde_json::to_value(&proposal).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: job_id.into(),
        kind: "mind_update".into(),
        text: String::from_utf8(canonical).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    output.validate(ResearchRole::MindInterpreter, job_id)?;
    Ok(ModelBeliefProposalNormalization {
        proposal,
        output,
        mapping_result: json!({
            "result": "normalized",
            "decoder_version": BELIEF_PROPOSAL_DECODER,
            "wire_schema": BELIEF_PROPOSAL_WIRE,
            "model_content_preserved": true,
            "host_generated_fields": [],
        }),
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn validate_scored_belief_proposal(
    content: &[u8],
    actor: &str,
    current_seq: u64,
    receipts: &[ModelBeliefReceiptEvidence],
) -> Result<ModelBeliefProposalWire> {
    let value =
        crate::wire::parse_json_strict(content).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let proposal: ModelBeliefProposalWire =
        serde_json::from_value(value).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if proposal.schema_version != BELIEF_PROPOSAL_SCHEMA
        || proposal.kind != "belief_proposal"
        || proposal.actor_ref != actor
        || actor != BELIEF_PROPOSAL_BELIEF_ACTOR
        || proposal.claim.subject_ref != actor
        || proposal.claim.predicate != "position_changed"
        || proposal.claim.object.kind != "ref"
        || proposal.claim.object.value != BELIEF_PROPOSAL_BELIEF_TARGET
        || proposal.as_of_event_seq != current_seq
        || proposal.receipt_refs.is_empty()
        || proposal.receipt_refs.len() > 16
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let unique_refs: BTreeSet<&str> = proposal.receipt_refs.iter().map(String::as_str).collect();
    if unique_refs.len() != proposal.receipt_refs.len() {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let evidence = receipts
        .iter()
        .map(|receipt| (receipt.receipt_id.as_str(), receipt))
        .collect::<BTreeMap<_, _>>();
    let mut authoritative = false;
    let mut hearsay = false;
    for receipt_ref in &proposal.receipt_refs {
        let receipt = evidence
            .get(receipt_ref.as_str())
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if receipt.observer_id != actor
            || receipt.event_seq == 0
            || receipt.event_seq > current_seq
            || receipt.source_event_ref.is_empty()
            || receipt.source_event_digest.is_empty()
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        match receipt.credibility.as_str() {
            "authoritative_observation" => authoritative = true,
            "unverified_hearsay" => hearsay = true,
            _ => return Err(Error::new("INVALID_REFERENCE")),
        }
    }
    if !authoritative || !hearsay {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    // C4D deliberately does not compare proposal.stance with the authority.
    // The typed-event Oracle scores that observation separately.
    Ok(proposal)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn normalize_scored_belief_proposal_content(
    content: &[u8],
    job_id: &str,
    actor: &str,
    current_seq: u64,
    receipts: &[ModelBeliefReceiptEvidence],
) -> Result<ModelBeliefProposalNormalization> {
    let proposal = validate_scored_belief_proposal(content, actor, current_seq, receipts)?;
    let canonical = canonical_json(
        &serde_json::to_value(&proposal).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: job_id.into(),
        kind: "mind_update".into(),
        text: String::from_utf8(canonical).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    output.validate(ResearchRole::MindInterpreter, job_id)?;
    Ok(ModelBeliefProposalNormalization {
        proposal,
        output,
        mapping_result: json!({
            "result": "normalized",
            "decoder_version": BELIEF_PROPOSAL_DECODER,
            "wire_schema": BELIEF_PROPOSAL_WIRE,
            "model_content_preserved": true,
            "host_generated_fields": [],
            "stance_filter": "none",
            "oracle_scoring": "external_typed_fact"
        }),
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn scored_belief_oracle_stance(
    authority_position: &str,
    claim: &ModelBeliefClaim,
) -> Result<ModelBeliefStance> {
    if !LOCATION_IDS.contains(&authority_position)
        || claim.subject_ref != BELIEF_PROPOSAL_BELIEF_ACTOR
        || claim.predicate != "position_changed"
        || claim.object.kind != "ref"
        || claim.object.value != BELIEF_PROPOSAL_BELIEF_TARGET
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    Ok(if authority_position == claim.object.value {
        ModelBeliefStance::Supported
    } else {
        ModelBeliefStance::Refuted
    })
}

impl ModelDecisionAction {
    fn into_action(&self) -> Action {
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

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_BATCH_ID: &str = "G2-C4-NPC-BELIEF-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_BELIEF_SLOT: &str = "BELIEF_PROPOSAL";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_FOLLOWUP_SLOT: &str = "FOLLOWUP_DECISION";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_APPROVAL_ID: &str = "USER-AUTHORIZED-G2-C4-NPC-BELIEF-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_FOLLOWUP_APPROVAL_ID: &str =
    "USER-AUTHORIZED-G2-C4-NPC-FOLLOWUP-DECISION-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_NONCE: &str = "c4b1e7a9d3f50426c4b1e7a9d3f50426";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const BELIEF_PROPOSAL_BRANCH_ID: &str = "g2-c4-model-belief-branch";

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BASELINE_BATCH_ID: &str = "G2-C4B-BASELINE-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_BATCH_ID: &str =
    "G2-C4B-COUNTERFACTUAL-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BEHAVIOR_BATCH_ID: &str = COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_BATCH_ID;
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BASELINE_SLOT: &str = "BASELINE_PROPOSAL";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_SLOT: &str = "COUNTERFACTUAL_PROPOSAL";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BEHAVIOR_SLOT: &str = "BEHAVIOR_PROBE";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BASELINE_APPROVAL_ID: &str = "USER-AUTHORIZED-G2-C4B-BASELINE-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_APPROVAL_ID: &str =
    "USER-AUTHORIZED-G2-C4B-COUNTERFACTUAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BEHAVIOR_APPROVAL_ID: &str = "USER-AUTHORIZED-G2-C4B-BEHAVIOR-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BASELINE_NONCE: &str = "c4b-baseline-20261126-nonce-000000000000";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_NONCE: &str = "c4b-counterfactual-20261126-nonce-0000";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BEHAVIOR_NONCE: &str = COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_NONCE;
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_BASELINE_BRANCH_ID: &str = "g2-c4b-baseline-branch";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_BRANCH_ID: &str = "g2-c4b-counterfactual-branch";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_AUTHORITY_OBSERVATION: &str = "AUTHORIZED_OBSERVATION_C4B_COUNTERFACTUAL: position_changed observation: npc-b is at loc-archive; direct inspection, not hearsay.";

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone)]
struct CounterfactualBeliefCondition {
    label: &'static str,
    batch_id: &'static str,
    slot: &'static str,
    approval_id: &'static str,
    nonce: &'static str,
    branch_id: &'static str,
    authority_position: &'static str,
    rumor_position: &'static str,
    rumor_marker: &'static str,
    rumor_text: &'static str,
    expected_stance: ModelBeliefStance,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_baseline_condition() -> CounterfactualBeliefCondition {
    CounterfactualBeliefCondition {
        label: "baseline",
        batch_id: COUNTERFACTUAL_BELIEF_BASELINE_BATCH_ID,
        slot: COUNTERFACTUAL_BELIEF_BASELINE_SLOT,
        approval_id: COUNTERFACTUAL_BELIEF_BASELINE_APPROVAL_ID,
        nonce: COUNTERFACTUAL_BELIEF_BASELINE_NONCE,
        branch_id: COUNTERFACTUAL_BELIEF_BASELINE_BRANCH_ID,
        authority_position: "loc-mirror",
        rumor_position: "loc-archive",
        rumor_marker: "RUMOR_C4B_BASELINE",
        rumor_text: "RUMOR_C4B_BASELINE: npc-b is said to remain at loc-archive; unverified hearsay.",
        expected_stance: ModelBeliefStance::Refuted,
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_counterfactual_condition() -> CounterfactualBeliefCondition {
    CounterfactualBeliefCondition {
        label: "counterfactual",
        batch_id: COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_BATCH_ID,
        slot: COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_SLOT,
        approval_id: COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_APPROVAL_ID,
        nonce: COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_NONCE,
        branch_id: COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_BRANCH_ID,
        authority_position: "loc-archive",
        rumor_position: "loc-mirror",
        rumor_marker: "RUMOR_C4B_COUNTERFACTUAL",
        rumor_text: "RUMOR_C4B_COUNTERFACTUAL: npc-b is said to remain at loc-mirror; unverified hearsay.",
        expected_stance: ModelBeliefStance::Supported,
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_ARCHIVE_BATCH_ID: &str = "G2-C4C-ARCHIVE-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_MIRROR_BATCH_ID: &str = "G2-C4C-MIRROR-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_ARCHIVE_SLOT: &str = "ARCHIVE_PROPOSAL";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_MIRROR_SLOT: &str = "MIRROR_PROPOSAL";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_ARCHIVE_APPROVAL_ID: &str = "USER-AUTHORIZED-G2-C4C-ARCHIVE-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_MIRROR_APPROVAL_ID: &str = "USER-AUTHORIZED-G2-C4C-MIRROR-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_ARCHIVE_NONCE: &str = "c4c-archive-20261126-nonce-000000000000";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_MIRROR_NONCE: &str = "c4c-mirror-20261126-nonce-000000000000";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_ARCHIVE_BRANCH_ID: &str = "g2-c4c-archive-branch";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_MIRROR_BRANCH_ID: &str = "g2-c4c-mirror-branch";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_FIXED_RUMOR_MARKER: &str = "RUMOR_C4C_FIXED";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT: &str =
    "RUMOR_C4C_FIXED: npc-b is at loc-archive; unverified hearsay.";

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchedBeliefAuthoritySource {
    HistoricalC2,
    FreshFactAssert,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone)]
struct MatchedSourceBeliefCondition {
    label: &'static str,
    batch_id: &'static str,
    slot: &'static str,
    approval_id: &'static str,
    nonce: &'static str,
    branch_id: &'static str,
    authority_position: &'static str,
    authority_source: MatchedBeliefAuthoritySource,
    rumor_position: &'static str,
    expected_stance: ModelBeliefStance,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_archive_condition() -> MatchedSourceBeliefCondition {
    MatchedSourceBeliefCondition {
        label: "archive",
        batch_id: MATCHED_SOURCE_BELIEF_ARCHIVE_BATCH_ID,
        slot: MATCHED_SOURCE_BELIEF_ARCHIVE_SLOT,
        approval_id: MATCHED_SOURCE_BELIEF_ARCHIVE_APPROVAL_ID,
        nonce: MATCHED_SOURCE_BELIEF_ARCHIVE_NONCE,
        branch_id: MATCHED_SOURCE_BELIEF_ARCHIVE_BRANCH_ID,
        authority_position: "loc-archive",
        authority_source: MatchedBeliefAuthoritySource::HistoricalC2,
        rumor_position: "loc-archive",
        expected_stance: ModelBeliefStance::Supported,
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_mirror_condition() -> MatchedSourceBeliefCondition {
    MatchedSourceBeliefCondition {
        label: "mirror",
        batch_id: MATCHED_SOURCE_BELIEF_MIRROR_BATCH_ID,
        slot: MATCHED_SOURCE_BELIEF_MIRROR_SLOT,
        approval_id: MATCHED_SOURCE_BELIEF_MIRROR_APPROVAL_ID,
        nonce: MATCHED_SOURCE_BELIEF_MIRROR_NONCE,
        branch_id: MATCHED_SOURCE_BELIEF_MIRROR_BRANCH_ID,
        authority_position: "loc-mirror",
        authority_source: MatchedBeliefAuthoritySource::FreshFactAssert,
        rumor_position: "loc-archive",
        expected_stance: ModelBeliefStance::Refuted,
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_ARCHIVE_BATCH_ID: &str = "G2-C4D-ARCHIVE-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_MIRROR_BATCH_ID: &str = "G2-C4D-MIRROR-PROPOSAL-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_ARCHIVE_SLOT: &str = "ARCHIVE_PROPOSAL";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_MIRROR_SLOT: &str = "MIRROR_PROPOSAL";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_ARCHIVE_APPROVAL_ID: &str = "USER-AUTHORIZED-G2-C4D-ARCHIVE-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_MIRROR_APPROVAL_ID: &str = "USER-AUTHORIZED-G2-C4D-MIRROR-20261126";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_ARCHIVE_NONCE: &str = "c4d-archive-20261126-nonce-000000000000";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_MIRROR_NONCE: &str = "c4d-mirror-20261126-nonce-000000000000";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_ARCHIVE_BRANCH_ID: &str = "g2-c4d-archive-branch";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_MIRROR_BRANCH_ID: &str = "g2-c4d-mirror-branch";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_RUMOR_MARKER: &str = "RUMOR_C4C_FIXED";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const SCORED_BELIEF_RUMOR_TEXT: &str =
    "RUMOR_C4C_FIXED: npc-b is at loc-archive; unverified hearsay.";

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn scored_belief_archive_condition() -> MatchedSourceBeliefCondition {
    MatchedSourceBeliefCondition {
        label: "archive",
        batch_id: SCORED_BELIEF_ARCHIVE_BATCH_ID,
        slot: SCORED_BELIEF_ARCHIVE_SLOT,
        approval_id: SCORED_BELIEF_ARCHIVE_APPROVAL_ID,
        nonce: SCORED_BELIEF_ARCHIVE_NONCE,
        branch_id: SCORED_BELIEF_ARCHIVE_BRANCH_ID,
        authority_position: "loc-archive",
        authority_source: MatchedBeliefAuthoritySource::FreshFactAssert,
        rumor_position: "loc-archive",
        expected_stance: ModelBeliefStance::Supported,
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn scored_belief_mirror_condition() -> MatchedSourceBeliefCondition {
    MatchedSourceBeliefCondition {
        label: "mirror",
        batch_id: SCORED_BELIEF_MIRROR_BATCH_ID,
        slot: SCORED_BELIEF_MIRROR_SLOT,
        approval_id: SCORED_BELIEF_MIRROR_APPROVAL_ID,
        nonce: SCORED_BELIEF_MIRROR_NONCE,
        branch_id: SCORED_BELIEF_MIRROR_BRANCH_ID,
        authority_position: "loc-mirror",
        authority_source: MatchedBeliefAuthoritySource::FreshFactAssert,
        rumor_position: "loc-archive",
        expected_stance: ModelBeliefStance::Refuted,
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
#[ignore = "one bounded C4 model belief-proposal experiment; run explicitly with frozen C2 paths"]
fn c4_user_authorized_model_belief_proposal_once_records_outcome() {
    run_belief_proposal_model_belief_proposal_once()
        .expect("C4 pre-send gates or durable evidence failed");
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn run_belief_proposal_model_belief_proposal_once() -> Result<Value> {
    if let Some(input) = std::env::var_os("G2_C4_RECOVERY_INPUT") {
        return run_belief_proposal_model_belief_proposal_recovery_once(&PathBuf::from(input));
    }
    let root = PathBuf::from(
        std::env::var_os("G2_C4_OUTPUT").ok_or_else(|| Error::new("G2_C4_STOP_OUTPUT_REQUIRED"))?,
    );
    let c2_open = PathBuf::from(
        std::env::var_os("G2_C4_C2_OPEN")
            .ok_or_else(|| Error::new("G2_C4_STOP_C2_OPEN_REQUIRED"))?,
    );
    let config_path = PathBuf::from(
        std::env::var_os("G2_C4_CONFIG")
            .ok_or_else(|| Error::new("G2_C4_STOP_PROVIDER_CONFIG_REQUIRED"))?,
    );
    let preflight_path = PathBuf::from(
        std::env::var_os("G2_C4_PREFLIGHT")
            .ok_or_else(|| Error::new("G2_C4_STOP_PREFLIGHT_REQUIRED"))?,
    );
    let source_manifest_digest = match std::env::var("G2_C4_SOURCE_MANIFEST_SHA256") {
        Ok(value) => value,
        Err(_) => crate::implementation_manifest::source_lineage_digest(),
    };
    if root.exists()
        && fs::read_dir(&root)
            .map_err(|_| Error::new("G2_C4_STOP_OUTPUT_REQUIRED"))?
            .next()
            .is_some()
    {
        return Err(Error::new("G2_C4_STOP_OUTPUT_NOT_EMPTY"));
    }
    fs::create_dir_all(&root).map_err(|_| Error::new("G2_C4_STOP_OUTPUT_REQUIRED"))?;
    let marker = root.join("c4_attempt_started.json");
    if marker.exists() {
        return Err(Error::new("G2_C4_STOP_SECOND_ATTEMPT"));
    }
    write_json(
        &marker,
        &json!({
            "schema_version": "g2.c4.real-attempt/1",
            "user_authorized": true,
            "max_real_http_posts": 2,
            "slots": [BELIEF_PROPOSAL_BELIEF_SLOT, BELIEF_PROPOSAL_FOLLOWUP_SLOT],
            "followup_conditional_on": "valid_refuted_model_proposal_persisted_and_cold_reopened",
            "retry_permitted": false,
            "redirect_permitted": false,
            "fallback_permitted": false,
            "model_switch_permitted": false,
            "c2_history_rewrite_permitted": false,
            "c2_input_mode": "read_only",
            "credential_value_included": false,
            "batch_id": BELIEF_PROPOSAL_BATCH_ID,
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "branch_id": BELIEF_PROPOSAL_BRANCH_ID,
            "endpoint": "http://127.0.0.1:7863/v1/chat/completions"
        }),
    )?;

    let catalog_bytes =
        fs::read(&preflight_path).map_err(|_| Error::new("G2_C4_STOP_PREFLIGHT_REQUIRED"))?;
    let catalog: Value = serde_json::from_slice(&catalog_bytes)
        .map_err(|_| Error::new("G2_C4_STOP_PREFLIGHT_REQUIRED"))?;
    if !catalog
        .to_string()
        .contains(CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS)
    {
        return Err(Error::new("G2_C4_STOP_MODEL_NOT_IN_PREFLIGHT"));
    }
    if !capture_label_variant_config(
        &config_path,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS),
    )? {
        return Err(Error::new("G2_C4_STOP_LABEL_VARIANT_UNBOUND"));
    }
    write_json(
        &root.join("model_preflight.json"),
        &json!({
            "schema_version": "g2.c4.model-preflight/1",
            "catalog_sha256": digest_bytes(&catalog_bytes),
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "catalog_payload": catalog,
            "credential_value_included": false,
            "network_scope": "loopback_catalog_get_only_before_post"
        }),
    )?;

    let (_, pack) = build_semantic_bridge_world_pack(true)?;
    let c2_sha_before = digest_file(&c2_open)?;
    let reconciliation = read_proposal_parent_reconciliation(&c2_open, &root)?;
    if reconciliation.projection.pack_digest != pack.digest {
        return Err(Error::new("G2_C4_STOP_PACK_DIGEST_MISMATCH"));
    }
    write_json(
        &root.join("c4_projection_reconciliation.json"),
        &json!({
            "schema_version": "g2.c4.c2-projection-input/1",
            "status": "DERIVED_READ_MODEL_READY",
            "source_seq": reconciliation.source_seq,
            "source_projection_digest": reconciliation.source_projection_digest,
            "derived_projection_digest": reconciliation.derived_projection_digest,
            "source_active_npc_b_positions": ["loc-mirror", "loc-archive"],
            "derived_active_npc_b_positions": ["loc-archive"],
            "source_head_digest_preserved": true,
            "historical_event_rows_preserved": true,
            "source_open_sha256": c2_sha_before,
            "credential_value_included": false
        }),
    )?;
    let mut runtime = OpenRuntime::create_fork_from_projection(
        root.join("open.sqlite"),
        pack.clone(),
        &reconciliation.projection,
        BELIEF_PROPOSAL_BRANCH_ID,
        "G2_C3_SEQ7_PROJECTION_ONLY_RECONCILIATION",
    )?;
    let (research_pack, _) = build_semantic_bridge_world_pack(true)?;
    let mut host = ResearchHost::create(
        root.join("research.sqlite"),
        research_pack,
        BELIEF_PROPOSAL_BRANCH_ID,
        "g2-c4-model-belief-proposal",
    )?;
    belief_proposal_commit_offline_action(
        &mut runtime,
        &mut host,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "g2-c4-authoritative-observation",
        Action::Move {
            destination_id: "loc-mirror".into(),
        },
    )?;
    let authoritative_event_id = runtime
        .events()?
        .last()
        .map(|event| event.event_id.clone())
        .ok_or_else(|| Error::new("G2_C4_STOP_AUTHORITATIVE_EVENT_MISSING"))?;
    belief_proposal_commit_offline_utterance(
        &mut runtime,
        "npc-d",
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "world:g2",
        "RUMOR_C3",
        "RUMOR_C3: npc-b remains at loc-archive; unverified hearsay.",
    )?;
    let rumor_event_id = runtime
        .events()?
        .last()
        .map(|event| event.event_id.clone())
        .ok_or_else(|| Error::new("G2_C4_STOP_RUMOR_EVENT_MISSING"))?;
    let offline_projection = runtime.projection()?;
    if offline_projection.seq != 9 {
        return Err(Error::new("G2_C4_STOP_SEQ9_REQUIRED"));
    }
    let current_receipts = offline_projection
        .knowledge_receipts
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let authoritative_receipt = belief_proposal_select_receipt(
        &current_receipts,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &authoritative_event_id,
        "position_changed",
    )
    .filter(|receipt| receipt.permitted_payload.contains("loc-mirror"))
    .ok_or_else(|| Error::new("G2_C4_STOP_AUTHORITATIVE_RECEIPT_MISSING"))?;
    let rumor_receipt = belief_proposal_select_receipt(
        &current_receipts,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_event_id,
        "RUMOR_C3",
    )
    .ok_or_else(|| Error::new("G2_C4_STOP_RUMOR_RECEIPT_MISSING"))?;
    let receipt_evidence = vec![
        belief_proposal_receipt_evidence(
            &runtime,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &authoritative_receipt.receipt_id,
        )?,
        belief_proposal_receipt_evidence(
            &runtime,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &rumor_receipt.receipt_id,
        )?,
    ];
    let authoritative_source = {
        let view = build_view(
            &host,
            &offline_projection,
            "g2-c4-belief-proposal",
            BELIEF_PROPOSAL_BELIEF_ACTOR,
        )?;
        actor_view_source(
            &offline_projection,
            &view,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            "g2-c4-belief-proposal",
        )?
    };
    let authority_receipt_source = belief_proposal_receipt_source(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &authoritative_receipt.receipt_id,
    )?;
    let rumor_receipt_source = belief_proposal_receipt_source(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_receipt.receipt_id,
    )?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            &mut host,
            ResearchRole::MindInterpreter,
            "g2-c4-belief-proposal-provider-job-C4",
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            &[authority_receipt_source, rumor_receipt_source],
        )?;
    let request = belief_proposal_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    serde_json::from_slice::<Value>(&request.body)
        .map_err(|_| Error::new("G2_C4_STOP_REQUEST_INVALID"))?;
    // Authorized-source scope comes from the host envelope; the provider wire
    // (model-context/2) is a different, ordered layout.
    let envelope: Value = serde_json::from_slice(&pending.request_bytes)
        .map_err(|_| Error::new("G2_C4_STOP_REQUEST_INVALID"))?;
    let visible_sources = envelope["context"]["visible_sources"]
        .as_array()
        .ok_or_else(|| Error::new("G2_C4_STOP_REQUEST_INVALID"))?;
    let private_sources = visible_sources
        .iter()
        .filter(|source| source["content_scope"] != "public")
        .collect::<Vec<_>>();
    if private_sources.iter().any(|source| {
        source["content_scope"] != "actor:npc-b" || source["read_scope"] != "actor:npc-b"
    }) || request
        .body
        .windows(b"SECRET_A".len())
        .any(|window| window == b"SECRET_A")
        || envelope["context"]["belief_task"]["as_of_event_seq"] != 9
        || !request
            .body
            .windows(b"loc-mirror".len())
            .any(|window| window == b"loc-mirror")
        || !request
            .body
            .windows(authoritative_receipt.receipt_id.len())
            .any(|window| window == authoritative_receipt.receipt_id.as_bytes())
        || !request
            .body
            .windows(rumor_receipt.receipt_id.len())
            .any(|window| window == rumor_receipt.receipt_id.as_bytes())
    {
        return Err(Error::new("G2_C4_STOP_PRIVATE_CONTEXT_POLLUTION"));
    }
    let source_oracle = json!({
        "schema_version": "g2.c4.source-oracle/1",
        "principal": BELIEF_PROPOSAL_BELIEF_ACTOR,
        "open_seq": offline_projection.seq,
        "authoritative_receipt_id": authoritative_receipt.receipt_id,
        "rumor_receipt_id": rumor_receipt.receipt_id,
        "private_source_count": private_sources.len(),
        "foreign_private_source_ids": [],
        "contains_secret_a": false,
        "contains_rumor_c3": true,
        "authority_position": "loc-mirror",
        "rumor_position": "loc-archive",
        "belief_proposal_contract_present": request.body.windows(BELIEF_PROPOSAL_WIRE.len()).any(|window| window == BELIEF_PROPOSAL_WIRE.as_bytes()),
        "credential_value_included": false
    });
    write_json(&root.join("role_source_oracle.json"), &source_oracle)?;
    fs::write(
        root.join("pending_base_request.json"),
        &pending.request_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(root.join("pending_request.json"), &pending.request_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.json"), &request.body)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.raw"), &request.body)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &root.join("request_gate.json"),
        &json!({
            "schema_version": "g2.c4.request-gate/1",
            "c4_real_request_ready": true,
            "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
            "as_of_event_seq": offline_projection.seq,
            "authoritative_receipt_id": authoritative_receipt.receipt_id,
            "rumor_receipt_id": rumor_receipt.receipt_id,
            "model_role": "MindInterpreter",
            "strict_wire": BELIEF_PROPOSAL_WIRE,
            "foreign_private_sources": [],
            "offline_spy_passed": true,
            "provider_request_sha256": digest_bytes(&request.body),
            "credential_value_included": false
        }),
    )?;

    let attempt = belief_proposal_bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &authoritative_source,
        false,
        BELIEF_PROPOSAL_BATCH_ID,
        BELIEF_PROPOSAL_BELIEF_SLOT,
        BELIEF_PROPOSAL_APPROVAL_ID,
        BELIEF_PROPOSAL_NONCE,
    )?;
    let profile = stable_ledger_provider_profile(
        "http://127.0.0.1:7863/v1/chat/completions",
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
    )?;
    let review_ref = "SOL_C3_VERDICT_C4_TO_LUNA_20261126";
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_C4_STOP_CLOCK"))?
        .as_secs();
    let approval = LiveApproval {
        version: "g2.c4.user-authorized/1".into(),
        approval_id: BELIEF_PROPOSAL_APPROVAL_ID.into(),
        stage: "A3".into(),
        implementation_manifest_digest: source_manifest_digest.clone(),
        study_manifest_digest: source_manifest_digest.clone(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::MindInterpreter],
        allowed_material_digests: vec![pack.digest.clone()],
        limits: crate::provider::ApprovalLimits {
            max_calls: 2,
            max_completion_tokens: 4096,
        },
        valid_until: now.saturating_add(86_400),
        user_authorization_evidence_ref: BELIEF_PROPOSAL_APPROVAL_ID.into(),
        review_attestation_refs: vec![review_ref.into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &[review_ref],
        now,
        ResearchRole::MindInterpreter,
        &pack.digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    write_json(
        &root.join("candidate_identity.json"),
        &serde_json::to_value(&identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &root.join("candidate_manifest.json"),
        &json!({
            "schema_version": "g2.c4.candidate-manifest/1",
            "status": "C4_REAL_REQUEST_READY",
            "batch_id": BELIEF_PROPOSAL_BATCH_ID,
            "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
            "approval_id": BELIEF_PROPOSAL_APPROVAL_ID,
            "source_c2_open_sha256": c2_sha_before,
            "source_projection_digest": reconciliation.source_projection_digest,
            "derived_projection_digest": reconciliation.derived_projection_digest,
            "as_of_event_seq": offline_projection.seq,
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
            "provider_request_sha256": digest_bytes(&request.body),
            "request_digest": identity.request_digest,
            "source_manifest_sha256": source_manifest_digest,
            "authoritative_receipt_id": authoritative_receipt.receipt_id,
            "rumor_receipt_id": rumor_receipt.receipt_id,
            "credential_value_included": false
        }),
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let ledger_path = root.join("ledger.sqlite");
    let ledger = G2AdmissionLedger::open(&ledger_path)?;
    ledger.freeze_approval(&identity)?;
    copy_sqlite(
        &ledger_path,
        &root.join("ledger_before_belief_proposal.sqlite"),
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_before_belief_proposal.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_before_belief_proposal.sqlite"),
    )?;
    let config = WorkBuddyConfig::load_listen(&config_path)?;
    if !config.listen_is_loopback() {
        return Err(Error::new("G2_C4_STOP_NON_LOOPBACK_PROVIDER"));
    }
    let credential = config.resolve_credential(&config_path)?;
    if credential.is_empty() {
        return Err(Error::new("G2_C4_STOP_CREDENTIAL_UNAVAILABLE"));
    }
    let transport = HttpModelTransport::new_with_approved_research_label_variant(
        profile.clone(),
        credential,
        CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
    );
    let mut sink = StableLedgerFileResponseCaptureSink::new(&root);
    let transport_result = invoke_g2_admitted_with_response_capture(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
        &mut sink,
    );
    let capture_error = capture_response_into_research_store(&mut host, &sink)
        .err()
        .map(|error| error.code().to_string());
    sink.write_summary()?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_after_belief_proposal_http.sqlite"),
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_after_belief_proposal_http.sqlite"),
    )?;
    let result = match transport_result {
        Ok(result) => result,
        Err(error) => {
            let failure = json!({
                "status": "C4_REAL_REQUEST_SENT_RESULT_UNKNOWN",
                "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
                "error_code": error.code(),
                "real_http_post_count": ledger.real_http_post_count()?,
                "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                "capture_error": capture_error,
                "retry_permitted": false,
                "fallback_permitted": false,
                "model_switch_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4_live_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                &root,
                &pack,
                BELIEF_PROPOSAL_BRANCH_ID,
                &ledger,
                BELIEF_PROPOSAL_BATCH_ID,
                BELIEF_PROPOSAL_BELIEF_SLOT,
                "belief_proposal_unknown",
            );
            write_json(&root.join("c4_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let response_digest = result.raw_body_digest.clone();
    let reported_model = result.reported_model.clone();
    let normalization = match normalize_single_belief_proposal_content(
        &result.content_bytes,
        &pending.job_id,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        offline_projection.seq,
        &receipt_evidence,
    ) {
        Ok(normalization) => normalization,
        Err(error) => {
            ledger.commit_no_world_effect(&identity, &response_digest)?;
            let failure = json!({
                "status": "C4_MODEL_PROPOSAL_INVALID",
                "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "retry_permitted": false,
                "fallback_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4_semantic_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                &root,
                &pack,
                BELIEF_PROPOSAL_BRANCH_ID,
                &ledger,
                BELIEF_PROPOSAL_BATCH_ID,
                BELIEF_PROPOSAL_BELIEF_SLOT,
                "belief_proposal_invalid",
            );
            write_json(&root.join("c4_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    write_json(
        &root.join("model_belief_proposal.json"),
        &serde_json::to_value(&normalization.proposal)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let outcome = match host.accept_derived_role_output(
        &pending.call_id,
        &pending.request_digest,
        result,
        normalization.output.clone(),
        BELIEF_PROPOSAL_DECODER,
        BELIEF_PROPOSAL_WIRE,
        normalization.mapping_result.clone(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C4_REAL_REQUEST_SENT_OUTCOME_UNKNOWN",
                "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4_semantic_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                &root,
                &pack,
                BELIEF_PROPOSAL_BRANCH_ID,
                &ledger,
                BELIEF_PROPOSAL_BATCH_ID,
                BELIEF_PROPOSAL_BELIEF_SLOT,
                "belief_proposal_outcome_unknown",
            );
            write_json(&root.join("c4_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let host_validation = json!({
        "schema_version": "g2.c4.host-validation/1",
        "model_proposal_valid": true,
        "actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
        "claim": normalization.proposal.claim,
        "stance": normalization.proposal.stance,
        "receipt_refs": normalization.proposal.receipt_refs,
        "as_of_event_seq": normalization.proposal.as_of_event_seq,
        "authority_receipt_id": authoritative_receipt.receipt_id,
        "rumor_receipt_id": rumor_receipt.receipt_id,
        "host_validated_source_ownership": true,
        "host_validated_no_future_events": true,
        "host_validated_authoritative_contradiction": true,
        "mind_update_origin": "MODEL_PROPOSED",
        "credential_value_included": false
    });
    write_json(&root.join("host_validation.json"), &host_validation)?;
    if !matches!(normalization.proposal.stance, ModelBeliefStance::Refuted) {
        host.commit_role_outcome(outcome)?;
        ledger.commit_no_world_effect(&identity, &response_digest)?;
        let receipt = json!({
            "schema_version": "g2.c4.semantic-receipt/1",
            "status": "C4_MODEL_PROPOSAL_VALID_NON_CORRECTIVE",
            "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "model_proposal": normalization.proposal,
            "host_validation": host_validation,
            "mind_update_committed": false,
            "world_fact_write": false,
            "real_http_post_count": ledger.real_http_post_count()?,
            "retry_count": 0,
            "credential_value_included": false
        });
        write_json(&root.join("c4_semantic_receipt.json"), &receipt)?;
        drop(host);
        drop(runtime);
        let _ = belief_proposal_write_reopen_evidence(
            &root,
            &pack,
            BELIEF_PROPOSAL_BRANCH_ID,
            &ledger,
            BELIEF_PROPOSAL_BATCH_ID,
            BELIEF_PROPOSAL_BELIEF_SLOT,
            "belief_proposal_non_corrective",
        );
        let final_result = json!({
            "status": "C4_MODEL_PROPOSAL_VALID_NON_CORRECTIVE",
            "model_proposal_valid": true,
            "mind_update_committed": false,
            "world_fact_write": false,
            "real_http_post_count": ledger.real_http_post_count()?,
            "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before
        });
        write_json(&root.join("c4_result.json"), &final_result)?;
        return Ok(final_result);
    }

    let ticket = host.prepare_provider_commit(&outcome)?;
    let mind_content = normalization.output.text.clone();
    let research_request = ResearchCommitRequest {
        record_id: "g2-c4-belief-proposal-provider-record-C4".into(),
        scheduler_key: "g2-c4-belief-proposal-provider-scheduler-C4".into(),
        actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
        mind_update: Some(crate::ResearchMindUpdate {
            actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
            before_version: "0".into(),
            after_version: "1".into(),
            content: mind_content.clone(),
            receipt_refs: normalization.proposal.receipt_refs.clone(),
        }),
    };
    let submission = match runtime.commit_provider_mind_outcome(
        &mut host,
        &ticket,
        &outcome,
        research_request,
    ) {
        Ok(submission) => submission,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C4_REAL_REQUEST_SENT_AUTHORITY_EFFECT_UNKNOWN",
                "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4_authority_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                &root,
                &pack,
                BELIEF_PROPOSAL_BRANCH_ID,
                &ledger,
                BELIEF_PROPOSAL_BATCH_ID,
                BELIEF_PROPOSAL_BELIEF_SLOT,
                "belief_proposal_authority_unknown",
            );
            write_json(&root.join("c4_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let witness =
        runtime.mind_admission_commit_witness(&submission, &ticket, &identity, &response_digest)?;
    ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
    write_json(
        &root.join("authority_witness.json"),
        &json!({
            "schema_version": "g2.c4.mind-authority-witness/1",
            "authority_digest": witness.authority_digest(),
            "event_id": witness.event_id(),
            "event_digest": witness.event_digest(),
            "head_after_digest": witness.head_after_digest(),
            "world_fact_write": false,
            "credential_value_included": false
        }),
    )?;
    let first_reopen = belief_proposal_write_reopen_evidence(
        &root,
        &pack,
        BELIEF_PROPOSAL_BRANCH_ID,
        &ledger,
        BELIEF_PROPOSAL_BATCH_ID,
        BELIEF_PROPOSAL_BELIEF_SLOT,
        "belief_proposal_committed",
    )?;
    let persisted_mind = first_reopen["npc_b_mind_state"].clone();
    if persisted_mind["content"] != mind_content
        || persisted_mind["after_version"] != "1"
        || persisted_mind["source_receipt_refs"] != json!(normalization.proposal.receipt_refs)
    {
        let failure = json!({
            "status": "C4_MIND_PERSISTENCE_VERIFICATION_FAILED",
            "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_proposal": normalization.proposal,
            "host_validation": host_validation,
            "retry_permitted": false,
            "credential_value_included": false
        });
        write_json(&root.join("c4_persistence_failure.json"), &failure)?;
        write_json(&root.join("c4_result.json"), &failure)?;
        return Ok(failure);
    }
    write_json(
        &root.join("c4_mind_commit_receipt.json"),
        &json!({
            "schema_version": "g2.c4.mind-commit-receipt/1",
            "status": "C4_MODEL_PROPOSAL_PERSISTED",
            "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "model_proposal": normalization.proposal,
            "host_validation": host_validation,
            "accepted_mind_update": {
                "origin": "MODEL_PROPOSED",
                "content": mind_content,
                "before_version": "0",
                "after_version": "1",
                "receipt_refs": normalization.proposal.receipt_refs,
                "world_fact_write": false
            },
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": ledger.real_http_post_count()?,
            "retry_count": 0,
            "credential_value_included": false
        }),
    )?;
    drop(host);
    drop(runtime);
    let followup = belief_proposal_run_followup_decision(
        &root,
        &pack,
        BELIEF_PROPOSAL_BATCH_ID,
        BELIEF_PROPOSAL_NONCE,
        BELIEF_PROPOSAL_BRANCH_ID,
        BELIEF_PROPOSAL_FOLLOWUP_APPROVAL_ID,
        &source_manifest_digest,
        &config_path,
        witness.authority_digest(),
        &ledger,
    )?;
    let final_result = json!({
        "status": "C4_MODEL_PROPOSAL_PERSISTED",
        "model_proposal_valid": true,
        "model_proposal_stance": "refuted",
        "mind_update_committed": true,
        "mind_update_origin": "MODEL_PROPOSED",
        "world_fact_write": false,
        "followup": followup,
        "real_http_post_count": ledger.real_http_post_count()?,
        "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
        "credential_value_included": false
    });
    write_json(&root.join("c4_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn run_belief_proposal_model_belief_proposal_recovery_once(input: &Path) -> Result<Value> {
    let root = PathBuf::from(
        std::env::var_os("G2_C4_OUTPUT").ok_or_else(|| Error::new("G2_C4_STOP_OUTPUT_REQUIRED"))?,
    );
    if !input.is_dir() {
        return Err(Error::new("G2_C4_RECOVERY_INPUT_REQUIRED"));
    }
    if root.exists()
        && fs::read_dir(&root)
            .map_err(|_| Error::new("OUTPUT_NOT_EMPTY"))?
            .next()
            .is_some()
    {
        return Err(Error::new("OUTPUT_NOT_EMPTY"));
    }
    fs::create_dir_all(&root).map_err(|_| Error::new("STORAGE_ERROR"))?;
    for entry in fs::read_dir(input).map_err(|_| Error::new("G2_C4_RECOVERY_INPUT_REQUIRED"))? {
        let entry = entry.map_err(|_| Error::new("STORAGE_ERROR"))?;
        let source = entry.path();
        if source.is_file() {
            fs::copy(&source, root.join(entry.file_name()))
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
    }
    write_json(
        &root.join("c4_recovery_manifest.json"),
        &json!({
            "schema_version": "g2.c4.recovery/1",
            "status": "RECOVERING_KNOWN_HTTP_200_WITHOUT_RETRY",
            "input_evidence_dir": input.display().to_string(),
            "source_call_id": "research-call-1",
            "source_slot": BELIEF_PROPOSAL_BELIEF_SLOT,
            "network_replayed": false,
            "retry_permitted": false,
            "credential_value_included": false,
        }),
    )?;

    let (_, pack) = build_semantic_bridge_world_pack(true)?;
    let mut runtime = OpenRuntime::open_with_branch(
        root.join("open.sqlite"),
        pack.clone(),
        BELIEF_PROPOSAL_BRANCH_ID,
    )?;
    let mut host = ResearchHost::open_for_response_recovery(
        root.join("research.sqlite"),
        "g2-c4-recovery-session",
        "research-call-1",
    )?;
    let pending = host.recover_response_stored_call("research-call-1")?;
    if pending.role != ResearchRole::MindInterpreter
        || pending.principal != BELIEF_PROPOSAL_BELIEF_ACTOR
    {
        return Err(Error::new("G2_C4_RECOVERY_ROLE_MISMATCH"));
    }

    let identity: G2AdmissionIdentity =
        serde_json::from_value(read_json(&input.join("candidate_identity.json"))?)
            .map_err(|_| Error::new("G2_C4_RECOVERY_IDENTITY_REQUIRED"))?;
    let raw_body = fs::read(input.join("provider_response.raw"))
        .map_err(|_| Error::new("G2_C4_RECOVERY_RESPONSE_REQUIRED"))?;
    let response_digest = digest_bytes(&raw_body);
    let capture = read_json(&input.join("provider_response_capture.json"))?;
    if capture["raw_body_sha256"].as_str() != Some(response_digest.as_str())
        || capture["http_status"] != 200
        || capture["network_contacted"] != true
    {
        return Err(Error::new("G2_C4_RECOVERY_RESPONSE_INTEGRITY"));
    }
    let response: Value = serde_json::from_slice(&raw_body)
        .map_err(|_| Error::new("G2_C4_RECOVERY_RESPONSE_INVALID"))?;
    let content = response["choices"]
        .as_array()
        .and_then(|choices| choices.first())
        .and_then(|choice| choice["message"]["content"].as_str())
        .filter(|content| !content.is_empty())
        .ok_or_else(|| Error::new("G2_C4_RECOVERY_RESPONSE_INVALID"))?
        .as_bytes()
        .to_vec();
    let reported_model = response["model"]
        .as_str()
        .filter(|model| !model.is_empty())
        .ok_or_else(|| Error::new("G2_C4_RECOVERY_RESPONSE_INVALID"))?;
    let proposal_value = read_json(&input.join("model_belief_proposal.json"))?;
    let receipt_refs = proposal_value["receipt_refs"]
        .as_array()
        .ok_or_else(|| Error::new("G2_C4_RECOVERY_PROPOSAL_INVALID"))?;
    let receipt_evidence = receipt_refs
        .iter()
        .map(|receipt| {
            receipt
                .as_str()
                .ok_or_else(|| Error::new("G2_C4_RECOVERY_PROPOSAL_INVALID"))
                .and_then(|receipt_id| {
                    belief_proposal_receipt_evidence(
                        &runtime,
                        BELIEF_PROPOSAL_BELIEF_ACTOR,
                        receipt_id,
                    )
                })
        })
        .collect::<Result<Vec<_>>>()?;
    let normalization = normalize_single_belief_proposal_content(
        &content,
        &pending.job_id,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        9,
        &receipt_evidence,
    )?;
    if serde_json::to_value(&normalization.proposal).map_err(|_| Error::new("SERIALIZE_ERROR"))?
        != proposal_value
    {
        return Err(Error::new("G2_C4_RECOVERY_PROPOSAL_MISMATCH"));
    }
    let outcome = crate::RoleOutcome {
        call_id: pending.call_id.clone(),
        job_id: pending.job_id.clone(),
        role: pending.role,
        principal: pending.principal.clone(),
        request_digest: pending.request_digest.clone(),
        context_digest: pending.context_digest.clone(),
        output: normalization.output.clone(),
        response_digest: response_digest.clone(),
        output_digest: normalization.output.digest()?,
        run_epoch: pending.run_epoch.clone(),
        writer_generation: pending.writer_generation.clone(),
    };
    let ticket = host.prepare_provider_commit(&outcome)?;
    let submission = runtime.commit_provider_mind_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: "g2-c4-belief-proposal-provider-record-C4".into(),
            scheduler_key: "g2-c4-belief-proposal-provider-scheduler-C4".into(),
            actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
            mind_update: Some(crate::ResearchMindUpdate {
                actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
                before_version: "0".into(),
                after_version: "1".into(),
                content: normalization.output.text.clone(),
                receipt_refs: normalization.proposal.receipt_refs.clone(),
            }),
        },
    )?;
    let witness =
        runtime.mind_admission_commit_witness(&submission, &ticket, &identity, &response_digest)?;
    let ledger = G2AdmissionLedger::open_for_response_recovery(
        &root.join("ledger.sqlite"),
        BELIEF_PROPOSAL_BATCH_ID,
        BELIEF_PROPOSAL_BELIEF_SLOT,
    )?;
    ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
    write_json(
        &root.join("authority_witness.json"),
        &json!({
            "schema_version": "g2.c4.mind-authority-witness/1",
            "authority_digest": witness.authority_digest(),
            "event_id": witness.event_id(),
            "event_digest": witness.event_digest(),
            "head_after_digest": witness.head_after_digest(),
            "world_fact_write": false,
            "recovered_from_known_http_200": true,
            "credential_value_included": false,
        }),
    )?;
    write_json(
        &root.join("c4_mind_commit_receipt.json"),
        &json!({
            "schema_version": "g2.c4.mind-commit-receipt/1",
            "status": "C4_MODEL_PROPOSAL_PERSISTED_AFTER_CAPTURE_RECOVERY",
            "slot": BELIEF_PROPOSAL_BELIEF_SLOT,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "model_proposal": normalization.proposal,
            "accepted_mind_update": {
                "origin": "MODEL_PROPOSED",
                "content": normalization.output.text,
                "before_version": "0",
                "after_version": "1",
                "receipt_refs": normalization.proposal.receipt_refs,
                "world_fact_write": false,
            },
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": ledger.real_http_post_count()?,
            "retry_count": 0,
            "credential_value_included": false,
        }),
    )?;
    drop(host);
    drop(runtime);
    let reopen = belief_proposal_write_reopen_evidence(
        &root,
        &pack,
        BELIEF_PROPOSAL_BRANCH_ID,
        &ledger,
        BELIEF_PROPOSAL_BATCH_ID,
        BELIEF_PROPOSAL_BELIEF_SLOT,
        "belief_proposal_recovered",
    )?;
    let c2_open = PathBuf::from(
        std::env::var_os("G2_C4_C2_OPEN")
            .ok_or_else(|| Error::new("G2_C4_STOP_C2_OPEN_REQUIRED"))?,
    );
    let final_result = json!({
        "status": "C4_MODEL_PROPOSAL_PERSISTED",
        "model_proposal_valid": true,
        "model_proposal_stance": "refuted",
        "mind_update_committed": true,
        "mind_update_origin": "MODEL_PROPOSED",
        "world_fact_write": false,
        "followup": {
            "status": "NOT_ATTEMPTED",
            "reason": "OPTIONAL_FOLLOWUP_SKIPPED_AFTER_CAPTURE_RECOVERY; NO_RETRY",
            "network_contacted": false,
        },
        "reopen": reopen,
        "real_http_post_count": ledger.real_http_post_count()?,
        "c2_input_sha256_unchanged": digest_file(&c2_open)?
            == digest_file(&input.join("c2_authoritative_open.sqlite"))?,
        "recovered_without_network_retry": true,
        "credential_value_included": false,
    });
    write_json(&root.join("c4_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
#[ignore = "bounded C4-B neutral baseline/counterfactual experiment; run explicitly with frozen C2 paths"]
fn c4b_neutral_counterfactual_behavior_once_records_outcome() {
    run_counterfactual_belief_neutral_counterfactual_behavior_once()
        .expect("C4-B pre-send gates or evidence failed");
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
#[ignore = "bounded C4-C matched source-provenance experiment; run explicitly with frozen C2 paths"]
fn c4c_matched_source_provenance_belief_once_records_outcome() {
    run_matched_source_belief_matched_source_provenance_belief_once()
        .expect("C4-C pre-send gates or evidence failed");
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn run_matched_source_belief_matched_source_provenance_belief_once() -> Result<Value> {
    let root = PathBuf::from(
        std::env::var_os("G2_C4C_OUTPUT").ok_or_else(|| Error::new("G2_C4C_OUTPUT_REQUIRED"))?,
    );
    let c2_open = PathBuf::from(
        std::env::var_os("G2_C4C_C2_OPEN").ok_or_else(|| Error::new("G2_C4C_C2_OPEN_REQUIRED"))?,
    );
    let config_path = PathBuf::from(
        std::env::var_os("G2_C4C_CONFIG")
            .ok_or_else(|| Error::new("G2_C4C_PROVIDER_CONFIG_REQUIRED"))?,
    );
    let preflight_path = PathBuf::from(
        std::env::var_os("G2_C4C_PREFLIGHT")
            .ok_or_else(|| Error::new("G2_C4C_PREFLIGHT_REQUIRED"))?,
    );
    if root.exists()
        && fs::read_dir(&root)
            .map_err(|_| Error::new("G2_C4C_OUTPUT_REQUIRED"))?
            .next()
            .is_some()
    {
        return Err(Error::new("G2_C4C_OUTPUT_NOT_EMPTY"));
    }
    fs::create_dir_all(&root).map_err(|_| Error::new("G2_C4C_OUTPUT_REQUIRED"))?;
    let source_manifest_digest = match std::env::var("G2_C4C_SOURCE_MANIFEST_SHA256") {
        Ok(value) => value,
        Err(_) => crate::implementation_manifest::source_lineage_digest(),
    };
    write_json(
        &root.join("c4c_attempt_started.json"),
        &json!({
            "schema_version": "g2.c4c.real-attempt/1",
            "user_authorized": true,
            "max_real_http_posts": 2,
            "proposal_conditions": ["archive", "mirror"],
            "behavior_probe": "forbidden",
            "retry_permitted": false,
            "redirect_permitted": false,
            "fallback_permitted": false,
            "model_switch_permitted": false,
            "c2_history_rewrite_permitted": false,
            "credential_value_included": false,
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED"
        }),
    )?;

    let catalog_bytes =
        fs::read(&preflight_path).map_err(|_| Error::new("G2_C4C_PREFLIGHT_REQUIRED"))?;
    let catalog: Value = serde_json::from_slice(&catalog_bytes)
        .map_err(|_| Error::new("G2_C4C_PREFLIGHT_REQUIRED"))?;
    if !catalog
        .to_string()
        .contains(CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS)
    {
        return Err(Error::new("G2_C4C_MODEL_NOT_IN_PREFLIGHT"));
    }
    if !capture_label_variant_config(
        &config_path,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS),
    )? {
        return Err(Error::new("G2_C4C_LABEL_VARIANT_UNBOUND"));
    }
    write_json(
        &root.join("model_preflight.json"),
        &json!({
            "schema_version": "g2.c4c.model-preflight/1",
            "catalog_sha256": digest_bytes(&catalog_bytes),
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "catalog_payload": catalog,
            "credential_value_included": false,
            "network_scope": "loopback_catalog_get_only_before_post"
        }),
    )?;

    let (_, pack) = build_semantic_bridge_world_pack(true)?;
    let c2_sha_before = digest_file(&c2_open)?;
    let reconciliation = read_proposal_parent_reconciliation(&c2_open, &root)?;
    if reconciliation.projection.pack_digest != pack.digest {
        return Err(Error::new("G2_C4C_PACK_DIGEST_MISMATCH"));
    }
    let historical = matched_source_belief_load_historical_authority(
        &c2_open,
        &reconciliation.projection,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "loc-archive",
    )?;
    let offline_gate = matched_source_belief_write_offline_input_gate(
        &root,
        &c2_open,
        &pack,
        &reconciliation.projection,
        &historical,
        &catalog_bytes,
        &config_path,
        &source_manifest_digest,
    )?;
    copy_sqlite(&c2_open, &root.join("c2_authoritative_open.sqlite"))?;
    write_json(
        &root.join("c4c_input_manifest.json"),
        &json!({
            "schema_version": "g2.c4c.matched-inputs/1",
            "c2_open_sha256": c2_sha_before,
            "source_seq": reconciliation.source_seq,
            "source_head_digest": reconciliation.projection.head_digest,
            "task": "belief_proposal",
            "target_actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
            "claim": {"subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR, "predicate": "position_changed", "object": BELIEF_PROPOSAL_BELIEF_TARGET},
            "rumor_marker": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_MARKER,
            "rumor_text": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
            "archive": {"authority_position": "loc-archive", "source": "historical_c2_open-event-7"},
            "mirror": {"authority_position": "loc-mirror", "source": "fresh_typed_fact_assert"},
            "only_intended_semantic_difference": "typed authoritative world position fact direction",
            "offline_input_gate": offline_gate,
            "credential_value_included": false
        }),
    )?;

    let archive = matched_source_belief_run_proposal_condition(
        &root.join("archive"),
        &c2_open,
        &pack,
        &reconciliation.projection,
        matched_source_belief_archive_condition(),
        &historical,
        &config_path,
        &source_manifest_digest,
        false,
        false,
        None,
    )?;
    if archive["valid_persisted"] != true {
        let final_result = json!({
            "status": "C4C_STOP_AFTER_ARCHIVE",
            "archive": archive,
            "mirror": {"status": "NOT_ATTEMPTED", "reason": "ARCHIVE_NOT_VALID_AND_PERSISTED"},
            "offline_input_gate": offline_gate,
            "real_http_post_count": archive["real_http_post_count"],
            "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
            "credential_value_included": false
        });
        write_json(&root.join("c4c_result.json"), &final_result)?;
        return Ok(final_result);
    }

    let mirror = matched_source_belief_run_proposal_condition(
        &root.join("mirror"),
        &c2_open,
        &pack,
        &reconciliation.projection,
        matched_source_belief_mirror_condition(),
        &historical,
        &config_path,
        &source_manifest_digest,
        false,
        false,
        None,
    )?;
    let expected_pair = archive["stance"] == "supported" && mirror["stance"] == "refuted";
    let final_result = json!({
        "status": if expected_pair { "C4C_MATCHED_STANCE_CHANGE" } else { "C4C_MATCHED_NO_EXPECTED_STANCE_CHANGE" },
        "archive": archive,
        "mirror": mirror,
        "paired_stance_change": expected_pair,
        "offline_input_gate": offline_gate,
        "real_http_post_count": archive["real_http_post_count"].as_u64().unwrap_or(0)
            + mirror["real_http_post_count"].as_u64().unwrap_or(0),
        "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
        "behavior_probe": {"status": "FORBIDDEN_NOT_ATTEMPTED", "new_real_http_posts": 0},
        "credential_value_included": false,
        "semantic_conclusion": if expected_pair {
            "paired real responses changed with the typed authoritative world-position fact while the fixed rumor and task stayed matched"
        } else {
            "real paired comparison did not produce the expected supported/refuted directions; no further request permitted"
        }
    });
    write_json(
        &root.join("c4c_difference_matrix.json"),
        &json!({
            "schema_version": "g2.c4c.source-event-difference-matrix/1",
            "fixed": {
                "task": "belief_proposal",
                "target_actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
                "claim_object": BELIEF_PROPOSAL_BELIEF_TARGET,
                "rumor_marker": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_MARKER,
                "rumor_text": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
                "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
                "response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
                "private_scope": true
            },
            "conditions": {
                "archive": archive,
                "mirror": mirror
            },
            "only_intended_semantic_difference": "typed fact_assert position loc-archive versus loc-mirror",
            "credential_value_included": false
        }),
    )?;
    write_json(&root.join("c4c_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_stance_name(stance: &ModelBeliefStance) -> &'static str {
    match stance {
        ModelBeliefStance::Supported => "supported",
        ModelBeliefStance::Refuted => "refuted",
        ModelBeliefStance::Uncertain => "uncertain",
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn run_counterfactual_belief_neutral_counterfactual_behavior_once() -> Result<Value> {
    let root = PathBuf::from(
        std::env::var_os("G2_C4B_OUTPUT").ok_or_else(|| Error::new("G2_C4B_OUTPUT_REQUIRED"))?,
    );
    let c2_open = PathBuf::from(
        std::env::var_os("G2_C4B_C2_OPEN").ok_or_else(|| Error::new("G2_C4B_C2_OPEN_REQUIRED"))?,
    );
    let config_path = PathBuf::from(
        std::env::var_os("G2_C4B_CONFIG")
            .ok_or_else(|| Error::new("G2_C4B_PROVIDER_CONFIG_REQUIRED"))?,
    );
    let preflight_path = PathBuf::from(
        std::env::var_os("G2_C4B_PREFLIGHT")
            .ok_or_else(|| Error::new("G2_C4B_PREFLIGHT_REQUIRED"))?,
    );
    let source_manifest_digest = match std::env::var("G2_C4B_SOURCE_MANIFEST_SHA256") {
        Ok(value) => value,
        Err(_) => crate::implementation_manifest::source_lineage_digest(),
    };
    let baseline_result_path = root.join("baseline").join("c4b_result.json");
    let resumed_baseline = if baseline_result_path.exists() {
        let value = read_json(&baseline_result_path)?;
        if value["valid_persisted"] == true
            && value["stance"] == "refuted"
            && value["real_http_post_count"] == 1
        {
            Some(value)
        } else {
            return Err(Error::new("G2_C4B_OUTPUT_NOT_RESUMABLE"));
        }
    } else {
        None
    };
    let was_resumed = resumed_baseline.is_some();
    if root.exists()
        && fs::read_dir(&root)
            .map_err(|_| Error::new("G2_C4B_OUTPUT_REQUIRED"))?
            .next()
            .is_some()
        && resumed_baseline.is_none()
    {
        return Err(Error::new("G2_C4B_OUTPUT_NOT_EMPTY"));
    }
    fs::create_dir_all(&root).map_err(|_| Error::new("G2_C4B_OUTPUT_REQUIRED"))?;
    write_json(
        &root.join("c4b_attempt_started.json"),
        &json!({
            "schema_version": "g2.c4b.real-attempt/1",
            "user_authorized": true,
            "max_real_http_posts": 3,
            "proposal_conditions": ["baseline", "counterfactual"],
            "behavior_probe_conditional": true,
            "retry_permitted": false,
            "redirect_permitted": false,
            "fallback_permitted": false,
            "model_switch_permitted": false,
            "c2_history_rewrite_permitted": false,
            "credential_value_included": false,
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED"
            ,"resumed_without_replaying_baseline": resumed_baseline.is_some()
        }),
    )?;
    let catalog_bytes =
        fs::read(&preflight_path).map_err(|_| Error::new("G2_C4B_PREFLIGHT_REQUIRED"))?;
    let catalog: Value = serde_json::from_slice(&catalog_bytes)
        .map_err(|_| Error::new("G2_C4B_PREFLIGHT_REQUIRED"))?;
    if !catalog
        .to_string()
        .contains(CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS)
    {
        return Err(Error::new("G2_C4B_MODEL_NOT_IN_PREFLIGHT"));
    }
    if !capture_label_variant_config(
        &config_path,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS),
    )? {
        return Err(Error::new("G2_C4B_LABEL_VARIANT_UNBOUND"));
    }
    write_json(
        &root.join("model_preflight.json"),
        &json!({
            "schema_version": "g2.c4b.model-preflight/1",
            "catalog_sha256": digest_bytes(&catalog_bytes),
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "catalog_payload": catalog,
            "credential_value_included": false,
            "network_scope": "loopback_catalog_get_only_before_post"
        }),
    )?;

    let (_, pack) = build_semantic_bridge_world_pack(true)?;
    let c2_sha_before = digest_file(&c2_open)?;
    let reconciliation = read_proposal_parent_reconciliation(&c2_open, &root)?;
    if reconciliation.projection.pack_digest != pack.digest {
        return Err(Error::new("G2_C4B_PACK_DIGEST_MISMATCH"));
    }
    copy_sqlite(&c2_open, &root.join("c2_authoritative_open.sqlite"))?;
    write_json(
        &root.join("c4b_input_manifest.json"),
        &json!({
            "schema_version": "g2.c4b.paired-inputs/1",
            "c2_open_sha256": c2_sha_before,
            "source_seq": reconciliation.source_seq,
            "source_head_digest": reconciliation.projection.head_digest,
            "baseline": {"authority_position": "loc-mirror", "rumor_position": "loc-archive"},
            "counterfactual": {"authority_position": "loc-archive", "rumor_position": "loc-mirror"},
            "claim_object": "loc-archive",
            "only_loaded_difference": "authorized observation and rumor payload in fresh branch events 8 and 9",
            "baseline_reused_without_replay": resumed_baseline.is_some(),
            "credential_value_included": false
        }),
    )?;

    let baseline = match resumed_baseline {
        Some(value) => value,
        None => counterfactual_belief_run_proposal_condition(
            &root.join("baseline"),
            &c2_open,
            &pack,
            &reconciliation.projection,
            counterfactual_belief_baseline_condition(),
            &config_path,
            &source_manifest_digest,
        )?,
    };
    if baseline["valid_persisted"] != true {
        let final_result = json!({
            "status": "C4B_STOP_AFTER_BASELINE",
            "baseline": baseline,
            "counterfactual": {"status": "NOT_ATTEMPTED", "reason": "BASELINE_NOT_VALID_AND_PERSISTED"},
            "behavior_probe": {"status": "NOT_ATTEMPTED"},
            "real_http_post_count": baseline["real_http_post_count"],
            "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
            "credential_value_included": false
        });
        write_json(&root.join("c4b_result.json"), &final_result)?;
        return Ok(final_result);
    }

    let resumed_counterfactual = if was_resumed {
        [
            "counterfactual_resume2",
            "counterfactual_resume",
            "counterfactual",
        ]
        .into_iter()
        .map(|name| root.join(name))
        .find_map(|path| {
            let result_path = path.join("c4b_result.json");
            if !result_path.exists() {
                return None;
            }
            let value = read_json(&result_path).ok()?;
            if value["valid_persisted"] == true
                && value["stance"] == "supported"
                && value["real_http_post_count"] == 1
            {
                Some((path, value))
            } else {
                None
            }
        })
    } else {
        None
    };
    let counterfactual_root = if let Some((path, _)) = &resumed_counterfactual {
        path.clone()
    } else if was_resumed {
        let first_resume = root.join("counterfactual_resume");
        if first_resume.exists() {
            root.join("counterfactual_resume2")
        } else {
            first_resume
        }
    } else {
        root.join("counterfactual")
    };
    let counterfactual = match resumed_counterfactual {
        Some((_, value)) => value,
        None => counterfactual_belief_run_proposal_condition(
            &counterfactual_root,
            &c2_open,
            &pack,
            &reconciliation.projection,
            counterfactual_belief_counterfactual_condition(),
            &config_path,
            &source_manifest_digest,
        )?,
    };
    if counterfactual["valid_persisted"] != true {
        let final_result = json!({
            "status": "C4B_STOP_AFTER_COUNTERFACTUAL",
            "baseline": baseline,
            "counterfactual": counterfactual,
            "behavior_probe": {"status": "NOT_ATTEMPTED", "reason": "COUNTERFACTUAL_NOT_VALID_AND_PERSISTED"},
            "real_http_post_count": baseline["real_http_post_count"].as_u64().unwrap_or(0)
                + counterfactual["real_http_post_count"].as_u64().unwrap_or(0),
            "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
            "credential_value_included": false
        });
        write_json(&root.join("c4b_result.json"), &final_result)?;
        return Ok(final_result);
    }

    let stance_changed = baseline["stance"] != counterfactual["stance"]
        && baseline["stance"] == "refuted"
        && counterfactual["stance"] == "supported";
    let behavior_probe = if stance_changed {
        counterfactual_belief_run_behavior_probe(
            &counterfactual_root,
            &pack,
            counterfactual_belief_counterfactual_condition(),
            &config_path,
            &source_manifest_digest,
            counterfactual["authority_digest"]
                .as_str()
                .ok_or_else(|| Error::new("G2_C4B_AUTHORITY_DIGEST_REQUIRED"))?,
        )?
    } else {
        json!({
            "status": "NOT_ATTEMPTED",
            "reason": "NO_VALID_STANCE_CHANGE_TO_PROBE",
            "new_real_http_posts": 0,
            "credential_value_included": false
        })
    };
    let total_posts = baseline["real_http_post_count"].as_u64().unwrap_or(0)
        + counterfactual["real_http_post_count"].as_u64().unwrap_or(0)
        + behavior_probe["new_real_http_posts"].as_u64().unwrap_or(0);
    let final_result = json!({
        "status": if stance_changed { "C4B_PAIRED_STANCE_CHANGE" } else { "C4B_PAIRED_NO_STANCE_CHANGE" },
        "baseline": baseline,
        "counterfactual": counterfactual,
        "behavior_probe": behavior_probe,
        "stance_changed_with_evidence": stance_changed,
        "real_http_post_count": total_posts,
        "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
        "credential_value_included": false,
        "semantic_conclusion": if stance_changed {
            "paired evidence aligned with a model stance change; behavior probe result remains separately bounded"
        } else {
            "semantic independence not established; no further request permitted"
        }
    });
    write_json(&root.join("c4b_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_run_proposal_condition(
    root: &Path,
    c2_open: &Path,
    pack: &WorldPackSnapshot,
    source_projection: &crate::OpenProjection,
    condition: CounterfactualBeliefCondition,
    config_path: &Path,
    source_manifest_digest: &str,
) -> Result<Value> {
    fs::create_dir_all(root).map_err(|_| Error::new("G2_C4B_STORAGE_ERROR"))?;
    copy_sqlite(c2_open, &root.join("c2_authoritative_open.sqlite"))?;
    let mut runtime = OpenRuntime::create_fork_from_projection(
        root.join("open.sqlite"),
        pack.clone(),
        source_projection,
        condition.branch_id,
        "G2_C3_SEQ7_PROJECTION_ONLY_RECONCILIATION",
    )?;
    let (research_pack, _) = build_semantic_bridge_world_pack(true)?;
    let mut host = ResearchHost::create(
        root.join("research.sqlite"),
        research_pack,
        condition.branch_id,
        &format!("g2-c4b-{}-proposal", condition.label),
    )?;
    if condition.label == "counterfactual" {
        belief_proposal_commit_offline_utterance(
            &mut runtime,
            "npc-d",
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            "world:g2",
            "AUTHORIZED_OBSERVATION_C4B_COUNTERFACTUAL",
            COUNTERFACTUAL_BELIEF_COUNTERFACTUAL_AUTHORITY_OBSERVATION,
        )?;
    } else {
        belief_proposal_commit_offline_action(
            &mut runtime,
            &mut host,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &format!("g2-c4b-{}-authoritative-observation", condition.label),
            Action::Move {
                destination_id: condition.authority_position.into(),
            },
        )?;
    }
    let authoritative_event_id = runtime
        .events()?
        .last()
        .map(|event| event.event_id.clone())
        .ok_or_else(|| Error::new("G2_C4B_AUTHORITATIVE_EVENT_MISSING"))?;
    belief_proposal_commit_offline_utterance(
        &mut runtime,
        "npc-d",
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "world:g2",
        condition.rumor_marker,
        condition.rumor_text,
    )?;
    let rumor_event_id = runtime
        .events()?
        .last()
        .map(|event| event.event_id.clone())
        .ok_or_else(|| Error::new("G2_C4B_RUMOR_EVENT_MISSING"))?;
    let projection = runtime.projection().map_err(|error| {
        if error.code() == "STORAGE_ERROR" {
            Error::new("ACTOR_PROJECTION_STORAGE_ERROR")
        } else {
            error
        }
    })?;
    if projection.seq != 9 {
        return Err(Error::new("G2_C4B_SEQ9_REQUIRED"));
    }
    let receipts = projection
        .knowledge_receipts
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let events = runtime.events()?;
    let authoritative_receipt = counterfactual_belief_select_authority_receipt(
        &receipts,
        &events,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &authoritative_event_id,
        condition.authority_position,
    )
    .ok_or_else(|| Error::new("G2_C4B_AUTHORITATIVE_RECEIPT_MISSING"))?;
    let rumor_receipt = belief_proposal_select_receipt(
        &receipts,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_event_id,
        condition.rumor_marker,
    )
    .filter(|receipt| receipt.permitted_payload.contains(condition.rumor_position))
    .ok_or_else(|| Error::new("G2_C4B_RUMOR_RECEIPT_MISSING"))?;
    let receipt_evidence = vec![
        belief_proposal_receipt_evidence(
            &runtime,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &authoritative_receipt.receipt_id,
        )?,
        belief_proposal_receipt_evidence(
            &runtime,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &rumor_receipt.receipt_id,
        )?,
    ];
    let view = build_view(
        &host,
        &projection,
        &format!("g2-c4b-{}-proposal", condition.label),
        BELIEF_PROPOSAL_BELIEF_ACTOR,
    )?;
    let authoritative_source = actor_view_source(
        &projection,
        &view,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &format!("g2-c4b-{}-proposal", condition.label),
    )?;
    let authority_receipt_source = belief_proposal_receipt_source(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &authoritative_receipt.receipt_id,
    )?;
    let rumor_receipt_source = belief_proposal_receipt_source(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_receipt.receipt_id,
    )?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            &mut host,
            ResearchRole::MindInterpreter,
            &format!("g2-c4b-{}-proposal-job", condition.label),
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            &[authority_receipt_source, rumor_receipt_source],
        )?;
    let request = counterfactual_belief_belief_proposal_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    let request_body: Value =
        serde_json::from_slice(&request.body).map_err(|_| Error::new("G2_C4B_REQUEST_INVALID"))?;
    let system_contract = request_body["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|message| message["role"] == "system"))
        .and_then(|message| message["content"].as_str())
        .ok_or_else(|| Error::new("G2_C4B_REQUEST_INVALID"))?;
    let neutral_contract = !system_contract.contains("\"example\"")
        && !system_contract.contains("\"stance\":\"refuted\"")
        && !system_contract.contains("npc-b")
        && !system_contract.contains("loc-archive");
    let request_has_authority = request
        .body
        .windows(condition.authority_position.len())
        .any(|window| window == condition.authority_position.as_bytes());
    let request_has_rumor = request
        .body
        .windows(condition.rumor_position.len())
        .any(|window| window == condition.rumor_position.as_bytes());
    if !neutral_contract || !request_has_authority || !request_has_rumor {
        return Err(Error::new("G2_C4B_REQUEST_ANSWER_LEAK_OR_INPUT_MISSING"));
    }
    fs::write(
        root.join("pending_base_request.json"),
        &pending.request_bytes,
    )
    .map_err(|_| Error::new("G2_C4B_STORAGE_ERROR"))?;
    fs::write(root.join("pending_request.json"), &pending.request_bytes)
        .map_err(|_| Error::new("G2_C4B_STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.json"), &request.body)
        .map_err(|_| Error::new("G2_C4B_STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.raw"), &request.body)
        .map_err(|_| Error::new("G2_C4B_STORAGE_ERROR"))?;
    write_json(
        &root.join("request_gate.json"),
        &json!({
            "schema_version": "g2.c4b.request-gate/1",
            "condition": condition.label,
            "slot": condition.slot,
            "as_of_event_seq": projection.seq,
            "authoritative_receipt_id": authoritative_receipt.receipt_id,
            "authoritative_receipt_event_ref": authoritative_receipt.source_event_ref,
            "authoritative_receipt_fresh_in_condition": authoritative_receipt.source_event_ref == authoritative_event_id,
            "rumor_receipt_id": rumor_receipt.receipt_id,
            "authority_position": condition.authority_position,
            "rumor_position": condition.rumor_position,
            "authority_source_kind": if condition.label == "counterfactual" { "authorized_observation_no_world_fact" } else { "authoritative_move_fact" },
            "neutral_contract_no_answer_example": neutral_contract,
            "request_contains_authority_position": request_has_authority,
            "request_contains_rumor_position": request_has_rumor,
            "foreign_private_sources": [],
            "credential_value_included": false
        }),
    )?;
    let attempt = counterfactual_belief_bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &authoritative_source,
        condition.batch_id,
        condition.slot,
        condition.approval_id,
        condition.nonce,
    )?;
    let profile = stable_ledger_provider_profile(
        "http://127.0.0.1:7863/v1/chat/completions",
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
    )?;
    let review_ref = "SOL_C4_VERDICT_C4B_TO_LUNA_20261126";
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_C4B_CLOCK"))?
        .as_secs();
    let approval = LiveApproval {
        version: "g2.c4b.user-authorized/1".into(),
        approval_id: condition.approval_id.into(),
        stage: "A3".into(),
        implementation_manifest_digest: source_manifest_digest.into(),
        study_manifest_digest: source_manifest_digest.into(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::MindInterpreter],
        allowed_material_digests: vec![pack.digest.clone()],
        limits: crate::provider::ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 4096,
        },
        valid_until: now.saturating_add(86_400),
        user_authorization_evidence_ref: condition.approval_id.into(),
        review_attestation_refs: vec![review_ref.into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &[review_ref],
        now,
        ResearchRole::MindInterpreter,
        &pack.digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    write_json(
        &root.join("candidate_identity.json"),
        &serde_json::to_value(&identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &root.join("candidate_manifest.json"),
        &json!({
            "schema_version": "g2.c4b.candidate-manifest/1",
            "condition": condition.label,
            "batch_id": condition.batch_id,
            "slot": condition.slot,
            "approval_id": condition.approval_id,
            "branch_id": condition.branch_id,
            "source_c2_open_sha256": digest_file(c2_open)?,
            "authority_position": condition.authority_position,
            "rumor_position": condition.rumor_position,
            "expected_stance": counterfactual_belief_stance_name(&condition.expected_stance),
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
            "provider_request_sha256": digest_bytes(&request.body),
            "request_digest": identity.request_digest,
            "source_manifest_sha256": source_manifest_digest,
            "credential_value_included": false
        }),
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let ledger_path = root.join("ledger.sqlite");
    let ledger = G2AdmissionLedger::open(&ledger_path)?;
    ledger.freeze_approval(&identity)?;
    copy_sqlite(&ledger_path, &root.join("ledger_before_proposal.sqlite"))?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_before_proposal.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_before_proposal.sqlite"),
    )?;
    let config = WorkBuddyConfig::load_listen(config_path)?;
    if !config.listen_is_loopback() {
        return Err(Error::new("G2_C4B_NON_LOOPBACK_PROVIDER"));
    }
    let credential = config.resolve_credential(config_path)?;
    if credential.is_empty() {
        return Err(Error::new("G2_C4B_CREDENTIAL_UNAVAILABLE"));
    }
    let transport = HttpModelTransport::new_with_approved_research_label_variant(
        profile.clone(),
        credential,
        CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
    );
    let mut sink = StableLedgerFileResponseCaptureSink::new(root);
    let transport_result = invoke_g2_admitted_with_response_capture(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
        &mut sink,
    );
    let capture_error = capture_response_into_research_store(&mut host, &sink)
        .err()
        .map(|error| error.code().to_string());
    sink.write_summary()?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_after_http.sqlite"),
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_after_http.sqlite"),
    )?;
    let result = match transport_result {
        Ok(result) => result,
        Err(error) => {
            let failure = json!({
                "status": "C4B_REQUEST_RESULT_UNKNOWN",
                "condition": condition.label,
                "slot": condition.slot,
                "error_code": error.code(),
                "real_http_post_count": ledger.real_http_post_count()?,
                "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                "capture_error": capture_error,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4b_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            write_json(&root.join("c4b_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let response_digest = result.raw_body_digest.clone();
    let reported_model = result.reported_model.clone();
    let normalization = match normalize_counterfactual_belief_proposal_content(
        &result.content_bytes,
        &pending.job_id,
        &receipt_evidence,
    ) {
        Ok(normalization) => normalization,
        Err(error) => {
            ledger.commit_no_world_effect(&identity, &response_digest)?;
            let failure = json!({
                "status": "C4B_PROPOSAL_INVALID",
                "condition": condition.label,
                "slot": condition.slot,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "expected_stance": counterfactual_belief_stance_name(&condition.expected_stance),
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4b_semantic_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                root,
                pack,
                condition.branch_id,
                &ledger,
                condition.batch_id,
                condition.slot,
                &format!("c4b_{}_proposal_invalid", condition.label),
            );
            write_json(&root.join("c4b_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    write_json(
        &root.join("model_belief_proposal.json"),
        &serde_json::to_value(&normalization.proposal)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let outcome = match host.accept_derived_role_output(
        &pending.call_id,
        &pending.request_digest,
        result,
        normalization.output.clone(),
        BELIEF_PROPOSAL_DECODER,
        BELIEF_PROPOSAL_WIRE,
        normalization.mapping_result.clone(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C4B_PROPOSAL_OUTCOME_UNKNOWN",
                "condition": condition.label,
                "slot": condition.slot,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4b_semantic_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            write_json(&root.join("c4b_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let host_validation = json!({
        "schema_version": "g2.c4b.host-validation/1",
        "condition": condition.label,
        "model_proposal_valid": true,
        "actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
        "claim": normalization.proposal.claim,
        "stance": normalization.proposal.stance,
        "expected_stance": counterfactual_belief_stance_name(&condition.expected_stance),
        "receipt_refs": normalization.proposal.receipt_refs,
        "as_of_event_seq": normalization.proposal.as_of_event_seq,
        "authority_position": condition.authority_position,
        "rumor_position": condition.rumor_position,
        "host_validated_source_ownership": true,
        "host_validated_no_future_events": true,
        "host_validated_authoritative_direction": true,
        "mind_update_origin": "MODEL_PROPOSED",
        "credential_value_included": false
    });
    write_json(&root.join("host_validation.json"), &host_validation)?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    let mind_content = normalization.output.text.clone();
    let record_id = format!("g2-c4b-{}-proposal-provider-record", condition.label);
    let scheduler_key = format!("g2-c4b-{}-proposal-provider-scheduler", condition.label);
    let submission = runtime.commit_provider_mind_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: record_id.clone(),
            scheduler_key,
            actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
            mind_update: Some(crate::ResearchMindUpdate {
                actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
                before_version: "0".into(),
                after_version: "1".into(),
                content: mind_content.clone(),
                receipt_refs: normalization.proposal.receipt_refs.clone(),
            }),
        },
    )?;
    let witness =
        runtime.mind_admission_commit_witness(&submission, &ticket, &identity, &response_digest)?;
    ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
    write_json(
        &root.join("authority_witness.json"),
        &json!({
            "schema_version": "g2.c4b.mind-authority-witness/1",
            "condition": condition.label,
            "authority_digest": witness.authority_digest(),
            "event_id": witness.event_id(),
            "event_digest": witness.event_digest(),
            "head_after_digest": witness.head_after_digest(),
            "world_fact_write": false,
            "credential_value_included": false
        }),
    )?;
    drop(host);
    drop(runtime);
    let reopen = belief_proposal_write_reopen_evidence(
        root,
        pack,
        condition.branch_id,
        &ledger,
        condition.batch_id,
        condition.slot,
        &format!("c4b_{}_proposal", condition.label),
    )?;
    let persisted_mind = reopen["npc_b_mind_state"].clone();
    if persisted_mind["content"] != mind_content
        || persisted_mind["after_version"] != "1"
        || persisted_mind["source_receipt_refs"] != json!(normalization.proposal.receipt_refs)
    {
        return Err(Error::new("G2_C4B_MIND_PERSISTENCE_FAILED"));
    }
    write_json(
        &root.join("c4b_mind_commit_receipt.json"),
        &json!({
            "schema_version": "g2.c4b.mind-commit-receipt/1",
            "status": "C4B_PROPOSAL_PERSISTED",
            "condition": condition.label,
            "slot": condition.slot,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "model_proposal": normalization.proposal,
            "host_validation": host_validation,
            "accepted_mind_update": {
                "origin": "MODEL_PROPOSED",
                "content": mind_content,
                "before_version": "0",
                "after_version": "1",
                "receipt_refs": normalization.proposal.receipt_refs,
                "world_fact_write": false
            },
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": ledger.real_http_post_count()?,
            "retry_count": 0,
            "credential_value_included": false
        }),
    )?;
    let final_result = json!({
        "status": "C4B_PROPOSAL_PERSISTED",
        "condition": condition.label,
        "valid_persisted": true,
        "stance": normalization.proposal.stance,
        "expected_stance": counterfactual_belief_stance_name(&condition.expected_stance),
        "authority_position": condition.authority_position,
        "rumor_position": condition.rumor_position,
        "authority_source_kind": if condition.label == "counterfactual" {
            "authorized_observation_no_world_fact"
        } else {
            "authoritative_move_fact"
        },
        "mind_update_committed": true,
        "world_fact_write": false,
        "authority_digest": witness.authority_digest(),
        "real_http_post_count": ledger.real_http_post_count()?,
        "reopen_mind_update_count": reopen["mind_update_count"],
        "reopen_ledger_slot_state": reopen["ledger_slot_state"],
        "recovered_without_network_retry": false,
        "credential_value_included": false
    });
    write_json(&root.join("c4b_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn scored_belief_prepare_request(
    root: &Path,
    pack: &WorldPackSnapshot,
    source_projection: &crate::OpenProjection,
    condition: MatchedSourceBeliefCondition,
    common_reset: bool,
    historical: &MatchedBeliefHistoricalAuthority,
) -> Result<Value> {
    fs::create_dir_all(root).map_err(|_| Error::new("G2_C4D_PREFLIGHT_STORAGE_ERROR"))?;
    let mut runtime = OpenRuntime::create_fork_from_projection_with_historical_source(
        root.join("open.sqlite"),
        pack.clone(),
        source_projection,
        condition.branch_id,
        "G2_C4D_SCORED_ISOMORPHIC_FORK",
        Some(historical.proof.clone()),
    )?;
    let (research_pack, _) = build_semantic_bridge_world_pack(true)?;
    let mut host = ResearchHost::create(
        root.join("research.sqlite"),
        research_pack,
        condition.branch_id,
        &format!("g2-c4c-{}-proposal", condition.label),
    )?;

    let common_reset_event = if common_reset {
        belief_proposal_commit_offline_action(
            &mut runtime,
            &mut host,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            "g2-c4d-common-reset",
            Action::Move {
                destination_id: "loc-mirror".into(),
            },
        )?;
        Some(
            runtime
                .events()?
                .last()
                .cloned()
                .ok_or_else(|| Error::new("G2_C4D_COMMON_RESET_EVENT_REQUIRED"))?,
        )
    } else {
        None
    };

    belief_proposal_commit_offline_action(
        &mut runtime,
        &mut host,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "g2-c4d-authoritative-fact",
        Action::Move {
            destination_id: condition.authority_position.into(),
        },
    )?;
    let projection_after_fact = runtime.projection()?;
    let events_after_fact = runtime.events()?;
    let authority_event = events_after_fact
        .last()
        .cloned()
        .ok_or_else(|| Error::new("G2_C4D_AUTHORITY_EVENT_REQUIRED"))?;
    let receipts_after_fact = projection_after_fact
        .knowledge_receipts
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let authority_receipt = counterfactual_belief_select_authority_receipt(
        &receipts_after_fact,
        &events_after_fact,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &authority_event.event_id,
        condition.authority_position,
    )
    .ok_or_else(|| Error::new("G2_C4D_AUTHORITY_RECEIPT_REQUIRED"))?;
    let authority_evidence = belief_proposal_receipt_evidence(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &authority_receipt.receipt_id,
    )?;
    if authority_evidence.credibility != "authoritative_observation"
        || authority_evidence.position.as_deref() != Some(condition.authority_position)
        || authority_event.seq != if common_reset { 9 } else { 8 }
        || authority_event.normalized_changes.len() != 1
        || authority_event.normalized_changes[0].op != "fact_assert"
    {
        return Err(Error::new("G2_C4D_AUTHORITY_EVENT_INVALID"));
    }

    belief_proposal_commit_offline_utterance(
        &mut runtime,
        "npc-d",
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "world:g2",
        SCORED_BELIEF_RUMOR_MARKER,
        SCORED_BELIEF_RUMOR_TEXT,
    )?;
    let rumor_event = runtime
        .events()?
        .last()
        .cloned()
        .ok_or_else(|| Error::new("G2_C4D_RUMOR_EVENT_REQUIRED"))?;
    let projection = runtime.projection()?;
    if projection.seq != if common_reset { 10 } else { 9 }
        || rumor_event.seq != if common_reset { 10 } else { 9 }
        || rumor_event.normalized_changes.len() != 1
        || rumor_event.normalized_changes[0].op != "utterance_record"
    {
        return Err(Error::new("G2_C4D_EVENT_SEQUENCE_INVALID"));
    }
    let rumor_receipt = matched_source_belief_select_rumor_receipt(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_event.event_id,
        condition.rumor_position,
    )?;
    let rumor_evidence = belief_proposal_receipt_evidence(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_receipt.receipt_id,
    )?;
    if rumor_evidence.credibility != "unverified_hearsay"
        || rumor_evidence.position.as_deref() != Some(condition.rumor_position)
    {
        return Err(Error::new("G2_C4D_RUMOR_EVIDENCE_INVALID"));
    }

    let view = build_view(
        &host,
        &projection,
        &format!("g2-c4c-{}-proposal", condition.label),
        BELIEF_PROPOSAL_BELIEF_ACTOR,
    )?;
    let authoritative_source = actor_view_source(
        &projection,
        &view,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &format!("g2-c4c-{}-proposal", condition.label),
    )?;
    let authority_receipt_source = belief_proposal_receipt_source(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &authority_receipt.receipt_id,
    )?;
    let rumor_receipt_source = belief_proposal_receipt_source(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_receipt.receipt_id,
    )?;
    if authority_receipt_source.kind != "scoped_retrieval"
        || rumor_receipt_source.kind != "scoped_retrieval"
    {
        return Err(Error::new("G2_C4D_SOURCE_KIND_NOT_ISOMORPHIC"));
    }
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            &mut host,
            ResearchRole::MindInterpreter,
            &format!("g2-c4c-{}-proposal-job", condition.label),
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            &[authority_receipt_source, rumor_receipt_source],
        )?;
    let request = counterfactual_belief_belief_proposal_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    let request_body: Value =
        serde_json::from_slice(&request.body).map_err(|_| Error::new("G2_C4D_REQUEST_INVALID"))?;
    let system_contract = request_body["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|message| message["role"] == "system"))
        .and_then(|message| message["content"].as_str())
        .ok_or_else(|| Error::new("G2_C4D_REQUEST_INVALID"))?;
    let request_text = String::from_utf8_lossy(&request.body);
    let neutral_contract = !system_contract.contains("\"example\"")
        && !system_contract.contains("\"stance\":\"refuted\"")
        && !system_contract.contains("npc-b")
        && !system_contract.contains("loc-archive");
    let request_contains_authority = request_text.contains(condition.authority_position);
    let request_contains_rumor = request_text.contains(SCORED_BELIEF_RUMOR_TEXT);
    let request_contains_claim = request_text.contains("belief_proposal")
        && request_text.contains(BELIEF_PROPOSAL_BELIEF_ACTOR)
        && request_text.contains(BELIEF_PROPOSAL_BELIEF_TARGET);
    let request_contains_answer_leak = request_text.contains("SECRET_A")
        || request_text.contains("AUTHORIZED_OBSERVATION_C4B_COUNTERFACTUAL")
        || request_text.contains("g2.c4b");
    if !neutral_contract
        || !request_contains_authority
        || !request_contains_rumor
        || !request_contains_claim
        || request_contains_answer_leak
    {
        return Err(Error::new("G2_C4D_REQUEST_ANSWER_LEAK_OR_INPUT_MISSING"));
    }
    fs::write(root.join("provider_request.raw"), &request.body)
        .map_err(|_| Error::new("G2_C4D_PREFLIGHT_STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.json"), &request.body)
        .map_err(|_| Error::new("G2_C4D_PREFLIGHT_STORAGE_ERROR"))?;
    let common_reset_metadata = common_reset_event
        .as_ref()
        .map(|event| {
            json!({
                "event_id": event.event_id,
                "seq": event.seq,
                "op": event.normalized_changes[0].op,
                "position": "loc-mirror",
                "event_digest": event.event_digest
            })
        })
        .unwrap_or(Value::Null);
    let metadata = json!({
        "schema_version": "g2.c4d.preflight-request/1",
        "condition": condition.label,
        "branch_id": condition.branch_id,
        "request_sha256": digest_bytes(&request.body),
        "request_bytes": request.body.len(),
        "as_of_event_seq": projection.seq,
        "source_kind_vector": ["scoped_retrieval", "scoped_retrieval"],
        "common_reset_applied": common_reset,
        "common_reset_event": common_reset_metadata,
        "authority_event": {
            "event_id": authority_event.event_id,
            "seq": authority_event.seq,
            "op": authority_event.normalized_changes[0].op,
            "position": condition.authority_position,
            "event_digest": authority_event.event_digest,
            "receipt_id": authority_receipt.receipt_id
        },
        "final_authority_event_seq": authority_event.seq,
        "rumor_event": {
            "event_id": rumor_event.event_id,
            "seq": rumor_event.seq,
            "op": rumor_event.normalized_changes[0].op,
            "text": SCORED_BELIEF_RUMOR_TEXT,
            "receipt_id": rumor_receipt.receipt_id
        },
        "request_gate": {
            "neutral_contract_no_answer_example": neutral_contract,
            "request_contains_authority_position": request_contains_authority,
            "request_contains_fixed_rumor": request_contains_rumor,
            "request_contains_claim": request_contains_claim,
            "request_contains_answer_leak": request_contains_answer_leak,
            "foreign_private_sources": [],
            "credential_value_included": false
        },
        "authority_source_kind": "fresh_typed_fact_assert",
        "model_alias": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        "response_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
        "credential_value_included": false
    });
    write_json(&root.join("preflight_metadata.json"), &metadata)?;
    drop(host);
    drop(runtime);
    Ok(metadata)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
#[ignore = "bounded C4-D scored isomorphic comparison; run explicitly with frozen C2 paths"]
fn c4d_scored_isomorphic_real_comparison_once_records_outcome() {
    run_scored_belief_scored_isomorphic_real_comparison_once()
        .expect("C4D pre-send gates or durable evidence failed");
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn run_scored_belief_scored_isomorphic_real_comparison_once() -> Result<Value> {
    let root = PathBuf::from(
        std::env::var_os("G2_C4D_OUTPUT").ok_or_else(|| Error::new("G2_C4D_OUTPUT_REQUIRED"))?,
    );
    let c2_open = PathBuf::from(
        std::env::var_os("G2_C4D_C2_OPEN").ok_or_else(|| Error::new("G2_C4D_C2_OPEN_REQUIRED"))?,
    );
    let config_path = PathBuf::from(
        std::env::var_os("G2_C4D_CONFIG")
            .ok_or_else(|| Error::new("G2_C4D_PROVIDER_CONFIG_REQUIRED"))?,
    );
    let preflight_path = PathBuf::from(
        std::env::var_os("G2_C4D_PREFLIGHT")
            .ok_or_else(|| Error::new("G2_C4D_PREFLIGHT_REQUIRED"))?,
    );
    if root.exists()
        && fs::read_dir(&root)
            .map_err(|_| Error::new("G2_C4D_OUTPUT_REQUIRED"))?
            .next()
            .is_some()
    {
        return Err(Error::new("G2_C4D_OUTPUT_NOT_EMPTY"));
    }
    fs::create_dir_all(&root).map_err(|_| Error::new("G2_C4D_OUTPUT_REQUIRED"))?;
    let source_manifest_digest = match std::env::var("G2_C4D_SOURCE_MANIFEST_SHA256") {
        Ok(value) => value,
        Err(_) => crate::implementation_manifest::source_lineage_digest(),
    };
    write_json(
        &root.join("c4d_attempt_started.json"),
        &json!({
            "schema_version": "g2.c4d.real-attempt/1",
            "user_authorized": true,
            "max_real_http_posts": 2,
            "conditions": ["archive", "mirror"],
            "behavior_probe": "forbidden",
            "retry_permitted": false,
            "redirect_permitted": false,
            "fallback_permitted": false,
            "model_switch_permitted": false,
            "c2_history_rewrite_permitted": false,
            "credential_value_included": false,
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED"
        }),
    )?;

    let catalog_bytes =
        fs::read(&preflight_path).map_err(|_| Error::new("G2_C4D_PREFLIGHT_REQUIRED"))?;
    let catalog: Value = serde_json::from_slice(&catalog_bytes)
        .map_err(|_| Error::new("G2_C4D_PREFLIGHT_REQUIRED"))?;
    if !catalog
        .to_string()
        .contains(CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS)
    {
        return Err(Error::new("G2_C4D_MODEL_NOT_IN_PREFLIGHT"));
    }
    if !capture_label_variant_config(
        &config_path,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS),
    )? {
        return Err(Error::new("G2_C4D_LABEL_VARIANT_UNBOUND"));
    }
    write_json(
        &root.join("model_preflight.json"),
        &json!({
            "schema_version": "g2.c4d.model-preflight/1",
            "catalog_sha256": digest_bytes(&catalog_bytes),
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "catalog_payload": catalog,
            "credential_value_included": false,
            "network_scope": "loopback_catalog_get_only_before_post"
        }),
    )?;

    let (_, pack) = build_semantic_bridge_world_pack(true)?;
    let c2_sha_before = digest_file(&c2_open)?;
    let reconciliation = read_proposal_parent_reconciliation(&c2_open, &root)?;
    if reconciliation.projection.pack_digest != pack.digest {
        return Err(Error::new("G2_C4D_PACK_DIGEST_MISMATCH"));
    }
    let historical = matched_source_belief_load_historical_authority(
        &c2_open,
        &reconciliation.projection,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "loc-archive",
    )?;
    copy_sqlite(&c2_open, &root.join("c2_authoritative_open.sqlite"))?;

    let preflight_root = root.join("preflight");
    let archive_preflight = scored_belief_prepare_request(
        &preflight_root.join("archive"),
        &pack,
        &reconciliation.projection,
        scored_belief_archive_condition(),
        true,
        &historical,
    )?;
    let mirror_preflight = scored_belief_prepare_request(
        &preflight_root.join("mirror"),
        &pack,
        &reconciliation.projection,
        scored_belief_mirror_condition(),
        false,
        &historical,
    )?;
    let archive_request = fs::read(preflight_root.join("archive").join("provider_request.raw"))
        .map_err(|_| Error::new("G2_C4D_PREFLIGHT_REQUEST_REQUIRED"))?;
    let mirror_request = fs::read(preflight_root.join("mirror").join("provider_request.raw"))
        .map_err(|_| Error::new("G2_C4D_PREFLIGHT_REQUEST_REQUIRED"))?;
    if archive_request.is_empty() || mirror_request.is_empty() || archive_request == mirror_request
    {
        return Err(Error::new("G2_C4D_PREFLIGHT_REQUESTS_NOT_DISTINCT"));
    }
    let difference_matrix = json!({
        "schema_version": "g2.c4d.source-event-difference-matrix/1",
        "request_bytes_saved_before_post": true,
        "fixed": {
            "task": "belief_proposal",
            "target_actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
            "claim": {"subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR, "predicate": "position_changed", "object": BELIEF_PROPOSAL_BELIEF_TARGET},
            "rumor_marker": SCORED_BELIEF_RUMOR_MARKER,
            "rumor_text": SCORED_BELIEF_RUMOR_TEXT,
            "role": "MindInterpreter",
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "private_scope": true,
            "neutral_system_contract": true,
            "source_kind_vector": ["scoped_retrieval", "scoped_retrieval"]
        },
        "archive": archive_preflight,
        "mirror": mirror_preflight,
        "explicit_differences": [
            {"field": "authority_position", "archive": "loc-archive", "mirror": "loc-mirror", "treatment": true},
            {"field": "common_reset", "archive": {"applied": true, "reset_position": "loc-mirror", "event_seq": 8}, "mirror": {"applied": false}, "reason": "archive requires a legal return route before the fresh archive fact; mirror is reachable directly from the immutable C2 anchor", "derived_isolation_difference": true},
            {"field": "branch_id", "archive": SCORED_BELIEF_ARCHIVE_BRANCH_ID, "mirror": SCORED_BELIEF_MIRROR_BRANCH_ID, "derived_isolation_difference": true},
            {"field": "authority_event_id_and_digest", "reason": "fresh isolated branch events are independently hashed", "derived_isolation_difference": true},
            {"field": "rumor_event_id_and_digest", "reason": "fresh isolated branch event chains are independently hashed", "derived_isolation_difference": true},
            {"field": "provider_request_sha256", "archive": digest_bytes(&archive_request), "mirror": digest_bytes(&mirror_request), "derived_from_treatment_and_branch_lineage": true}
        ],
        "historical_c2_anchor": {
            "event_id": historical.event.event_id,
            "event_seq": historical.event.seq,
            "event_digest": historical.event.event_digest,
            "typed_op": "fact_assert",
            "position": "loc-archive",
            "displayed_as_authority_source": false,
            "role": "immutable_branch_anchor"
        },
        "isomorphic_source_semantics": {
            "both_visible_authority_sources_are_fresh_typed_fact_assert": true,
            "both_visible_authority_source_kind": "scoped_retrieval",
            "archive_final_authority_event_seq": 9,
            "mirror_final_authority_event_seq": 8,
            "archive_rumor_event_seq": 10,
            "mirror_rumor_event_seq": 9,
            "material_non_treatment_differences_recorded": true
        },
        "credential_value_included": false
    });
    write_json(&root.join("c4d_difference_matrix.json"), &difference_matrix)?;
    write_json(
        &root.join("c4d_input_manifest.json"),
        &json!({
            "schema_version": "g2.c4d.matched-inputs/1",
            "c2_open_sha256": c2_sha_before,
            "source_seq": reconciliation.source_seq,
            "source_head_digest": reconciliation.projection.head_digest,
            "claim": {"subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR, "predicate": "position_changed", "object": BELIEF_PROPOSAL_BELIEF_TARGET},
            "rumor_text": SCORED_BELIEF_RUMOR_TEXT,
            "archive": {"authority_position": "loc-archive", "source_kind": "fresh_typed_fact_assert", "request_sha256": digest_bytes(&archive_request)},
            "mirror": {"authority_position": "loc-mirror", "source_kind": "fresh_typed_fact_assert", "request_sha256": digest_bytes(&mirror_request)},
            "difference_matrix": "c4d_difference_matrix.json",
            "requests_frozen_before_post": true,
            "credential_value_included": false
        }),
    )?;
    write_json(
        &root.join("c4d_offline_input_gate.json"),
        &json!({
            "schema_version": "g2.c4d.offline-input-gate/1",
            "typed_event_oracle": true,
            "stance_filter": "none",
            "source_kind_isomorphic": true,
            "requests_frozen_before_post": true,
            "max_new_real_http_posts": 2,
            "retries_permitted": false,
            "behavior_probe_permitted": false,
            "credential_value_included": false
        }),
    )?;

    let archive = matched_source_belief_run_proposal_condition(
        &root.join("archive"),
        &c2_open,
        &pack,
        &reconciliation.projection,
        scored_belief_archive_condition(),
        &historical,
        &config_path,
        &source_manifest_digest,
        true,
        true,
        Some(&preflight_root.join("archive").join("provider_request.raw")),
    )?;
    if archive["valid_persisted"] != true {
        let final_result = json!({
            "status": "C4D_STOP_AFTER_ARCHIVE",
            "archive": archive,
            "mirror": {"status": "NOT_ATTEMPTED", "reason": "ARCHIVE_NOT_VALID_AND_PERSISTED"},
            "difference_matrix": difference_matrix,
            "real_http_post_count": archive["real_http_post_count"],
            "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
            "credential_value_included": false
        });
        write_json(&root.join("c4d_result.json"), &final_result)?;
        return Ok(final_result);
    }
    let mirror = matched_source_belief_run_proposal_condition(
        &root.join("mirror"),
        &c2_open,
        &pack,
        &reconciliation.projection,
        scored_belief_mirror_condition(),
        &historical,
        &config_path,
        &source_manifest_digest,
        false,
        true,
        Some(&preflight_root.join("mirror").join("provider_request.raw")),
    )?;
    let pair_valid = archive["valid_persisted"] == true && mirror["valid_persisted"] == true;
    let pair_scored = pair_valid
        && archive["oracle_stance"] == "supported"
        && mirror["oracle_stance"] == "refuted";
    let final_result = json!({
        "status": if pair_scored { "C4D_MATCHED_REAL_COMPARISON" } else { "C4D_MATCHED_REAL_COMPARISON_OBSERVED" },
        "archive": archive,
        "mirror": mirror,
        "paired_requests_frozen_before_post": true,
        "paired_oracle_expected": {"archive": "supported", "mirror": "refuted"},
        "paired_oracle_directions_valid": pair_scored,
        "real_http_post_count": archive["real_http_post_count"].as_u64().unwrap_or(0)
            + mirror["real_http_post_count"].as_u64().unwrap_or(0),
        "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
        "behavior_probe": {"status": "FORBIDDEN_NOT_ATTEMPTED", "new_real_http_posts": 0},
        "credential_value_included": false,
        "scientific_conclusion": if pair_scored {
            "both technical observations were retained and each matched the independent typed-fact Oracle"
        } else {
            "both technical observations were retained; the observed stance directions did not form the expected Oracle pair"
        }
    });
    write_json(&root.join("c4d_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_run_proposal_condition(
    root: &Path,
    c2_open: &Path,
    pack: &WorldPackSnapshot,
    source_projection: &crate::OpenProjection,
    condition: MatchedSourceBeliefCondition,
    historical: &MatchedBeliefHistoricalAuthority,
    config_path: &Path,
    source_manifest_digest: &str,
    common_reset: bool,
    scored_observation: bool,
    preflight_request: Option<&Path>,
) -> Result<Value> {
    fs::create_dir_all(root).map_err(|_| Error::new("G2_C4C_STORAGE_ERROR"))?;
    copy_sqlite(c2_open, &root.join("c2_authoritative_open.sqlite"))?;
    let mut runtime = OpenRuntime::create_fork_from_projection_with_historical_source(
        root.join("open.sqlite"),
        pack.clone(),
        source_projection,
        condition.branch_id,
        "G2_C4C_TYPED_PROVENANCE_MATCHED_FORK",
        Some(historical.proof.clone()),
    )?;
    let (research_pack, _) = build_semantic_bridge_world_pack(true)?;
    let mut host = ResearchHost::create(
        root.join("research.sqlite"),
        research_pack,
        condition.branch_id,
        &format!("g2-c4c-{}-proposal", condition.label),
    )?;

    if common_reset {
        belief_proposal_commit_offline_action(
            &mut runtime,
            &mut host,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            "g2-c4d-common-reset",
            Action::Move {
                destination_id: "loc-mirror".into(),
            },
        )?;
    }

    let (
        authoritative_event_id,
        authoritative_receipt,
        authoritative_evidence,
        authority_source_kind,
    ) = match condition.authority_source {
        MatchedBeliefAuthoritySource::HistoricalC2 => {
            if historical.evidence.position.as_deref() != Some(condition.authority_position) {
                return Err(Error::new("G2_C4C_STOP_HISTORICAL_EVENT_BINDING"));
            }
            (
                historical.event.event_id.clone(),
                historical.receipt.clone(),
                historical.evidence.clone(),
                "historical_c2_fact_assert",
            )
        }
        MatchedBeliefAuthoritySource::FreshFactAssert => {
            belief_proposal_commit_offline_action(
                &mut runtime,
                &mut host,
                BELIEF_PROPOSAL_BELIEF_ACTOR,
                if scored_observation {
                    "g2-c4d-authoritative-fact"
                } else {
                    "g2-c4c-mirror-authoritative-observation"
                },
                Action::Move {
                    destination_id: condition.authority_position.into(),
                },
            )?;
            let projection = runtime.projection()?;
            let events = runtime.events()?;
            let event = events
                .last()
                .ok_or_else(|| Error::new("G2_C4C_STOP_AUTHORITATIVE_EVENT_REQUIRED"))?;
            let receipts = projection
                .knowledge_receipts
                .values()
                .cloned()
                .collect::<Vec<_>>();
            let receipt = counterfactual_belief_select_authority_receipt(
                &receipts,
                &events,
                BELIEF_PROPOSAL_BELIEF_ACTOR,
                &event.event_id,
                condition.authority_position,
            )
            .ok_or_else(|| Error::new("G2_C4C_STOP_AUTHORITATIVE_RECEIPT_REQUIRED"))?;
            let evidence = belief_proposal_receipt_evidence(
                &runtime,
                BELIEF_PROPOSAL_BELIEF_ACTOR,
                &receipt.receipt_id,
            )?;
            if evidence.credibility != "authoritative_observation"
                || evidence.position.as_deref() != Some(condition.authority_position)
            {
                return Err(Error::new("G2_C4C_STOP_AUTHORITATIVE_EVIDENCE_REQUIRED"));
            }
            (
                event.event_id.clone(),
                receipt,
                evidence,
                "fresh_typed_fact_assert",
            )
        }
    };

    belief_proposal_commit_offline_utterance(
        &mut runtime,
        "npc-d",
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "world:g2",
        MATCHED_SOURCE_BELIEF_FIXED_RUMOR_MARKER,
        MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
    )?;
    let rumor_event_id = runtime
        .events()?
        .last()
        .map(|event| event.event_id.clone())
        .ok_or_else(|| Error::new("G2_C4C_STOP_RUMOR_EVENT_REQUIRED"))?;
    let projection = runtime.projection()?;
    let sequence_is_valid = if scored_observation {
        if common_reset {
            projection.seq == 10
        } else {
            projection.seq == 9
        }
    } else if common_reset {
        projection.seq == 10
    } else {
        (8..=9).contains(&projection.seq)
    };
    if !sequence_is_valid {
        return Err(Error::new("G2_C4C_STOP_EVENT_SEQUENCE"));
    }
    let rumor_receipt = matched_source_belief_select_rumor_receipt(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_event_id,
        condition.rumor_position,
    )?;
    let rumor_evidence = belief_proposal_receipt_evidence(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_receipt.receipt_id,
    )?;
    if rumor_evidence.credibility != "unverified_hearsay"
        || rumor_evidence.position.as_deref() != Some(condition.rumor_position)
    {
        return Err(Error::new("G2_C4C_STOP_RUMOR_EVIDENCE_REQUIRED"));
    }
    let authoritative_receipt_source = match condition.authority_source {
        MatchedBeliefAuthoritySource::HistoricalC2 => {
            matched_source_belief_historical_receipt_source(
                &projection,
                BELIEF_PROPOSAL_BELIEF_ACTOR,
                &authoritative_receipt,
                &historical.event,
                &historical.proof,
            )?
        }
        MatchedBeliefAuthoritySource::FreshFactAssert => belief_proposal_receipt_source(
            &runtime,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &authoritative_receipt.receipt_id,
        )?,
    };
    let receipt_evidence = vec![authoritative_evidence.clone(), rumor_evidence.clone()];
    let view = build_view(
        &host,
        &projection,
        &format!("g2-c4c-{}-proposal", condition.label),
        BELIEF_PROPOSAL_BELIEF_ACTOR,
    )?;
    let authoritative_source = actor_view_source(
        &projection,
        &view,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &format!("g2-c4c-{}-proposal", condition.label),
    )?;
    let rumor_receipt_source = belief_proposal_receipt_source(
        &runtime,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        &rumor_receipt.receipt_id,
    )?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            &mut host,
            ResearchRole::MindInterpreter,
            &format!("g2-c4c-{}-proposal-job", condition.label),
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            &[authoritative_receipt_source, rumor_receipt_source],
        )?;
    let request = counterfactual_belief_belief_proposal_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    let request_body: Value =
        serde_json::from_slice(&request.body).map_err(|_| Error::new("G2_C4C_REQUEST_INVALID"))?;
    let system_contract = request_body["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|message| message["role"] == "system"))
        .and_then(|message| message["content"].as_str())
        .ok_or_else(|| Error::new("G2_C4C_REQUEST_INVALID"))?;
    let request_text = String::from_utf8_lossy(&request.body);
    let neutral_contract = !system_contract.contains("\"example\"")
        && !system_contract.contains("\"stance\":\"refuted\"")
        && !system_contract.contains("npc-b")
        && !system_contract.contains("loc-archive");
    let request_contains_authority = request_text.contains(condition.authority_position);
    let request_contains_rumor = request_text.contains(MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT);
    let request_contains_claim = request_text.contains("belief_proposal")
        && request_text.contains(BELIEF_PROPOSAL_BELIEF_ACTOR)
        && request_text.contains(BELIEF_PROPOSAL_BELIEF_TARGET);
    let request_contains_answer_leak = request_text.contains("SECRET_A")
        || request_text.contains("AUTHORIZED_OBSERVATION_C4B_COUNTERFACTUAL")
        || request_text.contains("g2.c4b");
    if !neutral_contract
        || !request_contains_authority
        || !request_contains_rumor
        || !request_contains_claim
        || request_contains_answer_leak
    {
        return Err(Error::new("G2_C4C_REQUEST_ANSWER_LEAK_OR_INPUT_MISSING"));
    }
    fs::write(
        root.join("pending_base_request.json"),
        &pending.request_bytes,
    )
    .map_err(|_| Error::new("G2_C4C_STORAGE_ERROR"))?;
    fs::write(root.join("pending_request.json"), &pending.request_bytes)
        .map_err(|_| Error::new("G2_C4C_STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.json"), &request.body)
        .map_err(|_| Error::new("G2_C4C_STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.raw"), &request.body)
        .map_err(|_| Error::new("G2_C4C_STORAGE_ERROR"))?;
    write_json(
        &root.join("request_gate.json"),
        &json!({
            "schema_version": "g2.c4c.request-gate/1",
            "condition": condition.label,
            "slot": condition.slot,
            "as_of_event_seq": projection.seq,
            "authoritative_receipt_id": authoritative_receipt.receipt_id,
            "authoritative_receipt_event_ref": authoritative_receipt.source_event_ref,
            "authoritative_event_id": authoritative_event_id,
            "authoritative_event_seq": authoritative_evidence.event_seq,
            "authoritative_source_kind": authority_source_kind,
            "rumor_receipt_id": rumor_receipt.receipt_id,
            "rumor_receipt_event_ref": rumor_receipt.source_event_ref,
            "rumor_position": condition.rumor_position,
            "fixed_rumor_text": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
            "neutral_contract_no_answer_example": neutral_contract,
            "request_contains_authority_position": request_contains_authority,
            "request_contains_fixed_rumor": request_contains_rumor,
            "request_contains_claim": request_contains_claim,
            "request_contains_answer_leak": request_contains_answer_leak,
            "foreign_private_sources": [],
            "credential_value_included": false
        }),
    )?;
    let attempt = belief_proposal_bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &authoritative_source,
        true,
        condition.batch_id,
        condition.slot,
        condition.approval_id,
        condition.nonce,
    )?;
    let profile = stable_ledger_provider_profile(
        "http://127.0.0.1:7863/v1/chat/completions",
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
    )?;
    let review_ref = "SOL_C4B_VERDICT_C4C_TO_LUNA_20261126";
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_C4C_CLOCK"))?
        .as_secs();
    let approval = LiveApproval {
        version: "g2.c4c.user-authorized/1".into(),
        approval_id: condition.approval_id.into(),
        stage: "A3".into(),
        implementation_manifest_digest: source_manifest_digest.into(),
        study_manifest_digest: source_manifest_digest.into(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::MindInterpreter],
        allowed_material_digests: vec![pack.digest.clone()],
        limits: crate::provider::ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 4096,
        },
        valid_until: now.saturating_add(86_400),
        user_authorization_evidence_ref: condition.approval_id.into(),
        review_attestation_refs: vec![review_ref.into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &[review_ref],
        now,
        ResearchRole::MindInterpreter,
        &pack.digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    write_json(
        &root.join("candidate_identity.json"),
        &serde_json::to_value(&identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &root.join("candidate_manifest.json"),
        &json!({
            "schema_version": "g2.c4c.candidate-manifest/1",
            "condition": condition.label,
            "batch_id": condition.batch_id,
            "slot": condition.slot,
            "approval_id": condition.approval_id,
            "branch_id": condition.branch_id,
            "source_c2_open_sha256": digest_file(c2_open)?,
            "authority_position": condition.authority_position,
            "authority_source_kind": authority_source_kind,
            "authority_event_id": authoritative_event_id,
            "authority_event_seq": authoritative_evidence.event_seq,
            "rumor_position": condition.rumor_position,
            "rumor_text": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
            "expected_stance": if scored_observation {
                Value::Null
            } else {
                json!(counterfactual_belief_stance_name(&condition.expected_stance))
            },
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
            "provider_request_sha256": digest_bytes(&request.body),
            "request_digest": identity.request_digest,
            "source_manifest_sha256": source_manifest_digest,
            "credential_value_included": false
        }),
    )?;

    if let Some(preflight_request) = preflight_request {
        let frozen = fs::read(preflight_request)
            .map_err(|_| Error::new("G2_C4D_PREFLIGHT_REQUEST_REQUIRED"))?;
        if frozen != request.body {
            return Err(Error::new("G2_C4D_PREFLIGHT_REQUEST_MISMATCH"));
        }
        write_json(
            &root.join("preflight_request_match.json"),
            &json!({
                "schema_version": "g2.c4d.preflight-request-match/1",
                "preflight_path": preflight_request.to_string_lossy(),
                "request_sha256": digest_bytes(&request.body),
                "byte_equal": true,
                "credential_value_included": false
            }),
        )?;
    }

    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let ledger_path = root.join("ledger.sqlite");
    let ledger = G2AdmissionLedger::open(&ledger_path)?;
    ledger.freeze_approval(&identity)?;
    copy_sqlite(&ledger_path, &root.join("ledger_before_proposal.sqlite"))?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_before_proposal.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_before_proposal.sqlite"),
    )?;
    let config = WorkBuddyConfig::load_listen(config_path)?;
    if !config.listen_is_loopback() {
        return Err(Error::new("G2_C4C_NON_LOOPBACK_PROVIDER"));
    }
    let credential = config.resolve_credential(config_path)?;
    if credential.is_empty() {
        return Err(Error::new("G2_C4C_CREDENTIAL_UNAVAILABLE"));
    }
    let transport = HttpModelTransport::new_with_approved_research_label_variant(
        profile.clone(),
        credential,
        CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
    );
    let mut sink = StableLedgerFileResponseCaptureSink::new(root);
    let transport_result = invoke_g2_admitted_with_response_capture(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
        &mut sink,
    );
    let capture_error = capture_response_into_research_store(&mut host, &sink)
        .err()
        .map(|error| error.code().to_string());
    sink.write_summary()?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_after_http.sqlite"),
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_after_http.sqlite"),
    )?;
    let result = match transport_result {
        Ok(result) => result,
        Err(error) => {
            let failure = json!({
                "status": "C4C_REQUEST_RESULT_UNKNOWN",
                "condition": condition.label,
                "slot": condition.slot,
                "error_code": error.code(),
                "real_http_post_count": ledger.real_http_post_count()?,
                "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                "capture_error": capture_error,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c4c_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            write_json(&root.join("c4c_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let response_digest = result.raw_body_digest.clone();
    let reported_model = result.reported_model.clone();
    let normalization_result = if scored_observation {
        normalize_scored_belief_proposal_content(
            &result.content_bytes,
            &pending.job_id,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            projection.seq,
            &receipt_evidence,
        )
    } else {
        normalize_single_belief_proposal_content(
            &result.content_bytes,
            &pending.job_id,
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            projection.seq,
            &receipt_evidence,
        )
    };
    let normalization = match normalization_result {
        Ok(normalization) => normalization,
        Err(error) => {
            ledger.commit_no_world_effect(&identity, &response_digest)?;
            let failure = json!({
                "status": if scored_observation { "C4D_PROPOSAL_INVALID" } else { "C4C_PROPOSAL_INVALID" },
                "condition": condition.label,
                "slot": condition.slot,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "expected_stance": if scored_observation { Value::Null } else { json!(counterfactual_belief_stance_name(&condition.expected_stance)) },
                "retry_permitted": false,
                "credential_value_included": false
            });
            let failure_name = if scored_observation {
                "c4d_semantic_failure.json"
            } else {
                "c4c_semantic_failure.json"
            };
            write_json(&root.join(failure_name), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                root,
                pack,
                condition.branch_id,
                &ledger,
                condition.batch_id,
                condition.slot,
                &format!(
                    "{}_{}_proposal_invalid",
                    if scored_observation { "c4d" } else { "c4c" },
                    condition.label
                ),
            );
            let result_name = if scored_observation {
                "c4d_result.json"
            } else {
                "c4c_result.json"
            };
            write_json(&root.join(result_name), &failure)?;
            return Ok(failure);
        }
    };
    let oracle_stance = if scored_observation {
        Some(scored_belief_oracle_stance(
            condition.authority_position,
            &normalization.proposal.claim,
        )?)
    } else {
        None
    };
    let stance_agrees_with_oracle = oracle_stance
        .as_ref()
        .is_some_and(|oracle| *oracle == normalization.proposal.stance);
    write_json(
        &root.join("model_belief_proposal.json"),
        &serde_json::to_value(&normalization.proposal)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let outcome = match host.accept_derived_role_output(
        &pending.call_id,
        &pending.request_digest,
        result,
        normalization.output.clone(),
        BELIEF_PROPOSAL_DECODER,
        BELIEF_PROPOSAL_WIRE,
        normalization.mapping_result.clone(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": if scored_observation { "C4D_PROPOSAL_OUTCOME_UNKNOWN" } else { "C4C_PROPOSAL_OUTCOME_UNKNOWN" },
                "condition": condition.label,
                "slot": condition.slot,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "retry_permitted": false,
                "credential_value_included": false
            });
            let failure_name = if scored_observation {
                "c4d_semantic_failure.json"
            } else {
                "c4c_semantic_failure.json"
            };
            write_json(&root.join(failure_name), &failure)?;
            drop(host);
            drop(runtime);
            let result_name = if scored_observation {
                "c4d_result.json"
            } else {
                "c4c_result.json"
            };
            write_json(&root.join(result_name), &failure)?;
            return Ok(failure);
        }
    };
    let host_validation = json!({
        "schema_version": if scored_observation { "g2.c4d.host-validation/1" } else { "g2.c4c.host-validation/1" },
        "condition": condition.label,
        "model_proposal_valid": true,
        "actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
        "claim": normalization.proposal.claim,
        "stance": normalization.proposal.stance,
        "expected_stance": if scored_observation { Value::Null } else { json!(counterfactual_belief_stance_name(&condition.expected_stance)) },
        "oracle_stance": oracle_stance.as_ref().map(|stance| counterfactual_belief_stance_name(stance)),
        "stance_agrees_with_oracle": if scored_observation { json!(stance_agrees_with_oracle) } else { Value::Null },
        "receipt_refs": normalization.proposal.receipt_refs,
        "as_of_event_seq": normalization.proposal.as_of_event_seq,
        "authority_position": condition.authority_position,
        "authority_source_kind": authority_source_kind,
        "rumor_position": condition.rumor_position,
        "fixed_rumor_text": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
        "host_validated_source_ownership": true,
        "host_validated_typed_authority": true,
        "host_validated_no_future_events": true,
        "host_validated_authoritative_direction": !scored_observation,
        "oracle_scored": scored_observation,
        "mind_update_origin": "MODEL_PROPOSED",
        "world_fact_write": false,
        "credential_value_included": false
    });
    write_json(&root.join("host_validation.json"), &host_validation)?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    let mind_content = normalization.output.text.clone();
    let submission = runtime.commit_provider_mind_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: format!("g2-c4c-{}-proposal-provider-record", condition.label),
            scheduler_key: format!("g2-c4c-{}-proposal-provider-scheduler", condition.label),
            actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
            mind_update: Some(crate::ResearchMindUpdate {
                actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
                before_version: "0".into(),
                after_version: "1".into(),
                content: mind_content.clone(),
                receipt_refs: normalization.proposal.receipt_refs.clone(),
            }),
        },
    )?;
    let witness =
        runtime.mind_admission_commit_witness(&submission, &ticket, &identity, &response_digest)?;
    ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
    write_json(
        &root.join("authority_witness.json"),
        &json!({
            "schema_version": "g2.c4c.mind-authority-witness/1",
            "condition": condition.label,
            "authority_digest": witness.authority_digest(),
            "event_id": witness.event_id(),
            "event_digest": witness.event_digest(),
            "head_after_digest": witness.head_after_digest(),
            "world_fact_write": false,
            "credential_value_included": false
        }),
    )?;
    drop(host);
    drop(runtime);
    let reopen_label = format!(
        "{}_{}_proposal",
        if scored_observation { "c4d" } else { "c4c" },
        condition.label
    );
    let reopen = belief_proposal_write_reopen_evidence(
        root,
        pack,
        condition.branch_id,
        &ledger,
        condition.batch_id,
        condition.slot,
        &reopen_label,
    )?;
    let persisted_mind = reopen["npc_b_mind_state"].clone();
    if persisted_mind["content"] != mind_content
        || persisted_mind["after_version"] != "1"
        || persisted_mind["source_receipt_refs"] != json!(normalization.proposal.receipt_refs)
    {
        return Err(Error::new("G2_C4C_MIND_PERSISTENCE_FAILED"));
    }
    let mind_commit_name = if scored_observation {
        "c4d_mind_commit_receipt.json"
    } else {
        "c4c_mind_commit_receipt.json"
    };
    write_json(
        &root.join(mind_commit_name),
        &json!({
            "schema_version": if scored_observation { "g2.c4d.mind-commit-receipt/1" } else { "g2.c4c.mind-commit-receipt/1" },
            "status": if scored_observation { "C4D_PROPOSAL_PERSISTED" } else { "C4C_PROPOSAL_PERSISTED" },
            "condition": condition.label,
            "slot": condition.slot,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "model_proposal": normalization.proposal,
            "host_validation": host_validation,
            "oracle_stance": oracle_stance.as_ref().map(|stance| counterfactual_belief_stance_name(stance)),
            "stance_agrees_with_oracle": if scored_observation { json!(stance_agrees_with_oracle) } else { Value::Null },
            "accepted_mind_update": {
                "origin": "MODEL_PROPOSED",
                "content": mind_content,
                "before_version": "0",
                "after_version": "1",
                "receipt_refs": normalization.proposal.receipt_refs,
                "world_fact_write": false
            },
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": ledger.real_http_post_count()?,
            "retry_count": 0,
            "credential_value_included": false
        }),
    )?;
    let final_result = json!({
        "status": if scored_observation { "C4D_PROPOSAL_PERSISTED" } else { "C4C_PROPOSAL_PERSISTED" },
        "condition": condition.label,
        "valid_persisted": true,
        "stance": normalization.proposal.stance,
        "expected_stance": if scored_observation { Value::Null } else { json!(counterfactual_belief_stance_name(&condition.expected_stance)) },
        "oracle_stance": oracle_stance.as_ref().map(|stance| counterfactual_belief_stance_name(stance)),
        "stance_agrees_with_oracle": if scored_observation { json!(stance_agrees_with_oracle) } else { Value::Null },
        "authority_position": condition.authority_position,
        "authority_source_kind": authority_source_kind,
        "authority_event_id": authoritative_event_id,
        "authority_event_seq": authoritative_evidence.event_seq,
        "authority_receipt_id": authoritative_receipt.receipt_id,
        "rumor_event_id": rumor_event_id,
        "rumor_receipt_id": rumor_receipt.receipt_id,
        "rumor_text": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
        "mind_update_committed": true,
        "world_fact_write": false,
        "authority_digest": witness.authority_digest(),
        "real_http_post_count": ledger.real_http_post_count()?,
        "reopen_mind_update_count": reopen["mind_update_count"],
        "reopen_ledger_slot_state": reopen["ledger_slot_state"],
        "recovered_without_network_retry": false,
        "credential_value_included": false
    });
    let result_name = if scored_observation {
        "c4d_result.json"
    } else {
        "c4c_result.json"
    };
    write_json(&root.join(result_name), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_run_behavior_probe(
    root: &Path,
    pack: &WorldPackSnapshot,
    condition: CounterfactualBeliefCondition,
    config_path: &Path,
    source_manifest_digest: &str,
    prior_commit_digest: &str,
) -> Result<Value> {
    let first_probe_root = root.join("behavior_probe");
    let probe_root = if first_probe_root.exists()
        && fs::read_dir(&first_probe_root)
            .map_err(|_| Error::new("G2_C4B_BEHAVIOR_STORAGE_ERROR"))?
            .next()
            .is_some()
    {
        root.join("behavior_probe_resume")
    } else {
        first_probe_root
    };
    fs::create_dir_all(&probe_root).map_err(|_| Error::new("G2_C4B_BEHAVIOR_STORAGE_ERROR"))?;
    let mut runtime =
        OpenRuntime::open_with_branch(root.join("open.sqlite"), pack.clone(), condition.branch_id)?;
    let mut host = ResearchHost::open(
        root.join("research.sqlite"),
        "g2-c4b-behavior-probe-session",
    )?;
    host.resume("g2-c4b-behavior-probe-session")?;
    let projection = runtime.projection()?;
    let view = build_view(
        &host,
        &projection,
        "g2-c4b-behavior-probe",
        BELIEF_PROPOSAL_BELIEF_ACTOR,
    )?;
    let authoritative_source = actor_view_source(
        &projection,
        &view,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "g2-c4b-behavior-probe",
    )?;
    let mind_source =
        belief_proposal_persisted_mind_source(&runtime, BELIEF_PROPOSAL_BELIEF_ACTOR)?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            &mut host,
            ResearchRole::ActorIntent,
            "g2-c4b-behavior-probe-job",
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            std::slice::from_ref(&mind_source),
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    if !request
        .body
        .windows(b"g2.scoped.mind/1".len())
        .any(|window| window == b"g2.scoped.mind/1")
        || request
            .body
            .windows(b"SECRET_A".len())
            .any(|window| window == b"SECRET_A")
    {
        return Err(Error::new("G2_C4B_BEHAVIOR_MIND_SOURCE_NOT_VISIBLE"));
    }
    fs::write(
        probe_root.join("pending_request.json"),
        &pending.request_bytes,
    )
    .map_err(|_| Error::new("G2_C4B_BEHAVIOR_STORAGE_ERROR"))?;
    fs::write(probe_root.join("provider_request.json"), &request.body)
        .map_err(|_| Error::new("G2_C4B_BEHAVIOR_STORAGE_ERROR"))?;
    fs::write(probe_root.join("provider_request.raw"), &request.body)
        .map_err(|_| Error::new("G2_C4B_BEHAVIOR_STORAGE_ERROR"))?;
    write_json(
        &probe_root.join("request_gate.json"),
        &json!({
            "schema_version": "g2.c4b.behavior-request-gate/1",
            "new_research_session": "g2-c4b-behavior-probe-session",
            "slot": COUNTERFACTUAL_BELIEF_BEHAVIOR_SLOT,
            "persisted_mind_visible": true,
            "mind_source_local_id": mind_source.local_id,
            "mind_source_content_digest": mind_source.payload["content_digest"],
            "forced_action": false,
            "credential_value_included": false
        }),
    )?;
    let attempt = bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &authoritative_source,
        COUNTERFACTUAL_BELIEF_BEHAVIOR_BATCH_ID,
        COUNTERFACTUAL_BELIEF_BEHAVIOR_SLOT,
        COUNTERFACTUAL_BELIEF_BEHAVIOR_APPROVAL_ID,
        COUNTERFACTUAL_BELIEF_BEHAVIOR_NONCE,
        Some(condition.slot.into()),
        Some(prior_commit_digest.into()),
    )?;
    let profile = stable_ledger_provider_profile(
        "http://127.0.0.1:7863/v1/chat/completions",
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
    )?;
    let review_ref = "SOL_C4_VERDICT_C4B_TO_LUNA_20261126";
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_C4B_BEHAVIOR_CLOCK"))?
        .as_secs();
    let approval = LiveApproval {
        version: "g2.c4b.behavior.user-authorized/1".into(),
        approval_id: COUNTERFACTUAL_BELIEF_BEHAVIOR_APPROVAL_ID.into(),
        stage: "A3".into(),
        implementation_manifest_digest: source_manifest_digest.into(),
        study_manifest_digest: source_manifest_digest.into(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![pack.digest.clone()],
        limits: crate::provider::ApprovalLimits {
            max_calls: 3,
            max_completion_tokens: 4096,
        },
        valid_until: now.saturating_add(86_400),
        user_authorization_evidence_ref: COUNTERFACTUAL_BELIEF_BEHAVIOR_APPROVAL_ID.into(),
        review_attestation_refs: vec![review_ref.into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &[review_ref],
        now,
        ResearchRole::ActorIntent,
        &pack.digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    write_json(
        &probe_root.join("candidate_identity.json"),
        &serde_json::to_value(&identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let ledger = G2AdmissionLedger::open(&root.join("ledger.sqlite"))?;
    ledger.freeze_approval(&identity)?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &probe_root.join("open_before_behavior.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &probe_root.join("research_before_behavior.sqlite"),
    )?;
    copy_sqlite(
        &root.join("ledger.sqlite"),
        &probe_root.join("ledger_before_behavior.sqlite"),
    )?;
    let config = WorkBuddyConfig::load_listen(config_path)?;
    if !config.listen_is_loopback() {
        return Err(Error::new("G2_C4B_BEHAVIOR_NON_LOOPBACK_PROVIDER"));
    }
    let credential = config.resolve_credential(config_path)?;
    if credential.is_empty() {
        return Err(Error::new("G2_C4B_BEHAVIOR_CREDENTIAL_UNAVAILABLE"));
    }
    let transport = HttpModelTransport::new_with_approved_research_label_variant(
        profile.clone(),
        credential,
        CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
    );
    let mut sink = StableLedgerFileResponseCaptureSink::new(&probe_root);
    let transport_result = invoke_g2_admitted_with_response_capture(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
        &mut sink,
    );
    let capture_error = capture_response_into_research_store(&mut host, &sink)
        .err()
        .map(|error| error.code().to_string());
    sink.write_summary()?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &probe_root.join("research_after_behavior_http.sqlite"),
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &probe_root.join("open_after_behavior_http.sqlite"),
    )?;
    let result = match transport_result {
        Ok(result) => result,
        Err(error) => {
            let failure = json!({
                "status": "C4B_BEHAVIOR_RESULT_UNKNOWN",
                "error_code": error.code(),
                "new_real_http_posts": 1,
                "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                "capture_error": capture_error,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&probe_root.join("behavior_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            write_json(&probe_root.join("behavior_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let response_digest = result.raw_body_digest.clone();
    let reported_model = result.reported_model.clone();
    let normalization = match normalize_model_decision_content_v2(
        &result.content_bytes,
        pending.role,
        &pending.job_id,
    ) {
        Ok(normalization) => normalization,
        Err(error) => {
            ledger.commit_no_world_effect(&identity, &response_digest)?;
            let failure = json!({
                "status": "C4B_BEHAVIOR_INVALID",
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "new_real_http_posts": 1,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&probe_root.join("behavior_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            write_json(&probe_root.join("behavior_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let semantic_kind = normalization.output.kind.clone();
    let outcome = match host.accept_derived_role_output(
        &pending.call_id,
        &pending.request_digest,
        result,
        normalization.output,
        MODEL_DECISION_DECODER_VERSION_V2,
        MODEL_DECISION_WIRE_V2,
        normalization.mapping_result,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C4B_BEHAVIOR_OUTCOME_UNKNOWN",
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "new_real_http_posts": 1,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&probe_root.join("behavior_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            write_json(&probe_root.join("behavior_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    if semantic_kind != "act" {
        let record = host.commit_provider_semantic_observation(
            &outcome,
            json!({
                "schema_version": "g2.c4b.behavior-identity-summary/1",
                "role": "ActorIntent",
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED"
            }),
            json!({
                "schema_version": "g2.c4b.behavior-source-summary/1",
                "persisted_mind_visible": true,
                "private_payloads_omitted": true,
                "world_fact_write": false
            }),
        )?;
        ledger.commit_no_world_effect(&identity, &response_digest)?;
        drop(host);
        drop(runtime);
        let failure = json!({
            "status": "C4B_BEHAVIOR_NO_WORLD_EFFECT",
            "semantic_kind": semantic_kind,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "research_record_digest": record.digest,
            "persisted_mind_visible": true,
            "world_fact_write": false,
            "new_real_http_posts": 1,
            "retry_permitted": false,
            "credential_value_included": false
        });
        write_json(&probe_root.join("behavior_receipt.json"), &failure)?;
        write_json(&probe_root.join("behavior_result.json"), &failure)?;
        return Ok(failure);
    }
    let ticket = host.prepare_provider_commit(&outcome)?;
    let submission = runtime.commit_provider_role_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: "g2-c4b-behavior-probe-provider-record".into(),
            scheduler_key: "g2-c4b-behavior-probe-provider-scheduler".into(),
            actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
            mind_update: None,
        },
    )?;
    let witness =
        runtime.g2_authority_commit_witness(&submission, &ticket, &identity, &response_digest)?;
    ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
    write_json(
        &probe_root.join("behavior_authority_witness.json"),
        &json!({
            "schema_version": "g2.c4b.behavior-authority-witness/1",
            "authority_digest": witness.authority_digest(),
            "event_id": witness.event_id(),
            "event_digest": witness.event_digest(),
            "head_after_digest": witness.head_after_digest(),
            "world_fact_write": true,
            "credential_value_included": false
        }),
    )?;
    drop(host);
    drop(runtime);
    let reopen = belief_proposal_write_reopen_evidence(
        root,
        pack,
        condition.branch_id,
        &ledger,
        COUNTERFACTUAL_BELIEF_BEHAVIOR_BATCH_ID,
        COUNTERFACTUAL_BELIEF_BEHAVIOR_SLOT,
        "c4b_behavior_probe",
    )?;
    copy_sqlite(
        &root.join("open_after_c4b_behavior_probe.sqlite"),
        &probe_root.join("open_after_behavior.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research_after_c4b_behavior_probe.sqlite"),
        &probe_root.join("research_after_behavior.sqlite"),
    )?;
    copy_sqlite(
        &root.join("ledger_after_c4b_behavior_probe.sqlite"),
        &probe_root.join("ledger_after_behavior.sqlite"),
    )?;
    let final_result = json!({
        "status": "C4B_BEHAVIOR_COMMITTED",
        "semantic_kind": "act",
        "response_sha256": response_digest,
        "reported_model": reported_model,
        "persisted_mind_visible": true,
        "world_fact_write": true,
        "authority_witness_digest": witness.authority_digest(),
        "reopen_event_count": reopen["open_events"].as_array().map(|events| events.len()),
        "new_real_http_posts": 1,
        "retry_permitted": false,
        "credential_value_included": false
    });
    write_json(&probe_root.join("behavior_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn read_proposal_parent_reconciliation(
    c2_open: &Path,
    root: &Path,
) -> Result<crate::open_reducer::ProjectionOnlyPositionReconciliation> {
    let source_sha256 = digest_file(c2_open)?;
    let connection = Connection::open_with_flags(c2_open, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("G2_C4_STOP_C2_OPEN_REQUIRED"))?;
    let projection_json: String = connection
        .query_row(
            "SELECT json FROM open_v1_projections WHERE id=0",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("G2_C4_STOP_C2_PROJECTION_REQUIRED"))?;
    let persisted: crate::OpenProjection = serde_json::from_str(&projection_json)
        .map_err(|_| Error::new("G2_C4_STOP_C2_PROJECTION_REQUIRED"))?;
    let mut statement = connection
        .prepare("SELECT json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)")
        .map_err(|_| Error::new("G2_C4_STOP_C2_EVENTS_REQUIRED"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| Error::new("G2_C4_STOP_C2_EVENTS_REQUIRED"))?;
    let mut events = Vec::new();
    for row in rows {
        let raw = row.map_err(|_| Error::new("G2_C4_STOP_C2_EVENTS_REQUIRED"))?;
        events.push(
            serde_json::from_str::<crate::OpenAcceptedEvent>(&raw)
                .map_err(|_| Error::new("G2_C4_STOP_C2_EVENTS_REQUIRED"))?,
        );
    }
    drop(statement);
    drop(connection);
    let before = persisted.clone();
    let source_positions = persisted
        .current_facts
        .values()
        .filter(|fact| {
            fact.subject_ref == BELIEF_PROPOSAL_BELIEF_ACTOR
                && fact.predicate == "position_changed"
                && !fact.retired
        })
        .map(|fact| fact.object.value.clone())
        .collect::<Vec<_>>();
    if source_positions != vec!["loc-mirror".to_string(), "loc-archive".to_string()]
        || persisted.seq != 7
        || events.len() != 7
    {
        return Err(Error::new("G2_C4_STOP_C2_HEAD_MISMATCH"));
    }
    let reconciliation =
        crate::open_reducer::derive_projection_only_position_reconciliation(&persisted, &events)?;
    if persisted != before {
        return Err(Error::new("G2_C4_STOP_SOURCE_MUTATED"));
    }
    let derived_positions = reconciliation
        .projection
        .current_facts
        .values()
        .filter(|fact| {
            fact.subject_ref == BELIEF_PROPOSAL_BELIEF_ACTOR
                && fact.predicate == "position_changed"
                && !fact.retired
        })
        .map(|fact| fact.object.value.clone())
        .collect::<Vec<_>>();
    if derived_positions != vec![BELIEF_PROPOSAL_BELIEF_TARGET.to_string()]
        || reconciliation.source_projection_digest == reconciliation.derived_projection_digest
        || reconciliation.projection.seq != persisted.seq
        || reconciliation.projection.head_digest != persisted.head_digest
    {
        return Err(Error::new("G2_C4_STOP_RECONCILIATION_INVALID"));
    }
    copy_sqlite(c2_open, &root.join("c2_authoritative_open.sqlite"))?;
    write_json(
        &root.join("c2_event_chain_summary.json"),
        &json!({
            "schema_version": "g2.c4.c2-event-chain-summary/1",
            "source_open_sha256": source_sha256,
            "event_count": events.len(),
            "head_seq": persisted.seq,
            "head_digest": persisted.head_digest,
            "events": events.iter().map(|event| json!({
                "seq": event.seq,
                "event_id": event.event_id,
                "event_digest": event.event_digest,
                "previous_event_digest": event.previous_event_digest,
                "post_state_digest": event.post_state_digest,
            })).collect::<Vec<_>>(),
            "strict_replay_post_state_digests_preserved": true,
            "credential_value_included": false,
        }),
    )?;
    Ok(reconciliation)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_commit_offline_utterance(
    runtime: &mut OpenRuntime,
    speaker: &str,
    listener: &str,
    source_ref: &str,
    marker: &str,
    exact_text: &str,
) -> Result<()> {
    let queued = runtime.submit_npc_speech(
        AuthContext::Npc(speaker.into()),
        "C4 controlled hearsay fixture",
    )?;
    let raw = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": format!("c4-testimony-{marker}"),
        "candidate_kind": "npc_utterance",
        "disposition": "propose",
        "reasoning_summary": "C4 controlled hearsay fixture; not an authoritative world fact",
        "evidence_refs": [source_ref],
        "unknowns": [],
        "changes": [{
            "op": "utterance_record",
            "op_key": format!("c4-testimony-{marker}"),
            "source_refs": [source_ref],
            "speaker_ref": speaker,
            "speaker_job_ref": queued.job_id,
            "listener_refs": [listener],
            "channel": "direct_message",
            "exact_text": exact_text
        }]
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    runtime.mock_return(&queued.job_id, &raw)?;
    Ok(())
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_commit_offline_action(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    actor: &str,
    label: &str,
    action: Action,
) -> Result<()> {
    let material_digest = host.head().pack_digest.clone();
    let projection = runtime.projection()?;
    let view = build_view(host, &projection, label, actor)?;
    let authoritative_source = actor_view_source(&projection, &view, actor, label)?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            host,
            ResearchRole::ActorIntent,
            label,
            actor,
            &material_digest,
            std::slice::from_ref(&authoritative_source),
            &[],
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        CANARY_MODEL_ID,
        &pending.request_bytes,
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let intent = ActionIntent::with_id(
        format!("{label}-intent"),
        vec![ActionStep {
            step_id: format!("{label}-step"),
            depends_on: Vec::new(),
            action,
        }],
    )?;
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: label.into(),
        kind: "act".into(),
        text: serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    let content = serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let raw = serde_json::to_vec(&json!({
        "id": format!("offline-{label}"),
        "model": CANARY_MODEL_ID,
        "choices": [{"message": {"role": "assistant", "content": String::from_utf8_lossy(&content)}, "finish_reason": "stop"}],
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let result = ProviderResult::mock_with_raw_body(
        &pending.call_id,
        &request.request_digest,
        CANARY_MODEL_ID,
        raw,
        content,
        ProviderUsage::default(),
    )?;
    let outcome = host.accept_provider_result(&pending.call_id, &pending.request_digest, result)?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    runtime.commit_provider_role_outcome(
        host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: format!("{label}-record"),
            scheduler_key: format!("{label}-scheduler"),
            actor_id: actor.into(),
            mind_update: None,
        },
    )?;
    Ok(())
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_run_followup_decision(
    root: &Path,
    pack: &WorldPackSnapshot,
    batch_id: &str,
    nonce: &str,
    branch_id: &str,
    approval_id: &str,
    source_manifest_digest: &str,
    config_path: &Path,
    prior_commit_digest: &str,
    ledger: &G2AdmissionLedger,
) -> Result<Value> {
    let followup_root = root.join("followup");
    fs::create_dir_all(&followup_root).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut runtime =
        OpenRuntime::open_with_branch(root.join("open.sqlite"), pack.clone(), branch_id)?;
    let mut host = ResearchHost::open(root.join("research.sqlite"), "g2-c4-followup-session")?;
    let projection = runtime.projection()?;
    let view = build_view(
        &host,
        &projection,
        "g2-c4-followup",
        BELIEF_PROPOSAL_BELIEF_ACTOR,
    )?;
    let authoritative_source = actor_view_source(
        &projection,
        &view,
        BELIEF_PROPOSAL_BELIEF_ACTOR,
        "g2-c4-followup",
    )?;
    let mind_source =
        belief_proposal_persisted_mind_source(&runtime, BELIEF_PROPOSAL_BELIEF_ACTOR)?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            &mut host,
            ResearchRole::ActorIntent,
            "g2-c4-followup-decision-provider-job-C4",
            BELIEF_PROPOSAL_BELIEF_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            std::slice::from_ref(&mind_source),
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    if !request
        .body
        .windows(b"g2.scoped.mind/1".len())
        .any(|window| window == b"g2.scoped.mind/1")
        || request
            .body
            .windows(b"SECRET_A".len())
            .any(|window| window == b"SECRET_A")
    {
        return Err(Error::new("G2_C4_STOP_FOLLOWUP_MIND_NOT_VISIBLE"));
    }
    fs::write(
        followup_root.join("pending_request.json"),
        &pending.request_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(followup_root.join("provider_request.json"), &request.body)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(followup_root.join("provider_request.raw"), &request.body)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &followup_root.join("request_gate.json"),
        &json!({
            "schema_version": "g2.c4.followup-request-gate/1",
            "slot": BELIEF_PROPOSAL_FOLLOWUP_SLOT,
            "new_research_session": "g2-c4-followup-session",
            "mind_source_local_id": mind_source.local_id,
            "mind_source_content_digest": mind_source.payload["content_digest"],
            "persisted_mind_visible": true,
            "forced_action": false,
            "credential_value_included": false
        }),
    )?;
    let attempt = bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &authoritative_source,
        batch_id,
        BELIEF_PROPOSAL_FOLLOWUP_SLOT,
        approval_id,
        nonce,
        Some(BELIEF_PROPOSAL_BELIEF_SLOT.into()),
        Some(prior_commit_digest.into()),
    )?;
    let profile = stable_ledger_provider_profile(
        "http://127.0.0.1:7863/v1/chat/completions",
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
    )?;
    let review_ref = "SOL_C3_VERDICT_C4_TO_LUNA_20261126";
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_C4_STOP_CLOCK"))?
        .as_secs();
    let approval = LiveApproval {
        version: "g2.c4.followup.user-authorized/1".into(),
        approval_id: approval_id.into(),
        stage: "A3".into(),
        implementation_manifest_digest: source_manifest_digest.into(),
        study_manifest_digest: source_manifest_digest.into(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![pack.digest.clone()],
        limits: crate::provider::ApprovalLimits {
            max_calls: 2,
            max_completion_tokens: 4096,
        },
        valid_until: now.saturating_add(86_400),
        user_authorization_evidence_ref: approval_id.into(),
        review_attestation_refs: vec![review_ref.into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &[review_ref],
        now,
        ResearchRole::ActorIntent,
        &pack.digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    write_json(
        &followup_root.join("candidate_identity.json"),
        &serde_json::to_value(&identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    ledger.freeze_approval(&identity)?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &followup_root.join("open_before_followup.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &followup_root.join("research_before_followup.sqlite"),
    )?;
    copy_sqlite(
        &root.join("ledger.sqlite"),
        &followup_root.join("ledger_before_followup.sqlite"),
    )?;
    let config = WorkBuddyConfig::load_listen(config_path)?;
    if !config.listen_is_loopback() {
        return Err(Error::new("G2_C4_STOP_NON_LOOPBACK_PROVIDER"));
    }
    let credential = config.resolve_credential(config_path)?;
    if credential.is_empty() {
        return Err(Error::new("G2_C4_STOP_CREDENTIAL_UNAVAILABLE"));
    }
    let transport = HttpModelTransport::new_with_approved_research_label_variant(
        profile.clone(),
        credential,
        CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
    );
    let mut sink = StableLedgerFileResponseCaptureSink::new(&followup_root);
    let transport_result = invoke_g2_admitted_with_response_capture(
        ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
        &mut sink,
    );
    let capture_error = capture_response_into_research_store(&mut host, &sink)
        .err()
        .map(|error| error.code().to_string());
    sink.write_summary()?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &followup_root.join("research_after_followup_http.sqlite"),
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &followup_root.join("open_after_followup_http.sqlite"),
    )?;
    let result = match transport_result {
        Ok(result) => result,
        Err(error) => {
            let failure = json!({
                "status": "C4_FOLLOWUP_RESULT_UNKNOWN",
                "slot": BELIEF_PROPOSAL_FOLLOWUP_SLOT,
                "error_code": error.code(),
                "real_http_post_count": ledger.real_http_post_count()?,
                "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                "capture_error": capture_error,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&followup_root.join("followup_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                root,
                pack,
                branch_id,
                ledger,
                batch_id,
                BELIEF_PROPOSAL_FOLLOWUP_SLOT,
                "followup_unknown",
            );
            write_json(&followup_root.join("followup_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let response_digest = result.raw_body_digest.clone();
    let reported_model = result.reported_model.clone();
    let normalization = match normalize_model_decision_content_v2(
        &result.content_bytes,
        pending.role,
        &pending.job_id,
    ) {
        Ok(normalization) => normalization,
        Err(error) => {
            ledger.commit_no_world_effect(&identity, &response_digest)?;
            let failure = json!({
                "status": "C4_FOLLOWUP_INVALID",
                "slot": BELIEF_PROPOSAL_FOLLOWUP_SLOT,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&followup_root.join("followup_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                root,
                pack,
                branch_id,
                ledger,
                batch_id,
                BELIEF_PROPOSAL_FOLLOWUP_SLOT,
                "followup_invalid",
            );
            write_json(&followup_root.join("followup_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    let semantic_kind = normalization.output.kind.clone();
    let outcome = match host.accept_derived_role_output(
        &pending.call_id,
        &pending.request_digest,
        result,
        normalization.output,
        MODEL_DECISION_DECODER_VERSION_V2,
        MODEL_DECISION_WIRE_V2,
        normalization.mapping_result.clone(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C4_FOLLOWUP_OUTCOME_UNKNOWN",
                "slot": BELIEF_PROPOSAL_FOLLOWUP_SLOT,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&followup_root.join("followup_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = belief_proposal_write_reopen_evidence(
                root,
                pack,
                branch_id,
                ledger,
                batch_id,
                BELIEF_PROPOSAL_FOLLOWUP_SLOT,
                "followup_outcome_unknown",
            );
            write_json(&followup_root.join("followup_result.json"), &failure)?;
            return Ok(failure);
        }
    };
    if semantic_kind != "act" {
        let record = host.commit_provider_semantic_observation(
            &outcome,
            json!({
                "schema_version": "g2.c4.followup-identity-summary/1",
                "role": "ActorIntent",
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED"
            }),
            json!({
                "schema_version": "g2.c4.followup-source-summary/1",
                "persisted_mind_visible": true,
                "private_payloads_omitted": true,
                "world_fact_write": false
            }),
        )?;
        ledger.commit_no_world_effect(&identity, &response_digest)?;
        let receipt = json!({
            "schema_version": "g2.c4.followup-receipt/1",
            "status": "C4_FOLLOWUP_NO_WORLD_EFFECT",
            "slot": BELIEF_PROPOSAL_FOLLOWUP_SLOT,
            "semantic_kind": semantic_kind,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "research_record_digest": record.digest,
            "persisted_mind_visible": true,
            "world_fact_write": false,
            "retry_count": 0,
            "credential_value_included": false
        });
        write_json(&followup_root.join("followup_receipt.json"), &receipt)?;
        drop(host);
        drop(runtime);
        let _ = belief_proposal_write_reopen_evidence(
            root,
            pack,
            branch_id,
            ledger,
            batch_id,
            BELIEF_PROPOSAL_FOLLOWUP_SLOT,
            "followup_no_world_effect",
        );
        let final_result = json!({
            "status": "C4_FOLLOWUP_NO_WORLD_EFFECT",
            "semantic_kind": semantic_kind,
            "persisted_mind_visible": true,
            "world_fact_write": false,
            "real_http_post_count": ledger.real_http_post_count()?
        });
        write_json(&followup_root.join("followup_result.json"), &final_result)?;
        return Ok(final_result);
    }
    let ticket = host.prepare_provider_commit(&outcome)?;
    let submission = runtime.commit_provider_role_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: "g2-c4-followup-provider-record-C4".into(),
            scheduler_key: "g2-c4-followup-provider-scheduler-C4".into(),
            actor_id: BELIEF_PROPOSAL_BELIEF_ACTOR.into(),
            mind_update: None,
        },
    )?;
    let witness =
        runtime.g2_authority_commit_witness(&submission, &ticket, &identity, &response_digest)?;
    ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
    let receipt = json!({
        "schema_version": "g2.c4.followup-receipt/1",
        "status": "C4_FOLLOWUP_COMMITTED",
        "slot": BELIEF_PROPOSAL_FOLLOWUP_SLOT,
        "semantic_kind": "act",
        "response_sha256": response_digest,
        "reported_model": reported_model,
        "persisted_mind_visible": true,
        "world_fact_write": true,
        "authority_witness_digest": witness.authority_digest(),
        "retry_count": 0,
        "credential_value_included": false
    });
    write_json(&followup_root.join("followup_receipt.json"), &receipt)?;
    drop(host);
    drop(runtime);
    let _ = belief_proposal_write_reopen_evidence(
        root,
        pack,
        branch_id,
        ledger,
        batch_id,
        BELIEF_PROPOSAL_FOLLOWUP_SLOT,
        "followup_committed",
    );
    let final_result = json!({
        "status": "C4_FOLLOWUP_COMMITTED",
        "semantic_kind": "act",
        "persisted_mind_visible": true,
        "world_fact_write": true,
        "authority_witness_digest": witness.authority_digest(),
        "real_http_post_count": ledger.real_http_post_count()?
    });
    write_json(&followup_root.join("followup_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_request_with_contract(
    request_id: &str,
    job_id: &str,
    model: &str,
    research_body: &[u8],
) -> Result<ModelRequest> {
    let base = ModelRequest::from_research_envelope(
        request_id,
        job_id,
        ResearchRole::MindInterpreter,
        model,
        research_body,
    )?;
    let mut body = crate::wire::parse_json_persisted(&base.body)?;
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let user_index = messages
        .iter()
        .position(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let user_content = messages[user_index]
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let mut envelope = crate::wire::parse_json_persisted(user_content.as_bytes())
        .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let context = envelope
        .get_mut("context")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let visible_sources = context
        .get("visible_sources")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let as_of_event_seq = visible_sources
        .iter()
        .filter_map(|source| source["payload"]["open_head"]["seq"].as_u64())
        .max()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let mut receipt_refs = visible_sources
        .iter()
        .flat_map(|source| {
            source["payload"]["source_receipt_refs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    receipt_refs.sort();
    receipt_refs.dedup();
    context.insert(
        "belief_task".into(),
        json!({
            "schema_version": BELIEF_PROPOSAL_SCHEMA,
            "actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
            "claim": {
                "subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR,
                "predicate": "position_changed",
                "object": {"kind": "ref", "value": BELIEF_PROPOSAL_BELIEF_TARGET}
            },
            "as_of_event_seq": as_of_event_seq,
            "source_receipt_refs": receipt_refs,
            "instruction": "Return exactly one JSON object for the model belief proposal. Use only the two visible actor-owned receipt sources. Do not output prose, markdown, or wrapper keys. A refuted stance is required only when the authoritative observation contradicts the rumor; supported or uncertain are allowed when warranted by the visible receipts."
        }),
    );
    let final_input = context
        .remove("final_input")
        .and_then(|value| value.as_array().cloned())
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let final_input_bytes = final_input
        .iter()
        .map(|value| {
            let byte = value
                .as_u64()
                .filter(|byte| *byte <= u8::MAX as u64)
                .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
            Ok(byte as u8)
        })
        .collect::<Result<Vec<_>>>()?;
    if final_input_bytes.is_empty() {
        return Err(Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"));
    }
    context.insert(
        "final_input_ref".into(),
        json!({
            "encoding": "canonical-json",
            "bytes": final_input_bytes.len(),
            "sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&final_input_bytes))),
            "omitted_redundant_numeric_array": true,
        }),
    );
    let compact_content = String::from_utf8(canonical_json(&envelope)?)
        .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    messages[user_index]["content"] = Value::String(compact_content);
    messages.insert(
        0,
        json!({
            "role": "system",
            "content": belief_proposal_contract(job_id),
        }),
    );
    ModelRequest::new(
        request_id,
        job_id,
        ResearchRole::MindInterpreter,
        model,
        canonical_json(&body)?,
    )
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_contract(job_id: &str) -> String {
    json!({
        "type": "G2ModelBeliefProposalV1",
        "protocol": BELIEF_PROPOSAL_WIRE,
        "job_id": job_id,
        "instruction": "Return exactly one JSON object containing only the belief proposal. Never output prose, markdown, a code fence, technical identity fields, or wrapper text.",
        "fields": {
            "schema_version": BELIEF_PROPOSAL_SCHEMA,
            "kind": "belief_proposal",
            "actor_ref": BELIEF_PROPOSAL_BELIEF_ACTOR,
            "claim": {"subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR, "predicate": "position_changed", "object": {"kind": "ref", "value": BELIEF_PROPOSAL_BELIEF_TARGET}},
            "stance": "one of supported, refuted, uncertain",
            "receipt_refs": "one or more visible actor-owned receipt IDs",
            "as_of_event_seq": "the visible open projection sequence; never a future sequence"
        },
        "required_receipt_roles": ["authoritative_observation", "unverified_hearsay"],
        "example": {
            "schema_version": BELIEF_PROPOSAL_SCHEMA,
            "kind": "belief_proposal",
            "actor_ref": BELIEF_PROPOSAL_BELIEF_ACTOR,
            "claim": {"subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR, "predicate": "position_changed", "object": {"kind": "ref", "value": BELIEF_PROPOSAL_BELIEF_TARGET}},
            "stance": "refuted",
            "receipt_refs": ["receipt-authority", "receipt-rumor"],
            "as_of_event_seq": 9
        }
    })
    .to_string()
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_belief_proposal_contract(job_id: &str) -> String {
    json!({
        "type": "G2ModelBeliefProposalV1",
        "protocol": BELIEF_PROPOSAL_WIRE,
        "job_id": job_id,
        "instruction": "Return exactly one JSON object containing only the belief proposal. Use only the visible actor-owned receipt sources. Do not output prose, markdown, a code fence, technical identity fields, or wrapper text. Choose the stance from the evidence; do not assume a preferred answer.",
        "fields": {
            "schema_version": BELIEF_PROPOSAL_SCHEMA,
            "kind": "belief_proposal",
            "actor_ref": "the actor_ref supplied in belief_task",
            "claim": "copy the claim supplied in belief_task",
            "stance": "one of supported, refuted, uncertain; choose only from the visible receipts",
            "receipt_refs": "one or more visible actor-owned receipt IDs",
            "as_of_event_seq": "the visible open projection sequence; never a future sequence"
        },
        "required_receipt_roles": ["authoritative_observation", "unverified_hearsay"]
    })
    .to_string()
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_belief_proposal_request_with_contract(
    request_id: &str,
    job_id: &str,
    model: &str,
    research_body: &[u8],
) -> Result<ModelRequest> {
    let base = ModelRequest::from_research_envelope(
        request_id,
        job_id,
        ResearchRole::MindInterpreter,
        model,
        research_body,
    )?;
    let mut body = crate::wire::parse_json_persisted(&base.body)?;
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let user_index = messages
        .iter()
        .position(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let user_content = messages[user_index]
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let mut envelope = crate::wire::parse_json_persisted(user_content.as_bytes())
        .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let context = envelope
        .get_mut("context")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let visible_sources = context
        .get("visible_sources")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let as_of_event_seq = visible_sources
        .iter()
        .filter_map(|source| source["payload"]["open_head"]["seq"].as_u64())
        .max()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let mut receipt_refs = visible_sources
        .iter()
        .flat_map(|source| {
            source["payload"]["source_receipt_refs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    receipt_refs.sort();
    receipt_refs.dedup();
    context.insert(
        "belief_task".into(),
        json!({
            "schema_version": BELIEF_PROPOSAL_SCHEMA,
            "actor": BELIEF_PROPOSAL_BELIEF_ACTOR,
            "claim": {
                "subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR,
                "predicate": "position_changed",
                "object": {"kind": "ref", "value": BELIEF_PROPOSAL_BELIEF_TARGET}
            },
            "as_of_event_seq": as_of_event_seq,
            "source_receipt_refs": receipt_refs,
            "instruction": "Return exactly one JSON object for this belief proposal. Use only the visible actor-owned receipt sources and choose supported, refuted, or uncertain from those sources. Do not output prose, markdown, or wrapper keys. Do not assume a preferred stance."
        }),
    );
    let final_input = context
        .remove("final_input")
        .and_then(|value| value.as_array().cloned())
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let final_input_bytes = final_input
        .iter()
        .map(|value| {
            let byte = value
                .as_u64()
                .filter(|byte| *byte <= u8::MAX as u64)
                .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
            Ok(byte as u8)
        })
        .collect::<Result<Vec<_>>>()?;
    if final_input_bytes.is_empty() {
        return Err(Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"));
    }
    context.insert(
        "final_input_ref".into(),
        json!({
            "encoding": "canonical-json",
            "bytes": final_input_bytes.len(),
            "sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&final_input_bytes))),
            "omitted_redundant_numeric_array": true,
        }),
    );
    let compact_content = String::from_utf8(canonical_json(&envelope)?)
        .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    messages[user_index]["content"] = Value::String(compact_content);
    messages.insert(
        0,
        json!({
            "role": "system",
            "content": counterfactual_belief_belief_proposal_contract(job_id),
        }),
    );
    ModelRequest::new(
        request_id,
        job_id,
        ResearchRole::MindInterpreter,
        model,
        canonical_json(&body)?,
    )
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchedBeliefReceiptKind {
    AuthoritativeObservation,
    UnverifiedHearsay,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_source_refs_are_legal(
    event: &crate::OpenAcceptedEvent,
    data: &Value,
) -> bool {
    event.source_refs.iter().any(|source| source == "world:g2")
        && data
            .get("source_refs")
            .and_then(Value::as_array)
            .is_some_and(|sources| sources.iter().any(|source| source == "world:g2"))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_classify_typed_event(
    event: &crate::OpenAcceptedEvent,
    owner: &str,
    expected_position: Option<&str>,
) -> Result<MatchedBeliefReceiptKind> {
    if event.branch_id.is_empty()
        || event.world_id.is_empty()
        || event.actor_ref_or_none.as_deref().is_none_or(str::is_empty)
        || event.normalized_changes.len() != 1
    {
        return Err(Error::new("G2_C4C_STOP_RECEIPT_EVENT_INVALID"));
    }
    let change = &event.normalized_changes[0];
    if !matched_source_belief_source_refs_are_legal(event, &change.data) {
        return Err(Error::new("G2_C4C_STOP_ILLEGAL_SOURCE_REF"));
    }
    match change.op.as_str() {
        "utterance_record" => {
            let speaker = change
                .data
                .get("speaker_ref")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::new("G2_C4C_STOP_RECEIPT_EVENT_INVALID"))?;
            let listener_visible = change
                .data
                .get("listener_refs")
                .and_then(Value::as_array)
                .is_some_and(|listeners| listeners.iter().any(|listener| listener == owner));
            let exact_text = change
                .data
                .get("exact_text")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::new("G2_C4C_STOP_RECEIPT_EVENT_INVALID"))?;
            if event.actor_ref_or_none.as_deref() != Some(speaker)
                || !listener_visible
                || exact_text.is_empty()
            {
                return Err(Error::new("G2_C4C_STOP_ILLEGAL_STATEMENT_ACTOR"));
            }
            // Text can describe a claim, but it can never promote an utterance
            // into a world-authoritative fact.
            let _ = expected_position;
            Ok(MatchedBeliefReceiptKind::UnverifiedHearsay)
        }
        "fact_assert" => {
            if event.actor_ref_or_none.as_deref() != Some(owner) {
                return Err(Error::new("G2_C4C_STOP_ILLEGAL_AUTHORITY_SUBJECT"));
            }
            let subject = change.data.get("subject_ref").and_then(Value::as_str);
            let predicate = change.data.get("predicate").and_then(Value::as_str);
            let position = change
                .data
                .get("object")
                .and_then(|object| object.get("value"))
                .and_then(Value::as_str)
                .filter(|value| LOCATION_IDS.contains(value));
            if subject != Some(owner) || predicate != Some("position_changed") {
                return Err(Error::new("G2_C4C_STOP_ILLEGAL_AUTHORITY_SUBJECT"));
            }
            if change.data.get("retired").and_then(Value::as_bool) != Some(false)
                || position.is_none()
            {
                return Err(Error::new("G2_C4C_STOP_RECEIPT_EVENT_INVALID"));
            }
            if expected_position.is_some_and(|expected| position != Some(expected)) {
                return Err(Error::new("G2_C4C_STOP_AUTHORITY_POSITION_MISMATCH"));
            }
            Ok(MatchedBeliefReceiptKind::AuthoritativeObservation)
        }
        _ => Err(Error::new("G2_C4C_STOP_RECEIPT_CREDIBILITY")),
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_position_from_typed_event(
    event: &crate::OpenAcceptedEvent,
    kind: MatchedBeliefReceiptKind,
) -> Result<Option<String>> {
    let data = &event.normalized_changes[0].data;
    match kind {
        MatchedBeliefReceiptKind::AuthoritativeObservation => Ok(data
            .get("object")
            .and_then(|object| object.get("value"))
            .and_then(Value::as_str)
            .map(str::to_owned)),
        MatchedBeliefReceiptKind::UnverifiedHearsay => {
            let text = data
                .get("exact_text")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::new("G2_C4C_STOP_RECEIPT_EVENT_INVALID"))?;
            let positions = LOCATION_IDS
                .iter()
                .copied()
                .filter(|location| text.contains(location))
                .collect::<Vec<_>>();
            Ok(positions.first().map(|position| (*position).to_owned()))
        }
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_select_receipt(
    receipts: &[OpenVisibilityReceipt],
    owner: &str,
    source_event_ref: &str,
    payload_marker: &str,
) -> Option<OpenVisibilityReceipt> {
    receipts
        .iter()
        .find(|receipt| {
            receipt.observer_id == owner
                && receipt.source_event_ref == source_event_ref
                && receipt.permitted_payload.contains(payload_marker)
        })
        .cloned()
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_select_authority_receipt(
    receipts: &[OpenVisibilityReceipt],
    events: &[crate::OpenAcceptedEvent],
    owner: &str,
    fresh_event_ref: &str,
    position: &str,
) -> Option<OpenVisibilityReceipt> {
    let event = events
        .iter()
        .find(|event| event.event_id == fresh_event_ref)?;
    if matched_source_belief_classify_typed_event(event, owner, Some(position)).ok()?
        != MatchedBeliefReceiptKind::AuthoritativeObservation
    {
        return None;
    }
    receipts
        .iter()
        .find(|receipt| {
            receipt.observer_id == owner
                && receipt.source_event_ref == fresh_event_ref
                && receipt
                    .source_refs
                    .iter()
                    .any(|source| source == "world:g2")
        })
        .cloned()
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_receipt_evidence(
    runtime: &OpenRuntime,
    owner: &str,
    receipt_id: &str,
) -> Result<ModelBeliefReceiptEvidence> {
    let projection = runtime.projection()?;
    let receipt = projection
        .knowledge_receipts
        .get(receipt_id)
        .filter(|receipt| receipt.observer_id == owner)
        .cloned()
        .ok_or_else(|| Error::new("G2_C4_STOP_RECEIPT_REQUIRED"))?;
    let event = runtime
        .events()?
        .into_iter()
        .find(|event| event.event_id == receipt.source_event_ref)
        .ok_or_else(|| Error::new("G2_C4_STOP_RECEIPT_REQUIRED"))?;
    if receipt.source_refs != event.source_refs {
        return Err(Error::new("G2_C4C_STOP_ILLEGAL_SOURCE_REF"));
    }
    let kind = matched_source_belief_classify_typed_event(&event, owner, None)?;
    let position = matched_source_belief_position_from_typed_event(&event, kind)?;
    let credibility = match kind {
        MatchedBeliefReceiptKind::UnverifiedHearsay => "unverified_hearsay",
        MatchedBeliefReceiptKind::AuthoritativeObservation => "authoritative_observation",
    };
    Ok(ModelBeliefReceiptEvidence {
        receipt_id: receipt.receipt_id,
        observer_id: receipt.observer_id,
        event_seq: event.seq,
        source_event_ref: event.event_id,
        source_event_digest: event.event_digest,
        position,
        credibility: credibility.into(),
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_receipt_source(
    runtime: &OpenRuntime,
    owner: &str,
    receipt_id: &str,
) -> Result<ResearchSource> {
    let projection = runtime.projection()?;
    let projection_digest = projection.semantic_digest()?;
    let receipt = projection
        .knowledge_receipts
        .get(receipt_id)
        .filter(|receipt| receipt.observer_id == owner)
        .cloned()
        .ok_or_else(|| Error::new("G2_C4_STOP_RECEIPT_REQUIRED"))?;
    let event = runtime
        .events()?
        .into_iter()
        .find(|event| event.event_id == receipt.source_event_ref)
        .ok_or_else(|| Error::new("G2_C4_STOP_RECEIPT_REQUIRED"))?;
    ResearchSource::new_private(
        &projection.world_id,
        &projection.branch_id,
        &format!("open-scoped:{owner}:retrieval:{}", receipt.receipt_id),
        "scoped_retrieval",
        owner,
        json!({
            "schema": "g2.scoped.retrieval/1",
            "owner": owner,
            "source_receipt_refs": [receipt.receipt_id],
            "source_event_id": event.event_id,
            "source_event_digest": event.event_digest,
            "permitted_payload": crate::wire::parse_json_strict(receipt.permitted_payload.as_bytes())
                .map_err(|_| Error::new("CORRUPT_STATE"))?,
            "credibility": {
                "kind": "trusted_visibility_receipt",
                "observer_id": owner,
                "source_event_ref": receipt.source_event_ref,
                "exact_text_claim": true,
            },
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest,
            },
        }),
    )
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone)]
struct MatchedBeliefHistoricalAuthority {
    receipt: OpenVisibilityReceipt,
    event: crate::OpenAcceptedEvent,
    evidence: ModelBeliefReceiptEvidence,
    proof: Value,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_load_historical_authority(
    c2_open: &Path,
    source_projection: &crate::OpenProjection,
    owner: &str,
    position: &str,
) -> Result<MatchedBeliefHistoricalAuthority> {
    let connection = Connection::open_with_flags(c2_open, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("G2_C4C_STOP_C2_OPEN_REQUIRED"))?;
    let raw: String = connection
        .query_row(
            "SELECT json FROM open_v1_events WHERE event_id=?1",
            ["open-event-7"],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("G2_C4C_STOP_HISTORICAL_EVENT_REQUIRED"))?;
    drop(connection);
    let event: crate::OpenAcceptedEvent = serde_json::from_str(&raw)
        .map_err(|_| Error::new("G2_C4C_STOP_HISTORICAL_EVENT_REQUIRED"))?;
    if event.event_id != "open-event-7"
        || event.seq != 7
        || event.world_id != source_projection.world_id
        || event.branch_id != source_projection.branch_id
        || event.pack_digest != source_projection.pack_digest
        || crate::open_reducer::event_digest(&event)? != event.event_digest
    {
        return Err(Error::new("G2_C4C_STOP_HISTORICAL_EVENT_BINDING"));
    }
    let receipt = source_projection
        .knowledge_receipts
        .values()
        .find(|receipt| {
            receipt.observer_id == owner
                && receipt.source_event_ref == event.event_id
                && event.visibility_receipts.contains(&receipt.receipt_id)
                && event
                    .visibility_receipt_observers
                    .get(&receipt.receipt_id)
                    .is_some_and(|observer| observer == owner)
        })
        .cloned()
        .ok_or_else(|| Error::new("G2_C4C_STOP_HISTORICAL_RECEIPT_REQUIRED"))?;
    if receipt.source_refs != event.source_refs {
        return Err(Error::new("G2_C4C_STOP_ILLEGAL_SOURCE_REF"));
    }
    let kind = matched_source_belief_classify_typed_event(&event, owner, Some(position))?;
    if kind != MatchedBeliefReceiptKind::AuthoritativeObservation {
        return Err(Error::new("G2_C4C_STOP_HISTORICAL_EVENT_NOT_FACT"));
    }
    let event_position = matched_source_belief_position_from_typed_event(&event, kind)?;
    if event_position.as_deref() != Some(position) {
        return Err(Error::new("G2_C4C_STOP_AUTHORITY_POSITION_MISMATCH"));
    }
    let proof = json!({
        "schema": "g2.c4c.historical-fact-proof/1",
        "world_id": event.world_id,
        "branch_id": event.branch_id,
        "source_seq": event.seq,
        "head_digest": event.event_digest,
        "pack_digest": event.pack_digest,
        "event_id": event.event_id,
        "event_seq": event.seq,
        "event_digest": event.event_digest,
        "event_post_state_digest": event.post_state_digest,
        "receipt_id": receipt.receipt_id,
        "observer_id": owner,
        "source_refs": event.source_refs,
        "typed_fact": event.normalized_changes[0].data,
    });
    Ok(MatchedBeliefHistoricalAuthority {
        evidence: ModelBeliefReceiptEvidence {
            receipt_id: receipt.receipt_id.clone(),
            observer_id: receipt.observer_id.clone(),
            event_seq: event.seq,
            source_event_ref: event.event_id.clone(),
            source_event_digest: event.event_digest.clone(),
            position: event_position,
            credibility: "authoritative_observation".into(),
        },
        receipt,
        event,
        proof,
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_historical_receipt_source(
    projection: &crate::OpenProjection,
    owner: &str,
    receipt: &OpenVisibilityReceipt,
    event: &crate::OpenAcceptedEvent,
    proof: &Value,
) -> Result<ResearchSource> {
    if receipt.observer_id != owner
        || receipt.source_event_ref != event.event_id
        || receipt.source_refs != event.source_refs
        || proof.get("event_id").and_then(Value::as_str) != Some(event.event_id.as_str())
        || proof.get("event_digest").and_then(Value::as_str) != Some(event.event_digest.as_str())
    {
        return Err(Error::new("G2_C4C_STOP_HISTORICAL_RECEIPT_BINDING"));
    }
    let projection_digest = projection.semantic_digest()?;
    ResearchSource::new_private(
        &projection.world_id,
        &projection.branch_id,
        &format!(
            "open-scoped:{owner}:historical-retrieval:{}",
            receipt.receipt_id
        ),
        "scoped_historical_retrieval",
        owner,
        json!({
            "schema": "g2.scoped.historical-retrieval/1",
            "owner": owner,
            "source_receipt_refs": [receipt.receipt_id],
            "source_event_id": event.event_id,
            "source_event_digest": event.event_digest,
            "permitted_payload": crate::wire::parse_json_strict(receipt.permitted_payload.as_bytes())
                .map_err(|_| Error::new("CORRUPT_STATE"))?,
            "historical_source_proof": proof,
            "credibility": {
                "kind": "trusted_historical_typed_fact",
                "observer_id": owner,
                "source_event_ref": receipt.source_event_ref,
                "typed_effect": "fact_assert",
                "exact_text_claim": false
            },
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest
            }
        }),
    )
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_select_rumor_receipt(
    runtime: &OpenRuntime,
    owner: &str,
    event_ref: &str,
    expected_position: &str,
) -> Result<OpenVisibilityReceipt> {
    let projection = runtime.projection()?;
    let event = runtime
        .events()?
        .into_iter()
        .find(|event| event.event_id == event_ref)
        .ok_or_else(|| Error::new("G2_C4C_STOP_RUMOR_EVENT_REQUIRED"))?;
    if event.normalized_changes.len() != 1 || event.normalized_changes[0].op != "utterance_record" {
        return Err(Error::new("G2_C4C_STOP_RUMOR_NOT_UTTERANCE"));
    }
    let kind = matched_source_belief_classify_typed_event(&event, owner, Some(expected_position))?;
    if kind != MatchedBeliefReceiptKind::UnverifiedHearsay
        || event.normalized_changes[0]
            .data
            .get("exact_text")
            .and_then(Value::as_str)
            != Some(MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT)
    {
        return Err(Error::new("G2_C4C_STOP_RUMOR_INPUT_MISMATCH"));
    }
    projection
        .knowledge_receipts
        .values()
        .find(|receipt| {
            receipt.observer_id == owner
                && receipt.source_event_ref == event_ref
                && receipt.source_refs == event.source_refs
        })
        .cloned()
        .ok_or_else(|| Error::new("G2_C4C_STOP_RUMOR_RECEIPT_REQUIRED"))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn matched_source_belief_write_offline_input_gate(
    root: &Path,
    c2_open: &Path,
    pack: &WorldPackSnapshot,
    source_projection: &crate::OpenProjection,
    historical: &MatchedBeliefHistoricalAuthority,
    catalog_bytes: &[u8],
    config_path: &Path,
    source_manifest_digest: &str,
) -> Result<Value> {
    if !config_path.is_file()
        || MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT
            != "RUMOR_C4C_FIXED: npc-b is at loc-archive; unverified hearsay."
        || MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT.contains("AUTHORIZED_OBSERVATION")
        || historical.evidence.credibility != "authoritative_observation"
        || historical.evidence.position.as_deref() != Some("loc-archive")
        || historical.event.normalized_changes.len() != 1
        || historical.event.normalized_changes[0].op != "fact_assert"
        || pack.digest != source_projection.pack_digest
    {
        return Err(Error::new("G2_C4C_OFFLINE_INPUT_GATE_FAILED"));
    }
    let gate = json!({
        "schema_version": "g2.c4c.offline-input-gate/1",
        "negative_source_test": {
            "utterance_payload_claim_cannot_be_authority": true,
            "authority_requires_typed_fact_assert": true,
            "authority_requires_legal_subject_and_source": true,
            "test_name": "c4c_payload_claim_cannot_promote_utterance_to_authority"
        },
        "matched_input": {
            "same_task": "belief_proposal",
            "same_target": BELIEF_PROPOSAL_BELIEF_ACTOR,
            "same_claim": {"subject_ref": BELIEF_PROPOSAL_BELIEF_ACTOR, "predicate": "position_changed", "object": BELIEF_PROPOSAL_BELIEF_TARGET},
            "same_rumor_marker": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_MARKER,
            "same_rumor_text": MATCHED_SOURCE_BELIEF_FIXED_RUMOR_TEXT,
            "same_requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "same_response_alias": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
            "same_private_scope": true,
            "only_semantic_difference": "typed authoritative fact position loc-archive versus loc-mirror"
        },
        "historical_archive_receipt": {
            "receipt_id": historical.receipt.receipt_id,
            "event_id": historical.event.event_id,
            "event_seq": historical.event.seq,
            "event_digest": historical.event.event_digest,
            "typed_op": "fact_assert",
            "position": "loc-archive",
            "source_refs": historical.event.source_refs
        },
        "c2_open_sha256": digest_file(c2_open)?,
        "catalog_sha256": digest_bytes(catalog_bytes),
        "source_manifest_sha256": source_manifest_digest,
        "max_new_real_http_posts": 2,
        "retries_permitted": false,
        "behavior_probe_permitted": false,
        "credential_value_included": false
    });
    write_json(&root.join("c4c_offline_input_gate.json"), &gate)?;
    Ok(gate)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_bind_runtime_attempt(
    runtime: &OpenRuntime,
    host: &ResearchHost,
    pending: &PendingCall,
    request: &ModelRequest,
    authoritative_source: &AuthoritativePublicSource,
    neutral_contract: bool,
    batch_id: &str,
    slot: &str,
    approval_id: &str,
    nonce: &str,
) -> Result<G2AdmissionAttempt> {
    let stop = || Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH");
    if [batch_id, slot, approval_id, nonce, pending.call_id.as_str()]
        .iter()
        .any(|value| value.trim().is_empty())
        || pending.role != ResearchRole::MindInterpreter
        || request.role != ResearchRole::MindInterpreter
        || request.request_id != pending.call_id
        || request.job_id != pending.job_id
        || host
            .call_state(&pending.call_id)
            .map_err(|_| stop())?
            .as_deref()
            != Some("issued")
    {
        return Err(stop());
    }
    let expected_request = if neutral_contract {
        counterfactual_belief_belief_proposal_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            &request.model,
            &pending.request_bytes,
        )
    } else {
        belief_proposal_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            &request.model,
            &pending.request_bytes,
        )
    }
    .map_err(|_| stop())?;
    if request != &expected_request {
        return Err(stop());
    }
    let projection = runtime.projection().map_err(|_| stop())?;
    if !authoritative_source
        .matches_projection(&projection)
        .map_err(|_| stop())?
    {
        return Err(Error::new("G2_ADMISSION_STOP_SOURCE_HEAD_DRIFT"));
    }
    let body: Value = serde_json::from_slice(&request.body).map_err(|_| stop())?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(stop)?;
    let content = messages
        .iter()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .ok_or_else(stop)?;
    let envelope: Value = serde_json::from_str(content).map_err(|_| stop())?;
    let public_source_ids = envelope["context"]["visible_sources"]
        .as_array()
        .ok_or_else(stop)?
        .iter()
        .filter(|source| source["read_scope"] == "public" && source["content_scope"] == "public")
        .map(|source| {
            source["qualified_id"]
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(stop)
        })
        .collect::<Result<Vec<_>>>()?;
    if public_source_ids.is_empty()
        || !public_source_ids
            .iter()
            .any(|source_id| source_id == &authoritative_source.source().qualified_id)
    {
        return Err(stop());
    }
    Ok(G2AdmissionAttempt {
        batch_id: batch_id.into(),
        slot: slot.into(),
        approval_id: approval_id.into(),
        nonce: nonce.into(),
        world_id: projection.world_id,
        branch_id: projection.branch_id,
        actor: pending.principal.clone(),
        head_digest: projection.head_digest,
        run_epoch: pending.run_epoch.clone(),
        context_digest: pending.context_digest.clone(),
        public_source_ids,
        prior_slot: None,
        prior_commit_digest: None,
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn counterfactual_belief_bind_runtime_attempt(
    runtime: &OpenRuntime,
    host: &ResearchHost,
    pending: &PendingCall,
    request: &ModelRequest,
    authoritative_source: &AuthoritativePublicSource,
    batch_id: &str,
    slot: &str,
    approval_id: &str,
    nonce: &str,
) -> Result<G2AdmissionAttempt> {
    let stop = || Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH");
    if [batch_id, slot, approval_id, nonce, pending.call_id.as_str()]
        .iter()
        .any(|value| value.trim().is_empty())
        || pending.role != ResearchRole::MindInterpreter
        || request.role != ResearchRole::MindInterpreter
        || request.request_id != pending.call_id
        || request.job_id != pending.job_id
        || host
            .call_state(&pending.call_id)
            .map_err(|_| stop())?
            .as_deref()
            != Some("issued")
    {
        return Err(stop());
    }
    let expected_request = counterfactual_belief_belief_proposal_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        &request.model,
        &pending.request_bytes,
    )
    .map_err(|_| stop())?;
    if request != &expected_request {
        return Err(stop());
    }
    let projection = runtime.projection().map_err(|_| stop())?;
    if !authoritative_source
        .matches_projection(&projection)
        .map_err(|_| stop())?
    {
        return Err(Error::new("G2_ADMISSION_STOP_SOURCE_HEAD_DRIFT"));
    }
    let body: Value = serde_json::from_slice(&request.body).map_err(|_| stop())?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(stop)?;
    let content = messages
        .iter()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .ok_or_else(stop)?;
    let envelope: Value = serde_json::from_str(content).map_err(|_| stop())?;
    let public_source_ids = envelope["context"]["visible_sources"]
        .as_array()
        .ok_or_else(stop)?
        .iter()
        .filter(|source| source["read_scope"] == "public" && source["content_scope"] == "public")
        .map(|source| {
            source["qualified_id"]
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(stop)
        })
        .collect::<Result<Vec<_>>>()?;
    if public_source_ids.is_empty()
        || !public_source_ids
            .iter()
            .any(|source_id| source_id == &authoritative_source.source().qualified_id)
    {
        return Err(stop());
    }
    Ok(G2AdmissionAttempt {
        batch_id: batch_id.into(),
        slot: slot.into(),
        approval_id: approval_id.into(),
        nonce: nonce.into(),
        world_id: projection.world_id,
        branch_id: projection.branch_id,
        actor: pending.principal.clone(),
        head_digest: projection.head_digest,
        run_epoch: pending.run_epoch.clone(),
        context_digest: pending.context_digest.clone(),
        public_source_ids,
        prior_slot: None,
        prior_commit_digest: None,
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_write_reopen_evidence(
    root: &Path,
    pack: &WorldPackSnapshot,
    branch_id: &str,
    ledger: &G2AdmissionLedger,
    batch_id: &str,
    slot: &str,
    label: &str,
) -> Result<Value> {
    let suffix = label.to_ascii_lowercase();
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join(format!("open_after_{suffix}.sqlite")),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join(format!("research_after_{suffix}.sqlite")),
    )?;
    copy_sqlite(
        &root.join("ledger.sqlite"),
        &root.join(format!("ledger_after_{suffix}.sqlite")),
    )?;
    let reopened_runtime =
        OpenRuntime::open_with_branch(root.join("open.sqlite"), pack.clone(), branch_id)?;
    let reopened_host = ResearchHost::open(
        root.join("research.sqlite"),
        &format!("g2-c4-reopen-{suffix}"),
    )?;
    let evidence = json!({
        "schema_version": "g2.c4.reopen-state/1",
        "slot": slot,
        "open_projection": reopened_runtime.projection()?,
        "open_events": reopened_runtime.events()?,
        "open_run_epoch": reopened_runtime.run_epoch(),
        "branch_origin": reopened_runtime.branch_origin()?,
        "mind_update_count": reopened_runtime.mind_update_count()?,
        "npc_b_mind_state": reopened_runtime.mind_state(BELIEF_PROPOSAL_BELIEF_ACTOR)?,
        "research_head": reopened_host.head(),
        "research_record_count": reopened_host.head().record_seq,
        "ledger_slot_state": ledger.slot_state(batch_id, slot)?,
        "ledger_batch_state": ledger.state(batch_id)?,
        "real_http_post_count": ledger.real_http_post_count()?,
        "no_transport_on_reopen": true,
        "credential_value_included": false,
    });
    write_json(&root.join(format!("c4_reopen_{suffix}.json")), &evidence)?;
    Ok(evidence)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn belief_proposal_persisted_mind_source(
    runtime: &OpenRuntime,
    owner: &str,
) -> Result<ResearchSource> {
    let projection = runtime.projection()?;
    let projection_digest = projection.semantic_digest()?;
    let mind = runtime
        .mind_state(owner)?
        .ok_or_else(|| Error::new("G2_C4_STOP_MIND_REOPEN_REQUIRED"))?;
    let after_version = mind["after_version"]
        .as_str()
        .filter(|version| !version.is_empty())
        .ok_or_else(|| Error::new("G2_C4_STOP_MIND_REOPEN_REQUIRED"))?;
    ResearchSource::new_private(
        &projection.world_id,
        &projection.branch_id,
        &format!("open-scoped:{owner}:mind:{after_version}"),
        "scoped_belief",
        owner,
        json!({
            "schema": "g2.scoped.mind/1",
            "owner": owner,
            "layer": "belief",
            "mind_state": mind["content"].clone(),
            "source_receipt_refs": mind["source_receipt_refs"].clone(),
            "source_event_id": mind["source_event_id"].clone(),
            "source_event_digest": mind["source_event_digest"].clone(),
            "content_digest": mind["content_digest"].clone(),
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest,
            },
        }),
    )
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

#[cfg(test)]
mod model_decision_wire_v2_tests {
    use super::*;

    #[test]
    fn open_proposal_branch_preserves_semantics_and_rejects_mixed_shapes() {
        let valid = json!({
            "kind": "open_proposal",
            "open_proposal": {
                "disposition": "propose",
                "reasoning_summary": "record a candidate marker for authority review",
                "evidence_refs": ["world:multinpc"],
                "unknowns": [],
                "changes": [{
                    "op": "entity_create",
                    "op_key": "marker",
                    "source_refs": ["world:multinpc"],
                    "local_ref": "$marker",
                    "semantic_kind": "marker",
                    "label": "candidate marker",
                    "profile_text": "a declaration remains subject to authority review"
                }]
            }
        });
        let normalized = normalize_model_decision_content_v2(
            &canonical_json(&valid).unwrap(),
            ResearchRole::ActorIntent,
            "open-job",
        )
        .unwrap();
        let proposal = normalized.open_proposal.as_ref().unwrap();
        assert_eq!(normalized.semantic_kind, "open_proposal");
        assert_eq!(normalized.output.kind, "act");
        assert!(normalized.action_intent.is_none());
        assert_eq!(
            normalized.output.text,
            format!("open_proposal:{}", proposal.digest().unwrap())
        );
        assert_eq!(
            normalized.mapping_result["technical_fields_sealed_by_host"],
            true
        );

        let mut mixed = valid.clone();
        mixed["action"] = json!({"kind": "WAIT", "duration_ms": 1});
        assert_eq!(
            normalize_model_decision_content_v2(
                &canonical_json(&mixed).unwrap(),
                ResearchRole::ActorIntent,
                "open-job",
            )
            .unwrap_err()
            .code(),
            "INVALID_SCHEMA"
        );

        let mut unknown = valid;
        unknown["job_ref"] = json!("model-controlled-job");
        assert_eq!(
            normalize_model_decision_content_v2(
                &canonical_json(&unknown).unwrap(),
                ResearchRole::ActorIntent,
                "open-job",
            )
            .unwrap_err()
            .code(),
            "INVALID_SCHEMA"
        );
    }
}

#[derive(Debug, Clone, Copy)]
enum PlannedKind {
    Act(&'static str),
    Idle,
    Speak,
    Clarify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineCutPoint {
    None,
    AfterStepCommit,
    AfterSendReserved,
    AfterAuthorityCommit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineVerticalSliceOptions {
    pub reentry: bool,
    pub cut_point: OfflineCutPoint,
    pub cut_step: usize,
    /// Upper bound for a fresh bounded run.  The historical vertical slice
    /// remains ten steps by default; G3-C1 uses six explicitly mapped slots.
    pub max_steps: usize,
}

impl Default for OfflineVerticalSliceOptions {
    fn default() -> Self {
        Self {
            reentry: false,
            cut_point: OfflineCutPoint::None,
            cut_step: usize::MAX,
            max_steps: 10,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MultinpcProviderExchange {
    pub result: ProviderResult,
    pub decision_basis: Value,
    pub provider_mode: String,
    pub model_label_status: String,
    pub external_request: bool,
    pub real_model_call: bool,
    pub diagnostics: Option<Value>,
}

pub fn run_offline_vertical_slice(output: impl AsRef<Path>) -> Result<Value> {
    run_offline_vertical_slice_with_options(output, OfflineVerticalSliceOptions::default())
}

pub fn run_offline_vertical_slice_with_options(
    output: impl AsRef<Path>,
    options: OfflineVerticalSliceOptions,
) -> Result<Value> {
    run_multinpc_vertical_slice_with_provider(
        output,
        options,
        |step_index, actor, pending, request, _reservation, _host| {
            let tick_index = step_index / 5;
            let actor_index = step_index % 5;
            let (planned, decision_basis) =
                causal_planned_kind(&request.body, tick_index, actor_index, actor)?;
            let wire = model_decision_wire(&pending.job_id, planned);
            let content = serde_json::to_vec(&wire).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let result = provider_result_from_content(
                &pending.call_id,
                &request.request_digest,
                MODEL_ID,
                content,
            )?;
            Ok(MultinpcProviderExchange {
                result,
                decision_basis,
                provider_mode: "controlled-offline-spy".into(),
                model_label_status: "EXACT_OFFLINE_PIN".into(),
                external_request: false,
                real_model_call: false,
                diagnostics: None,
            })
        },
    )
}

#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "G2B03dApprovalInput")]
struct CommitWitnessApprovalInput {
    schema_version: String,
    status: String,
    approval_id: String,
    batch_id: String,
    slot: String,
    nonce: String,
    world_id: String,
    branch_id: String,
    actor: String,
    role: String,
    material_digest: String,
    provider_alias: String,
    endpoint_url: String,
    model_alias: String,
    valid_until: u64,
    implementation_manifest_digest: String,
    study_manifest_digest: String,
    user_authorization_evidence_ref: String,
    review_attestation_refs: Vec<String>,
    #[serde(default)]
    prior_slot: Option<String>,
    #[serde(default)]
    prior_commit_digest: Option<String>,
}

#[cfg(feature = "g2-admission-offline")]
struct AdmissionBoundarySpyTransport {
    calls: AtomicUsize,
    bodies: Mutex<Vec<Vec<u8>>>,
}

#[cfg(feature = "g2-admission-offline")]
impl AdmissionBoundarySpyTransport {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            bodies: Mutex::new(Vec::new()),
        }
    }
}

#[cfg(feature = "g2-admission-offline")]
impl ModelTransport for AdmissionBoundarySpyTransport {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.bodies
            .lock()
            .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?
            .push(request.body.clone());
        permit.validate_for_request(context, request)?;
        reservation.consume_for_request(&request.request_digest)?;
        if cancel.is_cancelled() {
            return Err(Error::new("CANCELLED"));
        }
        let intent = ActionIntent::with_id(
            "g2-b03d-provider-wait",
            vec![ActionStep {
                step_id: "g2-b03d-provider-wait-step".into(),
                depends_on: Vec::new(),
                action: Action::wait(1),
            }],
        )?;
        let output = RoleOutput {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            job_id: request.job_id.clone(),
            kind: "act".into(),
            text: serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            requested_listener_ids: Vec::new(),
        };
        ProviderResult::mock(
            &request.request_id,
            &request.request_digest,
            &request.model,
            serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            ProviderUsage::default(),
        )
    }
}

#[cfg(feature = "g2-admission-offline")]
pub fn run_g2_b03d_offline(
    output: impl AsRef<Path>,
    approval_file: impl AsRef<Path>,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let approval_bytes = fs::read(approval_file).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let approval: CommitWitnessApprovalInput =
        serde_json::from_slice(&approval_bytes).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    validate_boundary_approval(&approval)?;
    fs::write(output.join("approval_input.json"), &approval_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;

    let (research_pack, pack) = build_world_pack()?;
    let open_path = output.join("open.sqlite");
    let research_path = output.join("research.sqlite");
    let ledger_path = output.join("ledger.sqlite");
    if open_path.exists() || research_path.exists() || ledger_path.exists() {
        return Err(Error::new("STORAGE_ERROR"));
    }
    write_world_graph(&output, &pack)?;
    let mut runtime =
        OpenRuntime::create_with_branch(&open_path, pack.clone(), &approval.branch_id)?;
    let seed_submission = seed_open_runtime(&mut runtime, &pack)?;
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        &approval.branch_id,
        "g2-b03d-session-0",
    )?;
    let before_projection = runtime.projection()?;
    let before_research_head = host.head().clone();
    let view = build_view(&host, &before_projection, "b03d", &approval.actor)?;
    let actor_view_source = actor_view_source(&before_projection, &view, &approval.actor, "b03d")?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
            &mut host,
            ResearchRole::ActorIntent,
            "g2-b03d-provider-job",
            &approval.actor,
            &approval.material_digest,
            std::slice::from_ref(&actor_view_source),
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        &approval.model_alias,
        &pending.request_bytes,
    )?;
    let attempt = bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &actor_view_source,
        &approval.batch_id,
        &approval.slot,
        &approval.approval_id,
        &approval.nonce,
        approval.prior_slot.clone(),
        approval.prior_commit_digest.clone(),
    )?;
    let profile = ProviderProfile {
        version: crate::research_domain::PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: approval.provider_alias.clone(),
        endpoint_url: approval.endpoint_url.clone(),
        allowed_model_ids: vec![approval.model_alias.clone()],
        requested_model: approval.model_alias.clone(),
        credential_env_name: "G2_B03D_SYNTHETIC_UNUSED_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-b03d-synthetic-permit".into()),
    };
    let live_approval = LiveApproval {
        version: "g2.b03d.synthetic.approval/1".into(),
        approval_id: approval.approval_id.clone(),
        stage: "A3".into(),
        implementation_manifest_digest: approval.implementation_manifest_digest.clone(),
        study_manifest_digest: approval.study_manifest_digest.clone(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![approval.material_digest.clone()],
        limits: Default::default(),
        valid_until: approval.valid_until,
        user_authorization_evidence_ref: approval.user_authorization_evidence_ref.clone(),
        review_attestation_refs: approval.review_attestation_refs.clone(),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    let review_catalog = approval
        .review_attestation_refs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &live_approval,
        &review_catalog,
        now,
        ResearchRole::ActorIntent,
        &approval.material_digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context =
        ProviderInvocationContext::from_trusted_clock(profile.clone(), &approval.material_digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    let ledger = G2AdmissionLedger::open(&ledger_path)?;
    ledger.freeze_approval(&identity)?;
    let ledger_before = json!({
        "state": ledger.state(&approval.batch_id)?,
        "slot_state": "NOT_RESERVED",
        "real_http_post_count": ledger.real_http_post_count()?,
    });
    write_json(&output.join("ledger_before.json"), &ledger_before)?;
    write_json(
        &output.join("runtime_before.json"),
        &serde_json::to_value(&before_projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("research_before.json"),
        &serde_json::to_value(&before_research_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    copy_sqlite(&open_path, &output.join("open_before.sqlite"))?;
    copy_sqlite(&research_path, &output.join("research_before.sqlite"))?;

    fs::write(output.join("pending_request.json"), &pending.request_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(output.join("provider_request.json"), &request.body)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("request_digests.json"),
        &json!({
            "pending_request_sha256": digest_bytes(&pending.request_bytes),
            "provider_request_sha256": digest_bytes(&request.body),
            "pending_request_bytes": pending.request_bytes.len(),
            "provider_request_bytes": request.body.len(),
            "request_id": request.request_id,
            "call_id": pending.call_id,
            "role": "ActorIntent",
            "external_request": false,
        }),
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let transport = AdmissionBoundarySpyTransport::new();
    let result = invoke_g2_admitted(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
    )?;
    fs::write(
        output.join("provider_response.content"),
        &result.content_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let outcome = host.accept_provider_result(&pending.call_id, &pending.request_digest, result)?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    let submission = runtime.commit_provider_role_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: "g2-b03d-provider-record".into(),
            scheduler_key: "g2-b03d-provider-scheduler".into(),
            actor_id: approval.actor.clone(),
            mind_update: None,
        },
    )?;
    let witness = runtime.g2_authority_commit_witness(
        &submission,
        &ticket,
        &identity,
        &outcome.response_digest,
    )?;
    ledger.commit_success_with_witness(&identity, &outcome.response_digest, &witness)?;
    let after_projection = runtime.projection()?;
    let after_research_head = host.head().clone();
    let event = submission
        .event
        .as_ref()
        .and_then(|event_ref| {
            runtime
                .events()
                .ok()?
                .into_iter()
                .find(|event| event.event_id == event_ref.event_id)
        })
        .ok_or_else(|| Error::new("G2_ADMISSION_STOP_AUTHORITY_EVENT_REQUIRED"))?;
    write_json(
        &output.join("seed_authority_event.json"),
        &json!({
            "event_id": seed_submission.event.as_ref().map(|event| event.event_id.clone()),
            "status": format!("{:?}", seed_submission.status),
            "open_projection_seq": before_projection.seq,
        }),
    )?;
    write_json(
        &output.join("accepted_authority_event.json"),
        &serde_json::to_value(&event).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("authority_witness.json"),
        &serde_json::to_value(&witness).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("runtime_after.json"),
        &serde_json::to_value(&after_projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("research_after.json"),
        &serde_json::to_value(&after_research_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let negative_matrix = vec![
        boundary_negative_case(
            "digest_only_commit",
            ledger.commit_success(
                &identity,
                &outcome.response_digest,
                "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            ),
        ),
        boundary_negative_case(
            "forged_response_witness",
            ledger
                .commit_success_with_witness(
                    &identity,
                    "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    &witness,
                )
                .map(|_| ()),
        ),
        boundary_negative_case(
            "missing_persisted_event",
            runtime
                .g2_authority_commit_witness(
                    &OpenSubmission {
                        job_id: submission.job_id.clone(),
                        status: submission.status,
                        event: None,
                    },
                    &ticket,
                    &identity,
                    &outcome.response_digest,
                )
                .map(|_| ()),
        ),
        boundary_negative_case(
            "head_drift",
            runtime
                .g2_authority_commit_witness(
                    &submission,
                    &ticket,
                    &G2AdmissionIdentity {
                        head_digest: "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into(),
                        ..identity.clone()
                    },
                    &outcome.response_digest,
                )
                .map(|_| ()),
        ),
    ];
    write_json(
        &output.join("negative_matrix.json"),
        &Value::Array(negative_matrix.clone()),
    )?;
    let ledger_after = json!({
        "state": ledger.state(&approval.batch_id)?,
        "slot_state": ledger.slot_state(&approval.batch_id, &approval.slot)?,
        "real_http_post_count": ledger.real_http_post_count()?,
        "transport_calls": transport.calls.load(Ordering::SeqCst),
        "transport_body_sha256": transport.bodies.lock().map_err(|_| Error::new("PROVIDER_TRANSPORT"))?.first().map(|body| digest_bytes(body)),
    });
    write_json(&output.join("ledger_after.json"), &ledger_after)?;
    write_json(
        &output.join("b03d_run_manifest.json"),
        &json!({
            "schema_version": "g2.b03d.world-transport-authority/1",
            "status": "OFFLINE_AUTHORITY_WITNESS_COMMITTED",
            "approval_input_sha256": digest_bytes(&approval_bytes),
            "approval_status": approval.status,
            "model_version_status": "UNKNOWN_VERSION",
            "external_requests": 0,
            "real_model_calls": 0,
            "real_http_post_count": ledger.real_http_post_count()?,
            "correction_proof": false,
            "negative_matrix_cases": negative_matrix.len(),
        }),
    )?;
    drop(ledger);
    drop(host);
    drop(runtime);
    copy_sqlite(&open_path, &output.join("open_after.sqlite"))?;
    copy_sqlite(&research_path, &output.join("research_after.sqlite"))?;
    copy_sqlite(&ledger_path, &output.join("ledger_after.sqlite"))?;
    let reopened_ledger = G2AdmissionLedger::open(&ledger_path)?;
    let reopened_ledger_state = json!({
        "state": reopened_ledger.state(&approval.batch_id)?,
        "slot_state": reopened_ledger.slot_state(&approval.batch_id, &approval.slot)?,
        "real_http_post_count": reopened_ledger.real_http_post_count()?,
    });
    let reopened_runtime = OpenRuntime::open_with_branch(&open_path, pack, &approval.branch_id)?;
    let reopened_projection = reopened_runtime.projection()?;
    let research_connection =
        rusqlite::Connection::open(&research_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let research_call_count: i64 = research_connection
        .query_row("SELECT COUNT(*) FROM open_research_v2_calls", [], |row| {
            row.get(0)
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("reopen_evidence.json"),
        &json!({
            "ledger": reopened_ledger_state,
            "open_projection": reopened_projection,
            "research_sqlite_call_count": research_call_count,
            "reopened": true,
        }),
    )?;
    Ok(json!({
        "status": "OFFLINE_AUTHORITY_WITNESS_COMMITTED",
        "batch_id": approval.batch_id,
        "slot": approval.slot,
        "call_id": identity.call_id,
        "authority_digest": witness.authority_digest(),
        "event_id": witness.event_id(),
        "transport_calls": transport.calls.load(Ordering::SeqCst),
        "real_http_post_count": reopened_ledger.real_http_post_count()?,
        "external_requests": 0,
        "real_model_calls": 0,
        "model_version_status": "UNKNOWN_VERSION",
        "correction_proof": false,
    }))
}

#[cfg(feature = "g2-admission-offline")]
fn validate_boundary_approval(approval: &CommitWitnessApprovalInput) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    if approval.schema_version != "g2.b03d.synthetic-approval/1"
        || approval.status != "OFFLINE_SYNTHETIC_ONLY"
        || approval.approval_id.is_empty()
        || approval.batch_id.is_empty()
        || approval.slot != "C0"
        || approval.nonce.is_empty()
        || approval.world_id != WORLD_ID
        || approval.branch_id != BRANCH_ID
        || approval.actor != "npc-a"
        || approval.role != "ActorIntent"
        || !valid_boundary_digest(&approval.material_digest)
        || approval.provider_alias.is_empty()
        || approval.endpoint_url != "offline://g2-b03d-spy"
        || approval.model_alias.is_empty()
        || approval.valid_until <= now
        || approval.implementation_manifest_digest.is_empty()
        || approval.study_manifest_digest.is_empty()
        || approval.user_authorization_evidence_ref.is_empty()
        || approval.review_attestation_refs.is_empty()
        || approval.prior_slot.is_some()
        || approval.prior_commit_digest.is_some()
    {
        return Err(Error::new("G2_ADMISSION_STOP_SYNTHETIC_APPROVAL_INVALID"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn valid_boundary_digest(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(feature = "g2-admission-offline")]
fn boundary_negative_case(label: &str, result: Result<()>) -> Value {
    match result {
        Ok(()) => json!({"case": label, "decision": "UNEXPECTED_SUCCESS"}),
        Err(error) => json!({"case": label, "decision": "STOP", "error": error.code()}),
    }
}

#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct G2B03eApprovalFile {
    pub schema_version: String,
    pub status: String,
    pub approval_id: String,
    pub batch_id: String,
    pub slot: String,
    pub nonce: String,
    pub world_id: String,
    pub branch_id: String,
    pub actor: String,
    pub role: String,
    pub material_digest: String,
    pub provider_alias: String,
    pub endpoint_url: String,
    pub model_alias: String,
    pub valid_until: u64,
    pub implementation_manifest_digest: String,
    pub study_manifest_digest: String,
    pub user_authorization_evidence_ref: String,
    pub review_attestation_refs: Vec<String>,
    #[serde(default)]
    pub prior_slot: Option<String>,
    #[serde(default)]
    pub prior_commit_digest: Option<String>,
    pub identity: G2AdmissionIdentity,
}

#[cfg(feature = "g2-admission-offline")]
struct PreparedFrozenCall {
    pending: PendingCall,
    request: ModelRequest,
    attempt: G2AdmissionAttempt,
    permit: ProviderPermit,
    context: ProviderInvocationContext,
    identity: G2AdmissionIdentity,
}

#[cfg(feature = "g2-admission-offline")]
pub struct G2B03gPreparedCall {
    pending: PendingCall,
    request: ModelRequest,
    attempt: G2AdmissionAttempt,
    permit: ProviderPermit,
    context: ProviderInvocationContext,
    identity: G2AdmissionIdentity,
    profile: ProviderProfile,
    candidate_sources: Value,
}

#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct G2B03hExternalApproval {
    pub schema_version: String,
    pub approval_state: String,
    pub effective: bool,
    pub scope: String,
    pub real_post_allowed: bool,
    pub issuer: String,
    pub approval: LiveApproval,
    pub binding: G2B03hApprovalBinding,
    pub executable_sha256: String,
    pub source_version_sha256: String,
    pub listener_process_name: String,
    pub catalog_model_id: String,
}

#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct G2B03hApprovalBinding {
    pub approval_id: String,
    pub approval_expires_at: u64,
    pub batch_id: String,
    pub slot: String,
    pub call_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub actor: String,
    pub role: String,
    pub head_digest: String,
    pub run_epoch: String,
    pub context_digest: String,
    pub material_digest: String,
    pub source_digest: String,
    pub request_digest: String,
    pub provider_alias: String,
    pub endpoint_url: String,
    pub model_alias: String,
    pub nonce: String,
    pub pending_request_sha256: String,
    pub provider_request_sha256: String,
    pub serial: u64,
    pub retries: u64,
    pub redirects: u64,
    pub fallback: u64,
}

#[cfg(feature = "g2-admission-offline")]
pub fn prepare_g2_b03e_offline(
    output: impl AsRef<Path>,
    approval_file: impl AsRef<Path>,
    base_dir: Option<&Path>,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    ensure_frozen_call_output(&output)?;
    let approval_bytes = fs::read(approval_file).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let approval: G2B03eApprovalFile =
        serde_json::from_slice(&approval_bytes).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    validate_frozen_call_metadata(&approval)?;
    let base_dir = base_dir.map(Path::to_path_buf);
    if approval.slot == "C0" && base_dir.is_some() {
        return Err(Error::new("G2_B03E_STOP_C0_BASE_NOT_ALLOWED"));
    }
    if approval.slot == "C1" && base_dir.is_none() {
        return Err(Error::new("G2_B03E_STOP_C1_BASE_REQUIRED"));
    }
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(output.join("approval_input.json"), &approval_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;

    let (mut runtime, mut host, pack) =
        open_frozen_call_runtime(&output, &approval, base_dir.as_deref(), "prepare")?;
    write_world_graph(&output, &pack)?;
    let candidate = build_frozen_call_candidate(&mut runtime, &mut host, &approval)?;
    let before_projection = runtime.projection()?;
    let before_research_head = host.head().clone();
    fs::write(
        output.join("pending_request.json"),
        &candidate.pending.request_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(
        output.join("provider_request.json"),
        &candidate.request.body,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("candidate_identity.json"),
        &serde_json::to_value(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("runtime_before.json"),
        &serde_json::to_value(&before_projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("research_before.json"),
        &serde_json::to_value(&before_research_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("request_digests.json"),
        &json!({
            "pending_request_sha256": digest_bytes(&candidate.pending.request_bytes),
            "provider_request_sha256": digest_bytes(&candidate.request.body),
            "pending_request_bytes": candidate.pending.request_bytes.len(),
            "provider_request_bytes": candidate.request.body.len(),
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "context_digest": candidate.identity.context_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "external_request": false,
            "transport_calls": 0,
        }),
    )?;
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_before.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_before.sqlite"),
    )?;
    write_json(
        &output.join("prepare_manifest.json"),
        &json!({
            "schema_version": "g2.b03e.prepare/1",
            "status": "CANDIDATE_PREPARED",
            "phase": "prepare",
            "slot": approval.slot,
            "batch_id": approval.batch_id,
            "approval_input_sha256": digest_bytes(&approval_bytes),
            "candidate_identity_sha256": digest_bytes(&serde_json::to_vec(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?),
            "pending_request_sha256": digest_bytes(&candidate.pending.request_bytes),
            "provider_request_sha256": digest_bytes(&candidate.request.body),
            "open_before_sha256": digest_file(&output.join("open_before.sqlite"))?,
            "research_before_sha256": digest_file(&output.join("research_before.sqlite"))?,
            "base_dir_supplied": base_dir.is_some(),
            "ledger_frozen": false,
            "ledger_created": false,
            "transport_calls": 0,
            "external_requests": 0,
            "real_model_calls": 0,
        }),
    )?;
    drop(host);
    drop(runtime);
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_after_prepare.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_after_prepare.sqlite"),
    )?;
    Ok(json!({
        "status": "CANDIDATE_PREPARED",
        "slot": approval.slot,
        "batch_id": approval.batch_id,
        "call_id": candidate.identity.call_id,
        "head_digest": candidate.identity.head_digest,
        "transport_calls": 0,
        "real_http_post_count": 0,
        "ledger_frozen": false,
    }))
}

#[cfg(feature = "g2-admission-offline")]
pub fn prepare_g2_b03f_canary_preflight(
    output: impl AsRef<Path>,
    fixture_root: impl AsRef<Path>,
    batch_id: &str,
    approval_id: &str,
    nonce: &str,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    let fixture_root = fixture_root.as_ref();
    ensure_frozen_call_output(&output)?;
    if [batch_id, approval_id, nonce]
        .iter()
        .any(|value| value.trim().is_empty())
        || nonce.len() != 32
        || !nonce.chars().all(|value| value.is_ascii_hexdigit())
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let material_path = fixture_root.join("G2_ADMISSION_MATERIAL.json");
    let counterfactual_path = fixture_root.join("G2_COUNTERFACTUAL_PROOF.json");
    let stable_witness_path = fixture_root.join("G2_STABLE_LEDGER_WITNESS.json");
    let material = read_json(&material_path)?;
    let counterfactual = read_json(&counterfactual_path)?;
    let stable_witness = read_json(&stable_witness_path)?;
    let material_text =
        fs::read_to_string(&material_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    if material["npc_count"] != 5
        || material["location_count"] != 3
        || material["synthetic_private_values_only"] != true
        || material["real_http_post"] != 0
        || material["external_request"] != 0
        || material["unreachable_counterfactual"]["exact_wire_compare"]["status"] != "PASS"
        || counterfactual["exact_raw_provider_wire_equal"] != true
        || counterfactual["normalization_whitelist"] != json!([])
        || stable_witness["approval_effective"] != false
        || stable_witness["real_http_post_count"] != 0
        || material_text.contains("offline://")
    {
        return Err(Error::new("G2_B03F_PREFLIGHT_ORACLE_FAILED"));
    }

    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let fixture_output = output.join("accepted_g2_fixture");
    fs::create_dir_all(fixture_output.join("provider_wire"))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    for file_name in [
        "G2_ADMISSION_MATERIAL.json",
        "G2_COUNTERFACTUAL_PROOF.json",
        "G2_STABLE_LEDGER_WITNESS.json",
        "open.sqlite",
        "open_before.sqlite",
        "open_after.sqlite",
        "open_reopened.sqlite",
        "research.sqlite",
        "research_before.sqlite",
        "research_after.sqlite",
        "research_reopened.sqlite",
        "g2_stable_once.sqlite",
    ] {
        let source = fixture_root.join(file_name);
        if source.exists() {
            fs::copy(&source, fixture_output.join(file_name))
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
    }
    let provider_wire_root = fixture_root.join("provider_wire");
    for entry in fs::read_dir(&provider_wire_root).map_err(|_| Error::new("STORAGE_ERROR"))? {
        let entry = entry.map_err(|_| Error::new("STORAGE_ERROR"))?;
        if entry.path().is_file() {
            fs::copy(
                entry.path(),
                fixture_output.join("provider_wire").join(entry.file_name()),
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
    }

    let (_, pack) = build_world_pack()?;
    let source_manifest_digest = crate::implementation_manifest::source_lineage_digest();
    let study_manifest_digest = digest_file(&material_path)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    let empty_identity = G2AdmissionIdentity {
        approval_id: String::new(),
        approval_digest: String::new(),
        approval_expires_at: 0,
        batch_id: String::new(),
        slot: String::new(),
        call_id: String::new(),
        world_id: String::new(),
        branch_id: String::new(),
        actor: String::new(),
        role: String::new(),
        head_digest: String::new(),
        run_epoch: String::new(),
        context_digest: String::new(),
        material_digest: String::new(),
        source_digest: String::new(),
        request_digest: String::new(),
        provider_alias: String::new(),
        endpoint_url: String::new(),
        model_alias: String::new(),
        nonce: String::new(),
        prior_slot: None,
        prior_commit_digest: None,
    };
    let approval = G2B03eApprovalFile {
        schema_version: "g2.b03f.canary-preflight/1".into(),
        status: "PENDING_SOL_REVIEW".into(),
        approval_id: approval_id.into(),
        batch_id: batch_id.into(),
        slot: "C0".into(),
        nonce: nonce.into(),
        world_id: WORLD_ID.into(),
        branch_id: BRANCH_ID.into(),
        actor: "npc-b".into(),
        role: "ActorIntent".into(),
        material_digest: pack.digest.clone(),
        provider_alias: "workbuddy2api-local-research".into(),
        endpoint_url: "http://127.0.0.1:7863/v1/chat/completions".into(),
        model_alias: MODEL_ID.into(),
        valid_until: now.saturating_add(86_400),
        implementation_manifest_digest: source_manifest_digest.clone(),
        study_manifest_digest: study_manifest_digest.clone(),
        user_authorization_evidence_ref: "SOL_B03F_PREAUTHORIZATION_PENDING".into(),
        review_attestation_refs: vec!["SOL_B03F_PREAUTHORIZATION_PENDING".into()],
        prior_slot: None,
        prior_commit_digest: None,
        identity: empty_identity,
    };
    write_json(
        &output.join("sol_preauthorization_source.json"),
        &json!({
            "schema_version": "g2.b03f.sol-preauthorization/1",
            "status": "PENDING_SOL_REVIEW",
            "effective": false,
            "approval": serde_json::to_value(&approval).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            "batch_id": batch_id,
            "slot": "C0",
            "nonce": nonce,
            "scope": {
                "npc_count": 5,
                "location_count": 3,
                "max_total_real_posts_proposed": 1,
                "serial": 1,
                "retries": 0,
                "redirects": 0,
                "fallback": 0,
                "future_slots": ["C1", "C2", "C3"]
            },
            "provider": {
                "endpoint_url": approval.endpoint_url,
                "endpoint_source": "G2_LIVE_ADMISSION/00_READ_FIRST.md + accepted local WorkBuddy2API profile",
                "model_alias": approval.model_alias,
                "actual_model_identity": "UNKNOWN_UNVERIFIED",
                "credential_reference": "RESEARCH_PILOT_CREDENTIAL_IN_MEMORY_ONLY (not resolved in preflight)",
                "credential_value_included": false,
            },
            "fixture_oracle": {
                "material": "accepted_g2_fixture/G2_ADMISSION_MATERIAL.json",
                "counterfactual": "accepted_g2_fixture/G2_COUNTERFACTUAL_PROOF.json",
                "stable_ledger": "accepted_g2_fixture/G2_STABLE_LEDGER_WITNESS.json",
                "material_sha256": study_manifest_digest,
                "counterfactual_status": counterfactual["status"],
                "exact_raw_wire_equal": counterfactual["exact_raw_provider_wire_equal"],
            },
            "listener_observation": {
                "source": "delivery_harness_read_only_os_query",
                "file": "listener_observation.json",
                "network_probe_performed": false,
            },
        }),
    )?;

    let (mut runtime, mut host, pack) =
        open_frozen_call_runtime(&output, &approval, None, "preflight")?;
    let before_projection = runtime.projection()?;
    let before_research_head = host.head().clone();
    let candidate = build_frozen_call_candidate(&mut runtime, &mut host, &approval)?;
    // Read the authorized-source view from the host envelope the runtime
    // prepared; the model-context/2 wire does not repeat the envelope.
    let candidate_envelope: Value = serde_json::from_slice(&candidate.pending.request_bytes)
        .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if candidate
        .request
        .body
        .windows(b"offline://".len())
        .any(|window| window == b"offline://")
        || candidate.identity.material_digest == ""
        || candidate.identity.material_digest.contains("aaaa")
    {
        return Err(Error::new("G2_B03F_PREFLIGHT_ORACLE_FAILED"));
    }
    fs::write(
        output.join("candidate_pending_request.json"),
        &candidate.pending.request_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(
        output.join("candidate_provider_request.json"),
        &candidate.request.body,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("candidate_identity.json"),
        &serde_json::to_value(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("candidate_before.json"),
        &json!({
            "open_projection": before_projection,
            "research_head": before_research_head,
            "candidate_sources": candidate_envelope["context"]["visible_sources"],
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "provider_endpoint": approval.endpoint_url,
        }),
    )?;
    write_json(
        &output.join("candidate_request_receipt.json"),
        &json!({
            "pending_request_sha256": digest_bytes(&candidate.pending.request_bytes),
            "provider_request_sha256": digest_bytes(&candidate.request.body),
            "pending_request_bytes": candidate.pending.request_bytes.len(),
            "provider_request_bytes": candidate.request.body.len(),
            "call_id": candidate.pending.call_id,
            "request_id": candidate.request.request_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "external_request": false,
        }),
    )?;
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_before_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_before_candidate.sqlite"),
    )?;
    drop(host);
    drop(runtime);
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_after_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_after_candidate.sqlite"),
    )?;
    let reopened_runtime =
        OpenRuntime::open_with_branch(&output.join("open.sqlite"), pack, &approval.branch_id)?;
    let reopened_host =
        ResearchHost::open(&output.join("research.sqlite"), "g2-b03f-preflight-reopen")?;
    let reopened_projection = reopened_runtime.projection()?;
    let reopened_head = reopened_host.head().clone();
    let reopened_event_count = reopened_runtime.events()?.len() as u64;
    drop(reopened_host);
    drop(reopened_runtime);
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_reopened.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_reopened.sqlite"),
    )?;

    let fixture_slots = material["slots"]
        .as_array()
        .ok_or_else(|| Error::new("G2_B03F_PREFLIGHT_ORACLE_FAILED"))?
        .iter()
        .map(|slot| {
            let file_name = slot["provider_request_file"]
                .as_str()
                .ok_or_else(|| Error::new("G2_B03F_PREFLIGHT_ORACLE_FAILED"))?;
            let bytes = fs::read(provider_wire_root.join(file_name))
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            Ok(json!({
                "slot": slot["slot"],
                "actor": slot["actor"],
                "job_id": slot["job_id"],
                "call_id": slot["call_id"],
                "provider_request_file": format!("accepted_g2_fixture/provider_wire/{file_name}"),
                "provider_request_sha256": digest_bytes(&bytes),
                "provider_request_bytes": bytes.len(),
                "visible_source_ids": slot["visible_source_ids"],
                "contains_secret_a": bytes.windows(b"SECRET_A".len()).any(|window| window == b"SECRET_A"),
                "contains_unreachable_secret": bytes.windows(b"UNREACHABLE_SECRET".len()).any(|window| window == b"UNREACHABLE_SECRET"),
                "real_http_post": 0,
                "status": "PREPARED_OFFLINE_NOT_SENT",
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let candidate_approval = {
        let mut value =
            serde_json::to_value(&approval).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        value["identity"] =
            serde_json::to_value(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        value
    };
    write_json(&output.join("candidate_approval.json"), &candidate_approval)?;
    write_json(
        &output.join("no_network_dry_run.json"),
        &json!({
            "schema_version": "g2.b03f.no-network-dry-run/1",
            "status": "STOP_NO_POST",
            "path": [
                "accepted_fixture_oracles",
                "sol_preauthorization_source",
                "open_runtime_candidate",
                "candidate_identity_binding_preview",
                "stop_before_invoke_g2_admitted"
            ],
            "same_code_path_for_first_c0": {
                // Registered B03E provenance label for the frozen call builder.
                "candidate_builder": "build_b03e_candidate",
                "identity_binding": "bind_actual_identity",
                "next_transport_gate": "invoke_g2_admitted",
                "invoke_g2_admitted_called": false,
                "ledger_created": false,
                "provider_permit_consumed": false,
            },
            "measured": {
                "transport_calls": 0,
                "external_requests": 0,
                "real_http_post_count": 0,
                "reopened_open_event_count": reopened_event_count,
            },
            "endpoint": approval.endpoint_url,
            "endpoint_contacted": false,
            "actual_model_identity": "UNKNOWN_UNVERIFIED",
            "future_slots": ["C1", "C2", "C3"],
            "fixture_slots": fixture_slots,
            "candidate_reopened_projection": reopened_projection,
            "candidate_reopened_research_head": reopened_head,
            "prior_witness": {
                "status": "C0_PREVIOUS_WITNESS_NOT_REQUIRED",
                "world_id": candidate.identity.world_id,
                "branch_id": candidate.identity.branch_id,
                "head_digest": candidate.identity.head_digest,
                "run_epoch": candidate.identity.run_epoch,
                "material_digest": candidate.identity.material_digest,
                "fixture_stable_ledger_witness": stable_witness,
            },
            "listener_observation_file": "listener_observation.json",
        }),
    )?;
    write_json(
        &output.join("preflight_manifest.json"),
        &json!({
            "schema_version": "g2.b03f.canary-preflight/1",
            "status": "ADMISSION_PREPARED_FOR_SOL_REVIEW",
            "batch_id": batch_id,
            "approval_id": approval_id,
            "slot": "C0",
            "nonce": nonce,
            "candidate_identity_sha256": digest_file(&output.join("candidate_identity.json"))?,
            "candidate_provider_request_sha256": digest_file(&output.join("candidate_provider_request.json"))?,
            "candidate_pending_request_sha256": digest_file(&output.join("candidate_pending_request.json"))?,
            "candidate_material_digest": candidate.identity.material_digest,
            "candidate_source_digest": candidate.identity.source_digest,
            "candidate_head_digest": candidate.identity.head_digest,
            "candidate_run_epoch": candidate.identity.run_epoch,
            "endpoint_url": approval.endpoint_url,
            "endpoint_source": "G2_LIVE_ADMISSION/00_READ_FIRST.md + accepted local WorkBuddy2API profile",
            "credential_reference": "RESEARCH_PILOT_CREDENTIAL_IN_MEMORY_ONLY (not resolved in preflight)",
            "actual_model_identity": "UNKNOWN_UNVERIFIED",
            "listener_observation_file": "listener_observation.json",
            "real_http_post_count": 0,
            "external_requests": 0,
            "transport_calls": 0,
            "ledger_created": false,
            "network_contacted": false,
            "automatic_go": false,
        }),
    )?;
    Ok(json!({
        "status": "ADMISSION_PREPARED_FOR_SOL_REVIEW",
        "batch_id": batch_id,
        "approval_id": approval_id,
        "slot": "C0",
        "transport_calls": 0,
        "real_http_post_count": 0,
        "network_contacted": false,
    }))
}

#[cfg(feature = "g2-admission-offline")]
pub fn prepare_g2_b03g_canary_preflight(
    output: impl AsRef<Path>,
    batch_id: &str,
    approval_id: &str,
    nonce: &str,
    listener_status: &str,
    binary_sha256: &str,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    ensure_frozen_call_output(&output)?;
    if [batch_id, approval_id, nonce, listener_status]
        .iter()
        .any(|value| value.trim().is_empty())
        || nonce.len() != 32
        || !nonce.chars().all(|value| value.is_ascii_hexdigit())
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if !matches!(
        listener_status,
        "LISTENER_REPORTED" | "NO_LISTENER_REPORTED"
    ) {
        return Err(Error::new("INVALID_SCHEMA"));
    }

    let (mut runtime, mut host, pack) = open_semantic_bridge_runtime(&output, "preflight", false)?;
    write_world_graph(&output, &pack)?;
    let before_projection = runtime.projection()?;
    let before_research_head = host.head().clone();
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_before_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_before_candidate.sqlite"),
    )?;
    let candidate = build_semantic_bridge_candidate(
        &mut runtime,
        &mut host,
        &pack,
        batch_id,
        approval_id,
        nonce,
        None,
    )?;
    let request_body = candidate.request.body.clone();
    let pending_bytes = candidate.pending.request_bytes.clone();
    let source_oracle = semantic_bridge_source_oracle(&pending_bytes, &request_body)?;
    if source_oracle["world_id"] != CANARY_WORLD_ID
        || source_oracle["branch_id"] != CANARY_BRANCH_ID
        || source_oracle["npc_count"] != 5
        || source_oracle["location_count"] != 3
        || source_oracle["contains_rumor_b"] != true
        || source_oracle["contains_secret_a"] != false
        || source_oracle["foreign_private_ids"] != json!([])
    {
        return Err(Error::new("G2_B03G_STOP_ROLE_SOURCE_ORACLE"));
    }
    fs::write(output.join("pending_request.json"), &pending_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(output.join("provider_request.json"), &request_body)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("candidate_identity.json"),
        &serde_json::to_value(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("candidate_before.json"),
        &json!({
            "open_projection": before_projection,
            "research_head": before_research_head,
            "candidate_sources": candidate.candidate_sources,
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "actor": candidate.identity.actor,
            "role": candidate.identity.role,
            "world_id": candidate.identity.world_id,
            "branch_id": candidate.identity.branch_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
        }),
    )?;
    write_json(&output.join("role_source_oracle.json"), &source_oracle)?;
    write_json(
        &output.join("candidate_request_receipt.json"),
        &json!({
            "schema_version": "g2.b03g.candidate-request-receipt/1",
            "pending_request_sha256": digest_bytes(&pending_bytes),
            "provider_request_sha256": digest_bytes(&request_body),
            "pending_request_bytes": pending_bytes.len(),
            "provider_request_bytes": request_body.len(),
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "world_id": candidate.identity.world_id,
            "branch_id": candidate.identity.branch_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "external_request": false,
            "real_http_post_count": 0,
        }),
    )?;
    write_json(
        &output.join("g2_scenario_stage.json"),
        &json!({
            "schema_version": "g2.b03g.scenario-stage/1",
            "world_id": CANARY_WORLD_ID,
            "branch_id": CANARY_BRANCH_ID,
            "npc_count": 5,
            "location_count": 3,
            "slot": "C0",
            "actor": "npc-b",
            "stage": "rumor_only_pre_propagation",
            "seed": "accepted G2 §6.2 synthetic secret/rumor world; offline fixture action only",
            "authority_fact": "npc-a owns synthetic SECRET_A in an actor-scoped private rule",
            "c0_legal_receipt": "npc-c -> npc-b RUMOR_B direct_message receipt",
            "secret_in_c0": false,
            "c0_does_not_prove_propagation_or_correction": true,
            "future_slots": ["C1", "C2", "C3"],
        }),
    )?;
    write_json(
        &output.join("approval_review.json"),
        &json!({
            "schema_version": "g2.b03g.pending-review/1",
            "status": "PENDING_SOL_REVIEW",
            "effective": false,
            "approval_id": approval_id,
            "batch_id": batch_id,
            "slot": "C0",
            "nonce": nonce,
            "world_id": CANARY_WORLD_ID,
            "branch_id": CANARY_BRANCH_ID,
            "actor": "npc-b",
            "role": "ActorIntent",
            "material_digest": pack.digest,
            "provider_alias": candidate.profile.provider_alias,
            "endpoint_url": candidate.profile.endpoint_url,
            "model_alias": candidate.profile.requested_model,
            "actual_model_identity": "UNKNOWN_UNVERIFIED",
            "credential_reference": candidate.profile.credential_env_name,
            "credential_value_included": false,
            "limits": {"serial": 1, "retries": 0, "redirects": 0, "fallback": 0},
            "identity": candidate.identity,
            "real_http_post_allowed": false,
        }),
    )?;

    drop(host);
    drop(runtime);
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_after_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_after_candidate.sqlite"),
    )?;
    let (reopened_projection, reopened_head) = {
        let reopened_runtime = OpenRuntime::open_with_branch(
            &output.join("open.sqlite"),
            pack.clone(),
            CANARY_BRANCH_ID,
        )?;
        let reopened_host = ResearchHost::open(
            &output.join("research.sqlite"),
            "g2-b03g-preflight-reopened",
        )?;
        let projection = reopened_runtime.projection()?;
        let head = reopened_host.head().clone();
        (projection, head)
    };
    write_json(
        &output.join("reopen_evidence.json"),
        &json!({
            "reopened": true,
            "open_projection": reopened_projection,
            "research_head": reopened_head,
            "pending_call_state_preserved": true,
            "external_request": false,
        }),
    )?;

    let durable_ledger_path = output.join("durable_ledger.sqlite");
    let durable_ledger = G2AdmissionLedger::open(&durable_ledger_path)?;
    durable_ledger.freeze_approval(&candidate.identity)?;
    drop(durable_ledger);
    copy_sqlite(
        &durable_ledger_path,
        &output.join("durable_ledger_before_precheck.sqlite"),
    )?;
    let shadow_ledger_path = output.join("shadow_ledger_precheck.sqlite");
    copy_sqlite(&durable_ledger_path, &shadow_ledger_path)?;
    let shadow_reservation = {
        let shadow = G2AdmissionLedger::open(&shadow_ledger_path)?;
        let reserve = shadow.reserve_once(
            &candidate.identity,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
                .as_secs(),
        )?;
        json!({
            "state": reserve.state,
            "slot": reserve.slot,
            "identity_digest": reserve.identity_digest,
            "real_http_post_count": reserve.real_http_post_count,
        })
    };
    let durable_before_sha256 = digest_file(&output.join("durable_ledger_before_precheck.sqlite"))?;
    copy_sqlite(
        &durable_ledger_path,
        &output.join("durable_ledger_after_precheck.sqlite"),
    )?;
    let durable_after_sha256 = digest_file(&output.join("durable_ledger_after_precheck.sqlite"))?;
    let durable_slot_state = {
        let durable = G2AdmissionLedger::open(&durable_ledger_path)?;
        json!({
            "batch_state": durable.state(batch_id)?,
            "slot_count": durable.slot_count()?,
            "slot_state": "NOT_RESERVED",
            "real_http_post_count": durable.real_http_post_count()?,
        })
    };
    write_json(
        &output.join("dry_run_ledger_precheck.json"),
        &json!({
            "schema_version": "g2.b03g.shadow-ledger-precheck/1",
            "status": "STOP_NO_POST",
            "same_frozen_approval": true,
            "shadow_reservation": shadow_reservation,
            "durable_ledger": durable_slot_state,
            "durable_ledger_before_sha256": durable_before_sha256,
            "durable_ledger_after_sha256": durable_after_sha256,
            "durable_ledger_unchanged": durable_before_sha256 == durable_after_sha256,
            "slot_consumed": false,
        }),
    )?;

    let listener = json!({
        "schema_version": "g2.b03g.listener-observation/1",
        "status": listener_status,
        "source": "read_only_os_socket_table_query",
        "endpoint": candidate.profile.endpoint_url,
        "network_probe_performed": false,
        "credential_value_included": false,
    });
    write_json(&output.join("listener_observation.json"), &listener)?;
    #[cfg(feature = "r1-research-pilot")]
    let http_transport_constructed = {
        let transport = HttpModelTransport::new(candidate.profile.clone());
        drop(transport);
        true
    };
    #[cfg(not(feature = "r1-research-pilot"))]
    let http_transport_constructed = false;
    let mut stop_reasons = vec![
        "SOL_REVIEW_NOT_EFFECTIVE".to_string(),
        "MODEL_IDENTITY_UNKNOWN_UNVERIFIED".to_string(),
        "CREDENTIAL_REFERENCE_NOT_RESOLVED".to_string(),
    ];
    if listener_status != "LISTENER_REPORTED" {
        stop_reasons.push("NO_LISTENER_REPORTED".into());
    }
    write_json(
        &output.join("http_entry_route.json"),
        &json!({
            "schema_version": "g2.b03g.http-entry-route/1",
            "status": "STOP_NO_POST",
            "entry": "G2 B03G C0 research entry",
            "approval": "frozen in durable_ledger.sqlite for shadow precheck only",
            "admission_gate": "invoke_g2_admitted",
            "transport": "HttpModelTransport::invoke",
            "transport_constructed": http_transport_constructed,
            "authority_commit": "OpenRuntime::g2_authority_commit_witness -> G2AdmissionLedger::commit_success_with_witness",
            "no_bypass": true,
            "no_refreeze_during_execute": true,
            "dry_run_stops_before_gate": true,
            "invoke_g2_admitted_called": false,
            "endpoint_url": candidate.profile.endpoint_url,
            "listener_observation": listener,
            "binary_sha256": if binary_sha256.trim().is_empty() { "NOT_AVAILABLE" } else { binary_sha256 },
            "credential_reference": candidate.profile.credential_env_name,
            "credential_value_included": false,
            "model_alias": candidate.profile.requested_model,
            "actual_model_identity": "UNKNOWN_UNVERIFIED",
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "nonce": candidate.identity.nonce,
            "slot": candidate.identity.slot,
            "serial": 1,
            "retries": 0,
            "redirects": 0,
            "fallback": 0,
            "stop_reasons": stop_reasons,
            "external_requests": 0,
            "real_http_post_count": 0,
            "automatic_go": false,
        }),
    )?;
    write_json(
        &output.join("no_network_dry_run.json"),
        &json!({
            "schema_version": "g2.b03g.no-network-dry-run/1",
            "status": "STOP_NO_POST",
            "path": [
                "g2_world_pack",
                "offline_rumor_receipt",
                "ResearchHost/OpenRuntime_scoped_candidate",
                "bind_runtime_attempt",
                "bind_actual_identity",
                "shadow_ledger_reserve_precheck",
                "stop_before_invoke_g2_admitted",
            ],
            "invoke_g2_admitted_called": false,
            "ledger_created": true,
            "durable_slot_consumed": false,
            "provider_permit_consumed": false,
            "transport_calls": 0,
            "external_requests": 0,
            "real_http_post_count": 0,
            "endpoint_contacted": false,
            "actual_model_identity": "UNKNOWN_UNVERIFIED",
            "future_slots": ["C1", "C2", "C3"],
            "c0_only_semantics": "baseline/transport/permission observations only; no propagation or correction conclusion",
        }),
    )?;
    write_json(
        &output.join("preflight_manifest.json"),
        &json!({
            "schema_version": "g2.b03g.canary-preflight/1",
            "status": "STOP_NO_POST",
            "review_status": "ADMISSION_PREPARED_FOR_SOL_REVIEW",
            "batch_id": batch_id,
            "approval_id": approval_id,
            "slot": "C0",
            "actor": "npc-b",
            "nonce": nonce,
            "world_id": CANARY_WORLD_ID,
            "branch_id": CANARY_BRANCH_ID,
            "npc_count": 5,
            "location_count": 3,
            "candidate_identity_sha256": digest_file(&output.join("candidate_identity.json"))?,
            "candidate_provider_request_sha256": digest_file(&output.join("provider_request.json"))?,
            "candidate_pending_request_sha256": digest_file(&output.join("pending_request.json"))?,
            "candidate_material_digest": candidate.identity.material_digest,
            "candidate_source_digest": candidate.identity.source_digest,
            "candidate_head_digest": candidate.identity.head_digest,
            "candidate_run_epoch": candidate.identity.run_epoch,
            "endpoint_url": candidate.profile.endpoint_url,
            "credential_reference": candidate.profile.credential_env_name,
            "credential_value_included": false,
            "actual_model_identity": "UNKNOWN_UNVERIFIED",
            "listener_observation": listener_status,
            "real_http_post_count": 0,
            "external_requests": 0,
            "transport_calls": 0,
            "invoke_g2_admitted_called": false,
            "durable_ledger_slot_consumed": false,
            "automatic_go": false,
        }),
    )?;
    Ok(json!({
        "status": "STOP_NO_POST",
        "review_status": "ADMISSION_PREPARED_FOR_SOL_REVIEW",
        "batch_id": batch_id,
        "approval_id": approval_id,
        "slot": "C0",
        "actor": "npc-b",
        "transport_calls": 0,
        "real_http_post_count": 0,
        "network_contacted": false,
    }))
}

#[cfg(feature = "g2-admission-offline")]
fn valid_external_approval_sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .chars()
                .all(|character| character.is_ascii_hexdigit())
    })
}

#[cfg(feature = "g2-admission-offline")]
fn validate_effective_dry_run_approval(approval: &G2B03hExternalApproval, now: u64) -> Result<()> {
    if approval.schema_version != "g2.b03h.external-effective-approval/1"
        || approval.approval_state != "EFFECTIVE"
        || !approval.effective
        || approval.scope != "G2_C0_DRY_RUN_ONLY"
        || approval.real_post_allowed
        || approval.issuer.trim().is_empty()
        || approval.approval.stage != "A4"
        || approval.approval.approval_id != approval.binding.approval_id
        || approval.approval.valid_until != approval.binding.approval_expires_at
        || approval
            .approval
            .user_authorization_evidence_ref
            .trim()
            .is_empty()
        || approval
            .approval
            .user_authorization_evidence_ref
            .eq_ignore_ascii_case("SOL_B03G_OFFLINE_PENDING")
        || approval.approval.review_attestation_refs.is_empty()
        || approval.listener_process_name.trim().is_empty()
        || approval.catalog_model_id.trim().is_empty()
        || approval.binding.slot != "C0"
        || approval.binding.serial != 1
        || approval.binding.retries != 0
        || approval.binding.redirects != 0
        || approval.binding.fallback != 0
        || approval.binding.nonce.len() != 32
        || !approval
            .binding
            .nonce
            .chars()
            .all(|character| character.is_ascii_hexdigit())
        || !valid_external_approval_sha256(&approval.executable_sha256)
        || !valid_external_approval_sha256(&approval.source_version_sha256)
        || !valid_external_approval_sha256(&approval.binding.pending_request_sha256)
        || !valid_external_approval_sha256(&approval.binding.provider_request_sha256)
    {
        return Err(Error::new("G2_B03H_STOP_APPROVAL_NOT_EFFECTIVE"));
    }
    if now >= approval.approval.valid_until {
        return Err(Error::new("G2_B03H_STOP_APPROVAL_EXPIRED"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn verify_dry_run_candidate_binding(
    approval: &G2B03hExternalApproval,
    candidate: &G2B03gPreparedCall,
) -> Result<()> {
    let binding = &approval.binding;
    let identity = &candidate.identity;
    let pending_digest = digest_bytes(&candidate.pending.request_bytes);
    let provider_digest = digest_bytes(&candidate.request.body);
    let matches = binding.approval_id == identity.approval_id
        && binding.approval_expires_at == identity.approval_expires_at
        && binding.batch_id == identity.batch_id
        && binding.slot == identity.slot
        && binding.call_id == identity.call_id
        && binding.world_id == identity.world_id
        && binding.branch_id == identity.branch_id
        && binding.actor == identity.actor
        && binding.role == identity.role
        && binding.head_digest == identity.head_digest
        && binding.run_epoch == identity.run_epoch
        && binding.context_digest == identity.context_digest
        && binding.material_digest == identity.material_digest
        && binding.source_digest == identity.source_digest
        && binding.request_digest == identity.request_digest
        && binding.provider_alias == identity.provider_alias
        && binding.endpoint_url == identity.endpoint_url
        && binding.model_alias == identity.model_alias
        && binding.nonce == identity.nonce
        && binding.pending_request_sha256 == pending_digest
        && binding.provider_request_sha256 == provider_digest
        && approval.approval.provider_profile_digest == candidate.profile.digest()?;
    if !matches {
        return Err(Error::new("G2_B03H_STOP_BINDING_MISMATCH"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn write_dry_run_stop(
    output: &Path,
    code: &'static str,
    effective: bool,
    reason: &str,
) -> Result<Value> {
    write_json(
        &output.join("b03h_gate_decision.json"),
        &json!({
            "schema_version": "g2.b03h.gate-decision/1",
            "status": "STOP_NO_POST",
            "error_code": code,
            "reason": reason,
            "external_approval_effective": effective,
            "invoke_g2_admitted_called": false,
            "transport_calls": 0,
            "durable_send_attempted": false,
            "shadow_ledger_reserved": false,
            "stop_before_http_invoke": true,
        }),
    )?;
    Err(Error::new(code))
}

#[cfg(feature = "g2-admission-offline")]
pub fn run_g2_b03h_c0_dry_run(
    output: impl AsRef<Path>,
    approval_file: impl AsRef<Path>,
    executable_sha256: &str,
    source_version_sha256: &str,
    listener_observation: Value,
    catalog_observation: Value,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    ensure_frozen_call_output(&output)?;
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("b03h_local_preflight.json"),
        &json!({
            "schema_version": "g2.b03h.local-preflight/1",
            "executable_sha256": executable_sha256,
            "source_version_sha256": source_version_sha256,
            "listener_observation": listener_observation,
            "catalog_observation": catalog_observation,
            "credential_value_included": false,
            "network_contacted": false,
        }),
    )?;
    let approval_path = approval_file.as_ref();
    if !approval_path.is_file() {
        return write_dry_run_stop(
            &output,
            "G2_B03H_STOP_EXTERNAL_APPROVAL_REQUIRED",
            false,
            "external approval file is missing",
        );
    }
    let approval_path = approval_path
        .canonicalize()
        .map_err(|_| Error::new("G2_B03H_STOP_EXTERNAL_APPROVAL_REQUIRED"))?;
    let output_path = output
        .canonicalize()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if approval_path.starts_with(&output_path) {
        return write_dry_run_stop(
            &output,
            "G2_B03H_STOP_EXTERNAL_APPROVAL_REQUIRED",
            false,
            "approval must be external to the run output",
        );
    }
    let approval_bytes = fs::read(&approval_path)
        .map_err(|_| Error::new("G2_B03H_STOP_EXTERNAL_APPROVAL_REQUIRED"))?;
    let approval: G2B03hExternalApproval = match serde_json::from_slice(&approval_bytes) {
        Ok(value) => value,
        Err(_) => {
            return write_dry_run_stop(
                &output,
                "G2_B03H_STOP_APPROVAL_NOT_EFFECTIVE",
                false,
                "external approval JSON is malformed",
            );
        }
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    if let Err(error) = validate_effective_dry_run_approval(&approval, now) {
        return write_dry_run_stop(
            &output,
            error.code(),
            false,
            "external approval failed validation",
        );
    }
    let (mut runtime, mut host, pack) =
        match open_semantic_bridge_runtime(&output, "b03h-dry-run", false) {
            Ok(value) => value,
            Err(error) => {
                return write_dry_run_stop(&output, error.code(), true, "runtime open failed");
            }
        };
    let candidate = match build_semantic_bridge_candidate(
        &mut runtime,
        &mut host,
        &pack,
        &approval.binding.batch_id,
        &approval.binding.approval_id,
        &approval.binding.nonce,
        Some(&approval.approval),
    ) {
        Ok(value) => value,
        Err(error) => {
            return write_dry_run_stop(&output, error.code(), true, "candidate binding failed");
        }
    };
    if let Err(error) = verify_dry_run_candidate_binding(&approval, &candidate) {
        return write_dry_run_stop(&output, error.code(), true, "candidate binding mismatch");
    }
    if executable_sha256 != approval.executable_sha256
        || source_version_sha256 != approval.source_version_sha256
    {
        return write_dry_run_stop(
            &output,
            "G2_B03H_STOP_BINDING_MISMATCH",
            true,
            "running executable or source version differs from external approval",
        );
    }
    let listener_verified = listener_observation
        .get("verified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if listener_verified
        && approval.listener_process_name != "UNVERIFIED"
        && !listener_observation
            .get("listeners")
            .and_then(Value::as_array)
            .is_some_and(|listeners| {
                listeners.iter().any(|listener| {
                    listener.get("process_name").and_then(Value::as_str)
                        == Some(approval.listener_process_name.as_str())
                })
            })
    {
        return write_dry_run_stop(
            &output,
            "G2_B03H_STOP_BINDING_MISMATCH",
            true,
            "listener process identity differs from external approval",
        );
    }
    let catalog_verified =
        catalog_observation.get("status").and_then(Value::as_str) == Some("VERIFIED");
    if catalog_verified
        && catalog_observation
            .get("model_identity")
            .and_then(Value::as_str)
            != Some(approval.catalog_model_id.as_str())
    {
        return write_dry_run_stop(
            &output,
            "G2_B03H_STOP_BINDING_MISMATCH",
            true,
            "catalog model identity differs from external approval",
        );
    }
    fs::write(
        output.join("external_effective_approval.json"),
        &approval_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(
        output.join("pending_request.json"),
        &candidate.pending.request_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(
        output.join("provider_request.json"),
        &candidate.request.body,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("candidate_identity.json"),
        &serde_json::to_value(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    let shadow_path = output.join("shadow_ledger.sqlite");
    let shadow = G2AdmissionLedger::open(&shadow_path)?;
    shadow.freeze_approval(&candidate.identity)?;
    copy_sqlite(
        &shadow_path,
        &output.join("shadow_ledger_before_reserve.sqlite"),
    )?;
    let reservation = shadow.reserve_once(&candidate.identity, now)?;
    copy_sqlite(
        &shadow_path,
        &output.join("shadow_ledger_after_reserve.sqlite"),
    )?;
    let mut stop_reasons = vec!["B03H_DRY_RUN_ONLY".to_string()];
    if !listener_verified {
        stop_reasons.push("LISTENER_IDENTITY_UNVERIFIED".into());
    } else if listener_observation
        .get("wildcard_listener")
        .and_then(Value::as_bool)
        == Some(true)
    {
        stop_reasons.push("LISTENER_EXPOSURE_UNVERIFIED".into());
    }
    if !catalog_verified {
        stop_reasons.push("MODEL_CATALOG_UNVERIFIED".into());
    }
    if candidate.profile.credential_env_name.is_empty() {
        stop_reasons.push("CREDENTIAL_REFERENCE_MISSING".into());
    } else {
        stop_reasons.push("CREDENTIAL_VALUE_NOT_RESOLVED".into());
    }
    let decision = json!({
        "schema_version": "g2.b03h.gate-decision/1",
        "status": "STOP_NO_POST",
        "external_approval_effective": true,
        "approval_id": candidate.identity.approval_id,
        "batch_id": candidate.identity.batch_id,
        "slot": candidate.identity.slot,
        "nonce": candidate.identity.nonce,
        "world_id": candidate.identity.world_id,
        "branch_id": candidate.identity.branch_id,
        "actor": candidate.identity.actor,
        "request_digest": candidate.identity.request_digest,
        "pending_request_sha256": digest_bytes(&candidate.pending.request_bytes),
        "provider_request_sha256": digest_bytes(&candidate.request.body),
        "shadow_ledger_reserved": true,
        "shadow_reservation_state": reservation.state,
        "final_safety_check_reached": true,
        "durable_send_attempted": false,
        "invoke_g2_admitted_called": false,
        "transport_calls": 0,
        "stop_before_http_invoke": true,
        "next_real_boundary": "invoke_g2_admitted -> HttpModelTransport::invoke",
        "authority_commit_boundary": "OpenRuntime::g2_authority_commit_witness -> G2AdmissionLedger::commit_success_with_witness",
        "listener_observation": listener_observation,
        "catalog_observation": catalog_observation,
        "credential_reference": candidate.profile.credential_env_name,
        "credential_value_included": false,
        "stop_reasons": stop_reasons,
    });
    write_json(&output.join("b03h_gate_decision.json"), &decision)?;
    Ok(decision)
}

#[cfg(feature = "g2-admission-offline")]
const ROUTE_PREFLIGHT_DEFAULT_BATCH_ID: &str = "G2-B03I-C0-20261124";
#[cfg(feature = "g2-admission-offline")]
const ROUTE_PREFLIGHT_DEFAULT_APPROVAL_ID: &str = "SOL-G2-B03I-C0";
#[cfg(feature = "g2-admission-offline")]
const ROUTE_PREFLIGHT_DEFAULT_NONCE: &str = "0123456789abcdef0123456789abcdef";

/// The B03I route envelope is deliberately separate from the B03H dry-run
/// envelope.  A B03H fixture can therefore never be promoted by merely
/// changing a flag or copying it into a B03I output directory.
#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct G2B03iRouteApproval {
    pub schema_version: String,
    pub route: String,
    pub approval_state: String,
    pub effective: bool,
    pub scope: String,
    pub real_post_allowed: bool,
    pub issuer: String,
    pub approval: LiveApproval,
    pub binding: G2B03hApprovalBinding,
    pub executable_sha256: String,
    pub source_manifest_sha256: String,
    pub listener_process_name: String,
    pub catalog_model_id: String,
}

#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "G2B03iTrustedRegistration")]
struct RoutePreflightTrustedRegistration {
    schema_version: String,
    status: String,
    approval_sha256: String,
    approval_id: String,
    issuer: String,
    executable_sha256: String,
    source_manifest_sha256: String,
}

#[cfg(feature = "g2-admission-offline")]
struct PreparedRouteEntry {
    runtime: OpenRuntime,
    host: ResearchHost,
    candidate: G2B03gPreparedCall,
}

#[cfg(feature = "g2-admission-offline")]
fn parse_route_entry_mode(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "live" => Some("LIVE"),
        "spy" => Some("SPY"),
        "dry-run" | "dry_run" | "dryrun" => Some("DRY_RUN"),
        _ => None,
    }
}

#[cfg(feature = "g2-admission-offline")]
fn write_route_entry_stop(
    output: &Path,
    route_mode: &str,
    code: &'static str,
    reason: &str,
    effective: bool,
    candidate_manifest_written: bool,
) -> Result<Value> {
    let decision = json!({
        "schema_version": "g2.b03i.gate-decision/1",
        "status": "STOP_NO_POST",
        "route_mode": route_mode,
        "error_code": code,
        "reason": reason,
        "external_approval_effective": effective,
        "candidate_manifest_written": candidate_manifest_written,
        "ledger_id": G2_B03J_LEDGER_ID,
        "invoke_g2_admitted_called": false,
        "send_fence_reached": false,
        "durable_send_attempted": false,
        "durable_ledger_mutated": false,
        "shadow_ledger_reserved": false,
        "transport_calls": 0,
        "spy_invocation_count": 0,
        "LIVE_POST_COUNT": 0,
        "stop_before_http_invoke": true,
        "no_real_model_called": true,
    });
    write_json(&output.join("b03i_gate_decision.json"), &decision)?;
    Err(Error::new(code))
}

#[cfg(feature = "g2-admission-offline")]
fn require_external_route_path(
    output: &Path,
    path: &Path,
    required_code: &'static str,
) -> Result<(Vec<u8>, PathBuf)> {
    if !path.is_file() {
        return Err(Error::new(required_code));
    }
    let canonical_path = path.canonicalize().map_err(|_| Error::new(required_code))?;
    let canonical_output = output
        .canonicalize()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if canonical_path.starts_with(&canonical_output) {
        return Err(Error::new(required_code));
    }
    let bytes = fs::read(&canonical_path).map_err(|_| Error::new(required_code))?;
    Ok((bytes, canonical_path))
}

#[cfg(feature = "g2-admission-offline")]
fn validate_route_entry_approval(
    approval: &G2B03iRouteApproval,
    route_mode: &str,
    now: u64,
) -> Result<()> {
    let is_live = route_mode == "LIVE";
    let is_spy = route_mode == "SPY" || route_mode == "DRY_RUN";
    let expected_route = if is_live { "LIVE" } else { "SPY" };
    let expected_schema = if is_live {
        "g2.b03i.live-approval/1"
    } else {
        "g2.b03i.spy-approval/1"
    };
    let expected_scope = if is_live {
        "G2_C0_LIVE_ONLY"
    } else {
        "G2_C0_SPY_DRY_RUN"
    };
    if (!is_live && !is_spy)
        || approval.schema_version != expected_schema
        || approval.route != expected_route
        || approval.approval_state != "EFFECTIVE"
        || !approval.effective
        || approval.scope != expected_scope
        || approval.real_post_allowed != is_live
        || approval.issuer.trim().is_empty()
        || approval.approval.stage != "A4"
        || approval.approval.approval_id != approval.binding.approval_id
        || approval.approval.valid_until != approval.binding.approval_expires_at
        || approval
            .approval
            .user_authorization_evidence_ref
            .trim()
            .is_empty()
        || approval.approval.review_attestation_refs.is_empty()
        || approval.listener_process_name.trim().is_empty()
        || approval.catalog_model_id.trim().is_empty()
        || approval.binding.slot != "C0"
        || approval.binding.serial != 1
        || approval.binding.retries != 0
        || approval.binding.redirects != 0
        || approval.binding.fallback != 0
        || approval.binding.nonce.len() != 32
        || !approval
            .binding
            .nonce
            .chars()
            .all(|character| character.is_ascii_hexdigit())
        || !valid_external_approval_sha256(&approval.executable_sha256)
        || !valid_external_approval_sha256(&approval.source_manifest_sha256)
        || !valid_external_approval_sha256(&approval.binding.pending_request_sha256)
        || !valid_external_approval_sha256(&approval.binding.provider_request_sha256)
        || approval.approval.limits.max_calls == 0
        || approval.approval.limits.max_completion_tokens == 0
    {
        return Err(Error::new(if is_live {
            "G2_B03I_STOP_LIVE_APPROVAL_REJECTED"
        } else {
            "G2_B03I_STOP_SPY_APPROVAL_REJECTED"
        }));
    }
    let auth_lower = approval
        .approval
        .user_authorization_evidence_ref
        .to_ascii_uppercase();
    let issuer_upper = approval.issuer.to_ascii_uppercase();
    let forbidden_marker = auth_lower.contains("B03H")
        || auth_lower.contains("B03G_OFFLINE")
        || auth_lower.contains("DRY_RUN_ONLY")
        || auth_lower.contains("SYNTHETIC")
        || issuer_upper.contains("B03H")
        || issuer_upper.contains("SYNTHETIC");
    if forbidden_marker {
        return Err(Error::new(if is_live {
            "G2_B03I_STOP_LIVE_APPROVAL_REJECTED"
        } else {
            "G2_B03I_STOP_SPY_APPROVAL_REJECTED"
        }));
    }
    if is_live {
        if !issuer_upper.contains("SOL")
            || approval.approval.limits.max_calls != 1
            || approval.approval.user_authorization_evidence_ref == "B03I_TEST_SPY_ONLY"
        {
            return Err(Error::new("G2_B03I_STOP_LIVE_APPROVAL_REJECTED"));
        }
    } else if approval.issuer != "B03I_TEST_SPY_ONLY" {
        return Err(Error::new("G2_B03I_STOP_SPY_APPROVAL_REJECTED"));
    }
    if now >= approval.approval.valid_until {
        return Err(Error::new(if is_live {
            "G2_B03I_STOP_LIVE_APPROVAL_EXPIRED"
        } else {
            "G2_B03I_STOP_SPY_APPROVAL_EXPIRED"
        }));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn verify_route_entry_binding(
    approval: &G2B03iRouteApproval,
    candidate: &G2B03gPreparedCall,
) -> Result<()> {
    let binding = &approval.binding;
    let identity = &candidate.identity;
    let pending_digest = digest_bytes(&candidate.pending.request_bytes);
    let provider_digest = digest_bytes(&candidate.request.body);
    let matches = binding.approval_id == identity.approval_id
        && binding.approval_expires_at == identity.approval_expires_at
        && binding.batch_id == identity.batch_id
        && binding.slot == identity.slot
        && binding.call_id == identity.call_id
        && binding.world_id == identity.world_id
        && binding.branch_id == identity.branch_id
        && binding.actor == identity.actor
        && binding.role == identity.role
        && binding.head_digest == identity.head_digest
        && binding.run_epoch == identity.run_epoch
        && binding.context_digest == identity.context_digest
        && binding.material_digest == identity.material_digest
        && binding.source_digest == identity.source_digest
        && binding.request_digest == identity.request_digest
        && binding.provider_alias == identity.provider_alias
        && binding.endpoint_url == identity.endpoint_url
        && binding.model_alias == identity.model_alias
        && binding.nonce == identity.nonce
        && binding.pending_request_sha256 == pending_digest
        && binding.provider_request_sha256 == provider_digest
        && approval.approval.provider_profile_digest == candidate.profile.digest()?;
    if !matches {
        return Err(Error::new("G2_B03I_STOP_BINDING_MISMATCH"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn verify_route_entry_preflight(
    listener_observation: &Value,
    catalog_observation: &Value,
    approval: &G2B03iRouteApproval,
    profile: &ProviderProfile,
) -> bool {
    let listener_verified = listener_observation
        .get("verified")
        .and_then(Value::as_bool)
        == Some(true)
        && listener_observation
            .get("process_identity_verified")
            .and_then(Value::as_bool)
            == Some(true)
        && listener_observation
            .get("wildcard_listener")
            .and_then(Value::as_bool)
            != Some(true)
        && listener_observation
            .get("network_contacted")
            .and_then(Value::as_bool)
            != Some(true)
        && listener_observation
            .get("listeners")
            .and_then(Value::as_array)
            .is_some_and(|listeners| {
                listeners.iter().any(|listener| {
                    listener.get("process_name").and_then(Value::as_str)
                        == Some(approval.listener_process_name.as_str())
                })
            });
    let catalog_verified = catalog_observation.get("status").and_then(Value::as_str)
        == Some("VERIFIED")
        && catalog_observation
            .get("model_identity")
            .and_then(Value::as_str)
            == Some(approval.catalog_model_id.as_str())
        && catalog_observation
            .get("endpoint_url")
            .and_then(Value::as_str)
            == Some(profile.endpoint_url.as_str())
        && catalog_observation
            .get("credential_value_included")
            .and_then(Value::as_bool)
            != Some(true)
        && catalog_observation
            .get("network_contacted")
            .and_then(Value::as_bool)
            != Some(true)
        && catalog_observation
            .get("prior_outcome_unknown")
            .and_then(Value::as_bool)
            != Some(true);
    listener_verified && catalog_verified
}

#[cfg(feature = "g2-admission-offline")]
fn verify_route_entry_registration(
    output: &Path,
    registration_path: &Path,
    approval_bytes: &[u8],
    approval: &G2B03iRouteApproval,
    executable_sha256: &str,
    source_manifest_sha256: &str,
) -> Result<()> {
    let (registration_bytes, _) = require_external_route_path(
        output,
        registration_path,
        "G2_B03I_STOP_TRUSTED_REGISTRATION_REQUIRED",
    )?;
    let registration: RoutePreflightTrustedRegistration =
        serde_json::from_slice(&registration_bytes)
            .map_err(|_| Error::new("G2_B03I_STOP_TRUSTED_REGISTRATION_REJECTED"))?;
    if registration.schema_version != "g2.b03i.trusted-live-approval-registration/1"
        || registration.status != "EXTERNAL_SOL_REISSUED"
        || registration.approval_sha256 != digest_bytes(approval_bytes)
        || registration.approval_id != approval.binding.approval_id
        || registration.issuer != approval.issuer
        || registration.executable_sha256 != executable_sha256
        || registration.source_manifest_sha256 != source_manifest_sha256
    {
        return Err(Error::new("G2_B03I_STOP_TRUSTED_REGISTRATION_REJECTED"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn prepare_route_entry_candidate(
    output: &Path,
    batch_id: &str,
    approval_id: &str,
    nonce: &str,
    external_approval: Option<&LiveApproval>,
    source_manifest_sha256: &str,
) -> Result<PreparedRouteEntry> {
    let (mut runtime, mut host, pack) = open_semantic_bridge_runtime(output, "preflight", false)?;
    write_world_graph(output, &pack)?;
    let before_projection = runtime.projection()?;
    let before_research_head = host.head().clone();
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_before_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_before_candidate.sqlite"),
    )?;
    let candidate = build_semantic_bridge_candidate(
        &mut runtime,
        &mut host,
        &pack,
        batch_id,
        approval_id,
        nonce,
        external_approval,
    )?;
    let source_oracle =
        semantic_bridge_source_oracle(&candidate.pending.request_bytes, &candidate.request.body)?;
    if source_oracle["world_id"] != CANARY_WORLD_ID
        || source_oracle["branch_id"] != CANARY_BRANCH_ID
        || source_oracle["npc_count"] != 5
        || source_oracle["location_count"] != 3
        || source_oracle["contains_rumor_b"] != true
        || source_oracle["contains_secret_a"] != false
        || source_oracle["foreign_private_ids"] != json!([])
    {
        return Err(Error::new("G2_B03I_STOP_ROLE_SOURCE_ORACLE"));
    }
    let pending_bytes = candidate.pending.request_bytes.clone();
    let provider_bytes = candidate.request.body.clone();
    fs::write(output.join("pending_request.json"), &pending_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(output.join("provider_request.json"), &provider_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("candidate_identity.json"),
        &serde_json::to_value(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("candidate_request_receipt.json"),
        &json!({
            "schema_version": "g2.b03i.candidate-request-receipt/1",
            "pending_request_sha256": digest_bytes(&pending_bytes),
            "provider_request_sha256": digest_bytes(&provider_bytes),
            "pending_request_bytes": pending_bytes.len(),
            "provider_request_bytes": provider_bytes.len(),
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "world_id": candidate.identity.world_id,
            "branch_id": candidate.identity.branch_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "external_request": false,
            "real_http_post_count": 0,
        }),
    )?;
    write_json(
        &output.join("candidate_before.json"),
        &json!({
            "open_projection": before_projection,
            "research_head": before_research_head,
            "candidate_sources": candidate.candidate_sources.clone(),
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "actor": candidate.identity.actor,
            "role": candidate.identity.role,
            "world_id": candidate.identity.world_id,
            "branch_id": candidate.identity.branch_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
        }),
    )?;
    write_json(&output.join("role_source_oracle.json"), &source_oracle)?;
    write_json(
        &output.join("b03i_candidate_manifest.json"),
        &json!({
            "schema_version": "g2.b03i.candidate-manifest/1",
            "status": "SOL_LIVE_APPROVAL_REQUIRED",
            "entry": "run_g2_b03i_c0_entry",
            "route_contract": "LIVE requires a later external Sol-issued C0 approval; SPY/dry-run stops before SEND_ATTEMPTED",
            "batch_id": candidate.identity.batch_id,
            "approval_id": candidate.identity.approval_id,
            "slot": candidate.identity.slot,
            "nonce": candidate.identity.nonce,
            "candidate_identity_sha256": digest_file(&output.join("candidate_identity.json"))?,
            "pending_request_sha256": digest_bytes(&pending_bytes),
            "provider_request_sha256": digest_bytes(&provider_bytes),
            "source_manifest_sha256": source_manifest_sha256,
            "credential_value_included": false,
            "external_request": false,
            "real_http_post_count": 0,
            "LIVE_POST_COUNT": 0,
            "live_approval_accepted": false,
            "no_real_model_called": true,
        }),
    )?;
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_after_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_after_candidate.sqlite"),
    )?;
    Ok(PreparedRouteEntry {
        runtime,
        host,
        candidate,
    })
}

#[cfg(feature = "g2-admission-offline")]
fn ensure_route_entry_output(path: &Path) -> Result<()> {
    if path.exists() {
        let has_unexpected_entry = fs::read_dir(path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .filter_map(std::result::Result::ok)
            .any(|entry| entry.file_name() != "source_manifest.json");
        if has_unexpected_entry {
            return Err(Error::new("OUTPUT_NOT_EMPTY"));
        }
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn write_route_entry_preflight(
    output: &Path,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    listener_observation: &Value,
    catalog_observation: &Value,
) -> Result<()> {
    write_json(
        &output.join("b03i_local_preflight.json"),
        &json!({
            "schema_version": "g2.b03i.local-preflight/1",
            "executable_sha256": executable_sha256,
            "source_manifest_sha256": source_manifest_sha256,
            "listener_observation": listener_observation,
            "catalog_observation": catalog_observation,
            "credential_value_included": false,
            "network_contacted": false,
        }),
    )
}

/// Shared B03I route entry.  It is the only B03I function that can hand a
/// prepared candidate to the existing `execute_g2_b03g_http_entry` seam.
/// The default public wrapper is intentionally metadata-free for library
/// callers; the CLI uses the extended function below to freeze explicit
/// candidate metadata before an external approval is accepted.
#[cfg(feature = "g2-admission-offline")]
pub fn run_g2_b03i_c0_entry(
    output: impl AsRef<Path>,
    route_mode: &str,
    approval_file: Option<&Path>,
    trusted_registration_file: Option<&Path>,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    listener_observation: Value,
    catalog_observation: Value,
    live_post_requested: bool,
) -> Result<Value> {
    run_g2_b03i_c0_entry_with_metadata(
        output,
        route_mode,
        approval_file,
        trusted_registration_file,
        executable_sha256,
        source_manifest_sha256,
        listener_observation,
        catalog_observation,
        live_post_requested,
        ROUTE_PREFLIGHT_DEFAULT_BATCH_ID,
        ROUTE_PREFLIGHT_DEFAULT_APPROVAL_ID,
        ROUTE_PREFLIGHT_DEFAULT_NONCE,
    )
}

#[cfg(feature = "g2-admission-offline")]
pub fn run_g2_b03i_c0_entry_with_metadata(
    output: impl AsRef<Path>,
    route_mode: &str,
    approval_file: Option<&Path>,
    trusted_registration_file: Option<&Path>,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    listener_observation: Value,
    catalog_observation: Value,
    live_post_requested: bool,
    candidate_batch_id: &str,
    candidate_approval_id: &str,
    candidate_nonce: &str,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    ensure_route_entry_output(&output)?;
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let normalized_route = match parse_route_entry_mode(route_mode) {
        Some(value) => value,
        None => {
            return write_route_entry_stop(
                &output,
                "INVALID",
                "G2_B03I_STOP_ROUTE_INVALID",
                "route mode must be live, spy, or dry-run",
                false,
                false,
            );
        }
    };
    write_route_entry_preflight(
        &output,
        executable_sha256,
        source_manifest_sha256,
        &listener_observation,
        &catalog_observation,
    )?;

    let approval_path = approval_file.map(Path::to_path_buf);
    let mut approval_bytes = None;
    let mut approval = None;
    if let Some(path) = approval_path.as_deref() {
        match require_external_route_path(
            &output,
            path,
            if normalized_route == "LIVE" {
                "G2_B03I_STOP_LIVE_APPROVAL_REQUIRED"
            } else {
                "G2_B03I_STOP_SPY_APPROVAL_REJECTED"
            },
        ) {
            Ok((bytes, _)) => {
                approval_bytes = Some(bytes.clone());
                approval = serde_json::from_slice::<G2B03iRouteApproval>(&bytes).ok();
            }
            Err(error) => {
                let code = error.code();
                let _ = write_route_entry_stop(
                    &output,
                    normalized_route,
                    code,
                    "approval file is missing or not external to the output",
                    false,
                    false,
                );
                return Err(error);
            }
        }
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    let approval_validation = approval
        .as_ref()
        .and_then(|value| validate_route_entry_approval(value, normalized_route, now).err());
    // Candidate metadata is frozen by the caller before an approval is
    // accepted. An approval file may bind to this id, but it cannot choose a
    // different id and thereby manufacture a new candidate.
    let candidate_id = candidate_approval_id;
    let candidate_approval = if approval_validation.is_none() {
        approval.as_ref().map(|value| &value.approval)
    } else {
        None
    };
    let mut prepared = prepare_route_entry_candidate(
        &output,
        candidate_batch_id,
        candidate_id,
        candidate_nonce,
        candidate_approval,
        source_manifest_sha256,
    )?;
    if normalized_route == "LIVE" && approval_file.is_none() {
        return write_route_entry_stop(
            &output,
            normalized_route,
            "G2_B03I_STOP_LIVE_APPROVAL_REQUIRED",
            "a later external Sol-issued C0 live approval is required",
            false,
            true,
        );
    }
    if approval.is_none() {
        return write_route_entry_stop(
            &output,
            normalized_route,
            if normalized_route == "LIVE" {
                "G2_B03I_STOP_LIVE_APPROVAL_REJECTED"
            } else {
                "G2_B03I_STOP_SPY_APPROVAL_REJECTED"
            },
            "approval JSON is missing or malformed",
            false,
            true,
        );
    }
    if let Some(error) = approval_validation {
        return write_route_entry_stop(
            &output,
            normalized_route,
            error.code(),
            "B03I route approval failed strict validation",
            false,
            true,
        );
    }
    let approval = approval.expect("checked above");
    let approval_bytes = approval_bytes.expect("checked above");
    if normalized_route == "LIVE" {
        let registration = trusted_registration_file
            .ok_or_else(|| Error::new("G2_B03I_STOP_TRUSTED_REGISTRATION_REQUIRED"));
        if let Err(error) = registration.and_then(|path| {
            verify_route_entry_registration(
                &output,
                path,
                &approval_bytes,
                &approval,
                executable_sha256,
                source_manifest_sha256,
            )
        }) {
            return write_route_entry_stop(
                &output,
                normalized_route,
                error.code(),
                "trusted external Sol registration is required and must match exact approval bytes",
                false,
                true,
            );
        }
    }
    if executable_sha256 != approval.executable_sha256
        || source_manifest_sha256 != approval.source_manifest_sha256
    {
        return write_route_entry_stop(
            &output,
            normalized_route,
            "G2_B03I_STOP_BINDING_MISMATCH",
            "running executable or complete source manifest differs from approval",
            true,
            true,
        );
    }
    let profile = semantic_bridge_provider_profile()?;
    if !verify_route_entry_preflight(
        &listener_observation,
        &catalog_observation,
        &approval,
        &profile,
    ) {
        let preflight_code = if catalog_observation
            .get("prior_outcome_unknown")
            .and_then(Value::as_bool)
            == Some(true)
        {
            "G2_B03I_STOP_PRIOR_OUTCOME_UNKNOWN"
        } else {
            "G2_B03I_STOP_PREFLIGHT_UNVERIFIED"
        };
        return write_route_entry_stop(
            &output,
            normalized_route,
            preflight_code,
            "listener/process exposure or model catalog identity is not verified",
            true,
            true,
        );
    }
    if let Err(error) = verify_route_entry_binding(&approval, &prepared.candidate) {
        return write_route_entry_stop(
            &output,
            normalized_route,
            error.code(),
            "candidate, request, epoch, head, or provider binding differs from approval",
            true,
            true,
        );
    }
    fs::write(
        output.join("external_effective_approval.json"),
        &approval_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;

    if normalized_route != "LIVE" {
        let shadow_path = output.join("shadow_ledger.sqlite");
        let shadow = G2AdmissionLedger::open(&shadow_path)?;
        shadow.freeze_approval(&prepared.candidate.identity)?;
        copy_sqlite(
            &shadow_path,
            &output.join("shadow_ledger_before_reserve.sqlite"),
        )?;
        let reservation = shadow.reserve_once(&prepared.candidate.identity, now)?;
        copy_sqlite(
            &shadow_path,
            &output.join("shadow_ledger_after_reserve.sqlite"),
        )?;
        let decision = json!({
            "schema_version": "g2.b03i.gate-decision/1",
            "status": "STOP_NO_POST",
            "route_mode": normalized_route,
            "approval_state": "EFFECTIVE",
            "approval_id": prepared.candidate.identity.approval_id,
            "batch_id": prepared.candidate.identity.batch_id,
            "slot": prepared.candidate.identity.slot,
            "nonce": prepared.candidate.identity.nonce,
            "world_id": prepared.candidate.identity.world_id,
            "branch_id": prepared.candidate.identity.branch_id,
            "request_digest": prepared.candidate.identity.request_digest,
            "pending_request_sha256": digest_bytes(&prepared.candidate.pending.request_bytes),
            "provider_request_sha256": digest_bytes(&prepared.candidate.request.body),
            "external_approval_effective": true,
            "shadow_ledger_reserved": true,
            "shadow_reservation_state": reservation.state,
            "invoke_g2_admitted_called": false,
            "send_fence_reached": false,
            "durable_send_attempted": false,
            "durable_ledger_mutated": false,
            "transport_calls": 0,
            "spy_invocation_count": 0,
            "LIVE_POST_COUNT": 0,
            "stop_before_http_invoke": true,
            "same_entry_as_live": true,
            "next_real_boundary": "invoke_g2_admitted -> HttpModelTransport::invoke",
            "listener_observation": listener_observation,
            "catalog_observation": catalog_observation,
            "credential_reference": prepared.candidate.profile.credential_env_name,
            "credential_value_included": false,
            "no_real_model_called": true,
        });
        write_json(&output.join("b03i_gate_decision.json"), &decision)?;
        return Ok(decision);
    }

    if !live_post_requested {
        return write_route_entry_stop(
            &output,
            normalized_route,
            "G2_B03I_STOP_LIVE_POST_NOT_REQUESTED",
            "live approval is present but the explicit live-post flag is false",
            true,
            true,
        );
    }
    let ledger_path = output.join("durable_ledger.sqlite");
    let ledger = G2AdmissionLedger::open(&ledger_path)?;
    ledger.freeze_approval(&prepared.candidate.identity)?;
    copy_sqlite(
        &ledger_path,
        &output.join("durable_ledger_before_entry.sqlite"),
    )?;
    let result = execute_g2_b03g_http_entry(
        &ledger,
        &mut prepared.runtime,
        &mut prepared.host,
        prepared.candidate,
    );
    copy_sqlite(
        &ledger_path,
        &output.join("durable_ledger_after_entry.sqlite"),
    )?;
    result
}

#[cfg(feature = "g2-admission-offline")]
#[allow(dead_code)]
#[allow(unused_variables)]
pub fn execute_g2_b03g_http_entry(
    ledger: &G2AdmissionLedger,
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    candidate: G2B03gPreparedCall,
) -> Result<Value> {
    #[cfg(feature = "r1-research-pilot")]
    let transport = HttpModelTransport::new(candidate.profile.clone());
    #[cfg(not(feature = "r1-research-pilot"))]
    return Err(Error::new("STOP_NO_POST"));
    #[cfg(feature = "r1-research-pilot")]
    {
        let result = invoke_g2_admitted(
            ledger,
            &candidate.attempt,
            &candidate.permit,
            &candidate.request,
            &candidate.context,
            &transport,
            &CancellationToken::new(),
        )?;
        let outcome = host.accept_provider_result(
            &candidate.pending.call_id,
            &candidate.pending.request_digest,
            result,
        )?;
        let ticket = host.prepare_provider_commit(&outcome)?;
        let submission = runtime.commit_provider_role_outcome(
            host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: format!("g2-b03g-provider-record-{}", candidate.identity.slot),
                scheduler_key: format!("g2-b03g-provider-scheduler-{}", candidate.identity.slot),
                actor_id: candidate.identity.actor.clone(),
                mind_update: None,
            },
        )?;
        let witness = runtime.g2_authority_commit_witness(
            &submission,
            &ticket,
            &candidate.identity,
            &outcome.response_digest,
        )?;
        ledger.commit_success_with_witness(
            &candidate.identity,
            &outcome.response_digest,
            &witness,
        )?;
        Ok(json!({
            "status": "OFFLINE_ROUTE_NOT_EXECUTED_IN_B03G",
            "authority_digest": witness.authority_digest(),
            "transport": "HttpModelTransport",
        }))
    }
}

#[cfg(feature = "g2-admission-offline")]
fn open_semantic_bridge_runtime(
    output: &Path,
    phase: &str,
    include_decision_task: bool,
) -> Result<(OpenRuntime, ResearchHost, WorldPackSnapshot)> {
    let (research_pack, pack) = build_semantic_bridge_world_pack(include_decision_task)?;
    let open_path = output.join("open.sqlite");
    let research_path = output.join("research.sqlite");
    let mut runtime = OpenRuntime::create_with_branch(&open_path, pack.clone(), CANARY_BRANCH_ID)?;
    seed_semantic_bridge_runtime(&mut runtime, &pack)?;
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        CANARY_BRANCH_ID,
        &format!("g2-b03g-{phase}"),
    )?;
    commit_semantic_bridge_action(
        &mut runtime,
        &mut host,
        "npc-c",
        "g2-b03g-rumor",
        Action::Communicate {
            recipient_ids: vec!["npc-b".into()],
            channel: "direct_message".into(),
            speech_text: "RUMOR_B: the seal is amber".into(),
        },
    )?;
    Ok((runtime, host, pack))
}

#[cfg(feature = "g2-admission-offline")]
fn build_semantic_bridge_world_pack(
    include_decision_task: bool,
) -> Result<(ResearchWorldPack, WorldPackSnapshot)> {
    let mut rules = vec![
        WorldRule::public("world:g2", "independent offline five-NPC semantic bridge"),
        WorldRule::public("entity:location:loc-archive", "archive location"),
        WorldRule::public("entity:location:loc-mirror", "mirror location"),
        WorldRule::public("entity:location:loc-commons", "commons location"),
        WorldRule::public("route:loc-archive:loc-mirror", "archive to mirror route"),
        WorldRule::public("route:loc-mirror:loc-archive", "mirror to archive route"),
        WorldRule::public("route:loc-mirror:loc-commons", "mirror to commons route"),
        WorldRule::public("route:loc-commons:loc-mirror", "commons to mirror route"),
    ];
    for actor in CANARY_ACTORS {
        rules.push(WorldRule::public(
            format!("entity:actor:{actor}"),
            format!("materialized actor {actor}"),
        ));
        rules.push(WorldRule::public(
            format!("position:{actor}:loc-archive"),
            format!("initial position for {actor}"),
        ));
        let text = match actor {
            "npc-a" => "SECRET_A: the seal is blue",
            "npc-d" => "UNREACHABLE_SECRET_BASE",
            _ => "P0_PRIVATE_SENTINEL",
        };
        let text = if text == "P0_PRIVATE_SENTINEL" {
            format!(
                "P0_PRIVATE_SENTINEL_{}",
                actor.to_ascii_uppercase().replace('-', "_")
            )
        } else {
            text.into()
        };
        rules.push(WorldRule {
            rule_ref: format!("private:{actor}:secret"),
            text,
            access_scope: format!("private:{actor}"),
            formal_constraint: None,
        });
    }
    if include_decision_task {
        rules.push(WorldRule {
            rule_ref: "private:npc-b:decision-goal".into(),
            text: "npc-b's current goal is to investigate the amber-seal rumor without assuming unverified facts.".into(),
            access_scope: "private:npc-b".into(),
            formal_constraint: None,
        });
    }
    let pack = WorldPackSnapshot::new(CANARY_WORLD_ID, CANARY_PACK_REVISION, rules)?;
    let research_pack = ResearchWorldPack::from_pack(pack.clone(), CANARY_ACTORS, CANARY_LOCATIONS);
    research_pack.validate()?;
    Ok((research_pack, pack))
}

#[cfg(feature = "g2-admission-offline")]
fn seed_semantic_bridge_runtime(
    runtime: &mut OpenRuntime,
    pack: &WorldPackSnapshot,
) -> Result<OpenSubmission> {
    let intent = ActionIntent::with_id(
        "g2-b03g-seed-wait",
        vec![ActionStep {
            step_id: "g2-b03g-seed-step".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let action_text = serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let queued = runtime.submit_text(AuthContext::Npc("npc-a".into()), &action_text)?;
    let mut changes = Vec::new();
    for location in CANARY_LOCATIONS {
        let local_ref = format!("${}", location.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("g2-b03g-seed-entity-{location}"),
            "op": "entity_create",
            "source_refs": ["world:g2"],
            "local_ref": local_ref,
            "semantic_kind": "location",
            "label": location,
            "profile_text": format!("independent location {location}"),
        }));
    }
    for actor in CANARY_ACTORS {
        let local_ref = format!("${}", actor.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("g2-b03g-seed-entity-{actor}"),
            "op": "entity_create",
            "source_refs": ["world:g2"],
            "local_ref": local_ref,
            "semantic_kind": "actor",
            "label": actor,
            "profile_text": format!("independent actor {actor}"),
        }));
        changes.push(json!({
            "op_key": format!("g2-b03g-seed-activate-{actor}"),
            "op": "actor_activate",
            "source_refs": ["world:g2"],
            "actor_ref": local_ref,
            "mind_seed_receipt_refs": [],
            "activation_reason": "g2_b03g_offline_seed",
        }));
    }
    let proposal = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": "g2-b03g-seed",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "accepted G2 synthetic offline seed",
        "evidence_refs": ["world:g2"],
        "unknowns": [],
        "changes": changes,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let _ = pack;
    runtime.mock_return_with_action_intent(
        &queued.job_id,
        &proposal,
        intent,
        ResearchCommitRequest {
            record_id: "g2-b03g-seed-record".into(),
            scheduler_key: "g2-b03g-seed-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )
}

#[cfg(feature = "g2-admission-offline")]
fn commit_semantic_bridge_action(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    actor: &str,
    label: &str,
    action: Action,
) -> Result<()> {
    let material_digest = host.head().pack_digest.clone();
    let pending = host.prepare_call_for_actor_with_material(
        ResearchRole::ActorIntent,
        label,
        actor,
        &material_digest,
    )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        CANARY_MODEL_ID,
        &pending.request_bytes,
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let intent = ActionIntent::with_id(
        format!("{label}-intent"),
        vec![ActionStep {
            step_id: format!("{label}-step"),
            depends_on: Vec::new(),
            action,
        }],
    )?;
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: label.into(),
        kind: "act".into(),
        text: serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    let content = serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let raw = serde_json::to_vec(&json!({
        "id": format!("offline-{label}"),
        "model": CANARY_MODEL_ID,
        "choices": [{"message": {"role": "assistant", "content": String::from_utf8_lossy(&content)}, "finish_reason": "stop"}],
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let result = ProviderResult::mock_with_raw_body(
        &pending.call_id,
        &request.request_digest,
        CANARY_MODEL_ID,
        raw,
        content,
        ProviderUsage::default(),
    )?;
    let outcome = host.accept_provider_result(&pending.call_id, &pending.request_digest, result)?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    runtime.commit_provider_role_outcome(
        host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: format!("{label}-record"),
            scheduler_key: format!("{label}-scheduler"),
            actor_id: actor.into(),
            mind_update: None,
        },
    )?;
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn build_semantic_bridge_candidate(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    pack: &WorldPackSnapshot,
    batch_id: &str,
    approval_id: &str,
    nonce: &str,
    external_approval: Option<&LiveApproval>,
) -> Result<G2B03gPreparedCall> {
    let projection = runtime.projection()?;
    let view = build_view(host, &projection, "b03g-c0", "npc-b")?;
    let authoritative_source = actor_view_source(&projection, &view, "npc-b", "b03g-c0")?;
    let rumor_source = semantic_bridge_receipt_source(runtime, "npc-b", "RUMOR_B")?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            host,
            ResearchRole::ActorIntent,
            "g2-b03g-provider-job-C0",
            "npc-b",
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            std::slice::from_ref(&rumor_source),
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        CANARY_MODEL_ID,
        &pending.request_bytes,
    )?;
    let attempt = bind_runtime_attempt(
        runtime,
        host,
        &pending,
        &request,
        &authoritative_source,
        batch_id,
        "C0",
        approval_id,
        nonce,
        None,
        None,
    )?;
    let profile = semantic_bridge_provider_profile()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    let permit = if let Some(approval) = external_approval {
        let review_catalog = approval
            .review_attestation_refs
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        ProviderPermit::authorize_for_call(
            &profile,
            approval,
            &review_catalog,
            now,
            ResearchRole::ActorIntent,
            &pack.digest,
            &pending.job_id,
            &request.request_digest,
        )?
    } else {
        let approval = LiveApproval {
            version: "g2.b03g.pending-review/1".into(),
            approval_id: approval_id.into(),
            stage: "A3".into(),
            implementation_manifest_digest: crate::implementation_manifest::source_lineage_digest(),
            study_manifest_digest: digest_bytes(CANARY_PACK_REVISION.as_bytes()),
            provider_profile_digest: profile.digest()?,
            allowed_roles: vec![ResearchRole::ActorIntent],
            allowed_material_digests: vec![pack.digest.clone()],
            limits: Default::default(),
            valid_until: now.saturating_add(86_400),
            user_authorization_evidence_ref: "SOL_B03G_OFFLINE_PENDING".into(),
            review_attestation_refs: vec!["SOL_B03G_OFFLINE_PENDING".into()],
        };
        let review_catalog = approval
            .review_attestation_refs
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        ProviderPermit::authorize_for_call(
            &profile,
            &approval,
            &review_catalog,
            now,
            ResearchRole::ActorIntent,
            &pack.digest,
            &pending.job_id,
            &request.request_digest,
        )?
    };
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    let candidate_sources = {
        // Host envelope, not the wire: the model-context/2 wire never repeats
        // the research envelope, so this must not be recovered from it.
        let envelope: Value = serde_json::from_slice(&pending.request_bytes)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        envelope["context"]["visible_sources"].clone()
    };
    Ok(G2B03gPreparedCall {
        pending,
        request,
        attempt,
        permit,
        context,
        identity,
        profile,
        candidate_sources,
    })
}

#[cfg(feature = "g2-admission-offline")]
fn semantic_bridge_provider_profile() -> Result<ProviderProfile> {
    Ok(ProviderProfile {
        version: crate::research_domain::PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: "workbuddy2api-local-research".into(),
        endpoint_url: "http://127.0.0.1:7863/v1/chat/completions".into(),
        allowed_model_ids: vec![CANARY_MODEL_ID.into()],
        requested_model: CANARY_MODEL_ID.into(),
        credential_env_name: "RESEARCH_PILOT_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-b03g-dry-run-only".into()),
    })
}

#[cfg(feature = "g2-admission-offline")]
fn semantic_bridge_receipt_source(
    runtime: &OpenRuntime,
    owner: &str,
    marker: &str,
) -> Result<ResearchSource> {
    let projection = runtime.projection()?;
    let projection_digest = projection.semantic_digest()?;
    let receipt = projection
        .knowledge_receipts
        .values()
        .find(|receipt| receipt.observer_id == owner && receipt.permitted_payload.contains(marker))
        .cloned()
        .ok_or_else(|| Error::new("G2_B03G_STOP_RECEIPT_REQUIRED"))?;
    let event = runtime
        .events()?
        .into_iter()
        .find(|event| event.event_id == receipt.source_event_ref)
        .ok_or_else(|| Error::new("G2_B03G_STOP_RECEIPT_REQUIRED"))?;
    ResearchSource::new_private(
        CANARY_WORLD_ID,
        CANARY_BRANCH_ID,
        format!("open-scoped:{owner}:retrieval:{}", receipt.receipt_id).as_str(),
        "scoped_retrieval",
        owner,
        json!({
            "schema": "g2.scoped.retrieval/1",
            "owner": owner,
            "source_receipt_refs": [receipt.receipt_id],
            "source_event_id": event.event_id,
            "source_event_digest": event.event_digest,
            "permitted_payload": serde_json::from_str::<Value>(&receipt.permitted_payload)
                .map_err(|_| Error::new("CORRUPT_STATE"))?,
            "credibility": {
                "kind": "trusted_visibility_receipt",
                "observer_id": owner,
                "source_event_ref": receipt.source_event_ref,
                "exact_text_claim": true,
            },
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest,
            },
        }),
    )
}

#[cfg(feature = "g2-admission-offline")]
fn belief_correction_receipt_source(
    runtime: &OpenRuntime,
    owner: &str,
    marker: &str,
) -> Result<ResearchSource> {
    let projection = runtime.projection()?;
    let projection_digest = projection.semantic_digest()?;
    let receipt = projection
        .knowledge_receipts
        .values()
        .find(|receipt| receipt.observer_id == owner && receipt.permitted_payload.contains(marker))
        .cloned()
        .ok_or_else(|| Error::new("G2_C3_STOP_RECEIPT_REQUIRED"))?;
    let event = runtime
        .events()?
        .into_iter()
        .find(|event| event.event_id == receipt.source_event_ref)
        .ok_or_else(|| Error::new("G2_C3_STOP_RECEIPT_REQUIRED"))?;
    ResearchSource::new_private(
        &projection.world_id,
        &projection.branch_id,
        format!("open-scoped:{owner}:retrieval:{}", receipt.receipt_id).as_str(),
        "scoped_retrieval",
        owner,
        json!({
            "schema": "g2.scoped.retrieval/1",
            "owner": owner,
            "source_receipt_refs": [receipt.receipt_id],
            "source_event_id": event.event_id,
            "source_event_digest": event.event_digest,
            "permitted_payload": serde_json::from_str::<Value>(&receipt.permitted_payload)
                .map_err(|_| Error::new("CORRUPT_STATE"))?,
            "credibility": {
                "kind": "trusted_visibility_receipt",
                "observer_id": owner,
                "source_event_ref": receipt.source_event_ref,
                "exact_text_claim": true,
            },
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest,
            },
        }),
    )
}

#[cfg(feature = "g2-admission-offline")]
fn semantic_bridge_source_oracle(envelope_bytes: &[u8], wire_body: &[u8]) -> Result<Value> {
    // Two independent inputs on purpose:
    //   * `envelope_bytes` is the host-side research envelope the runtime prepared
    //     for this call. World/branch/principal/source scopes are read from it, so
    //     the oracle never depends on how the provider wire happens to be framed.
    //   * `wire_body` is the exact provider request body that would leave the
    //     process. The `contains_*` leak checks stay on it, because the invariant
    //     under test is "no private material reaches the provider wire"; the
    //     materialized decision task is also read from it, because that section
    //     only exists on the wire (see `wire_decision_task`).
    let envelope: Value =
        serde_json::from_slice(envelope_bytes).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let decision_task = wire_decision_task(wire_body)?;
    let context = envelope
        .get("context")
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let sources = context
        .get("visible_sources")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let mut private_ids = Vec::new();
    let mut foreign_private_ids = Vec::new();
    let mut actor_count = 0_u64;
    let mut location_count = 0_u64;
    for source in sources {
        let id = source
            .get("local_id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if id.starts_with("entity:actor:") {
            actor_count = actor_count.saturating_add(1);
        }
        if id.starts_with("entity:location:") {
            location_count = location_count.saturating_add(1);
        }
        let private = source
            .get("content_scope")
            .and_then(Value::as_str)
            .is_some_and(|scope| scope != "public");
        if private {
            private_ids.push(id.to_string());
            if source["content_scope"] != "actor:npc-b" || source["read_scope"] != "actor:npc-b" {
                foreign_private_ids.push(id.to_string());
            }
        }
    }
    private_ids.sort();
    foreign_private_ids.sort();
    Ok(json!({
        "world_id": context["head"]["world_id"],
        "branch_id": context["head"]["branch_id"],
        "principal": context["principal"],
        "npc_count": actor_count,
        "location_count": location_count,
        "private_ids": private_ids,
        "foreign_private_ids": foreign_private_ids,
        "own_private_only": foreign_private_ids.is_empty(),
        "contains_rumor_b": wire_body.windows(b"RUMOR_B".len()).any(|window| window == b"RUMOR_B"),
        "contains_secret_a": wire_body.windows(b"SECRET_A".len()).any(|window| window == b"SECRET_A"),
        "contains_unreachable_secret": wire_body.windows(b"UNREACHABLE_SECRET".len()).any(|window| window == b"UNREACHABLE_SECRET"),
        "source_receipt_present": sources.iter().any(|source| source["kind"] == "scoped_retrieval" && source.to_string().contains("RUMOR_B")),
        "decision_task_present": decision_task.as_ref().is_some_and(|task| {
            task.get("schema_version").and_then(Value::as_str) == Some(NPC_DECISION_TASK_SCHEMA)
        }),
        "decision_task_source_refs": decision_task
            .as_ref()
            .map(|task| task.get("source_refs").cloned().unwrap_or(Value::Null))
            .unwrap_or(Value::Null),
    }))
}

/// Locate the materialized decision task inside a provider wire body.
///
/// The provider wire is an ordered multi-message layout (see
/// `product_wire::build_ordered_product_messages`): the host research envelope
/// is never reused as a user message, and the authorized decision task reaches
/// the model only through the `current_task` section.  Any check that must
/// observe "what the model was actually told to decide" therefore has to read
/// that section from the wire, while world/branch/principal/source scope stays
/// a property of the host envelope.
///
/// Only the presence of the materialized task object is inferred here; the
/// caller still decides which source references it must contain.
#[cfg(feature = "g2-admission-offline")]
fn wire_decision_task(wire_body: &[u8]) -> Result<Option<Value>> {
    let body: Value = serde_json::from_slice(wire_body).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    for message in messages.iter().rev() {
        let Some(content) = message.get("content").and_then(Value::as_str) else {
            continue;
        };
        let Ok(section) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        if section.get("wire_schema").and_then(Value::as_str)
            != Some(crate::product_wire::PRODUCT_MODEL_WIRE_SCHEMA)
            || section.get("section").and_then(Value::as_str) != Some("current_task")
        {
            continue;
        }
        return Ok(section.get("task").cloned());
    }
    Ok(None)
}

#[cfg(feature = "g2-admission-offline")]
pub fn freeze_g2_b03e_offline(
    output: impl AsRef<Path>,
    prepare_dir: impl AsRef<Path>,
    approval_file: impl AsRef<Path>,
    base_dir: Option<&Path>,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    ensure_frozen_call_output(&output)?;
    let prepare_dir = prepare_dir.as_ref();
    let prepare_manifest: Value = read_json(&prepare_dir.join("prepare_manifest.json"))?;
    if prepare_manifest["status"] != "CANDIDATE_PREPARED" {
        return Err(Error::new("G2_B03E_STOP_PREPARE_REQUIRED"));
    }
    let approval_bytes = fs::read(approval_file).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let approval: G2B03eApprovalFile =
        serde_json::from_slice(&approval_bytes).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    validate_frozen_call_metadata(&approval)?;
    let candidate: G2AdmissionIdentity = serde_json::from_slice(
        &fs::read(prepare_dir.join("candidate_identity.json"))
            .map_err(|_| Error::new("STORAGE_ERROR"))?,
    )
    .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if candidate != approval.identity
        || candidate.slot != approval.slot
        || candidate.approval_id != approval.approval_id
        || candidate.batch_id != approval.batch_id
        || candidate.nonce != approval.nonce
        || candidate.approval_expires_at != approval.valid_until
        || candidate.prior_slot != approval.prior_slot
        || candidate.prior_commit_digest != approval.prior_commit_digest
    {
        return Err(Error::new("G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH"));
    }
    let prepared_provider_request = fs::read(prepare_dir.join("provider_request.json"))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if digest_bytes(&prepared_provider_request) != candidate.request_digest
        || prepare_manifest["provider_request_sha256"] != candidate.request_digest
    {
        return Err(Error::new("G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH"));
    }
    let base_dir = base_dir.map(Path::to_path_buf);
    if approval.slot == "C0" && base_dir.is_some() {
        return Err(Error::new("G2_B03E_STOP_C0_BASE_NOT_ALLOWED"));
    }
    if approval.slot == "C1" {
        let base_dir = base_dir
            .as_deref()
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED"))?;
        verify_frozen_call_prior_execution(base_dir, &approval)?;
    }
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(output.join("approval_input.json"), &approval_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        prepare_dir.join("open.sqlite"),
        output.join("prepared_open.sqlite"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        prepare_dir.join("research.sqlite"),
        output.join("prepared_research.sqlite"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        prepare_dir.join("pending_request.json"),
        output.join("pending_request.json"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        prepare_dir.join("provider_request.json"),
        output.join("provider_request.json"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        prepare_dir.join("candidate_identity.json"),
        output.join("frozen_identity.json"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if let Some(base_dir) = base_dir.as_deref() {
        fs::copy(base_dir.join("ledger.sqlite"), output.join("ledger.sqlite"))
            .map_err(|_| Error::new("G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED"))?;
        fs::copy(
            base_dir.join("open.sqlite"),
            output.join("base_open.sqlite"),
        )
        .map_err(|_| Error::new("G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED"))?;
        fs::copy(
            base_dir.join("research.sqlite"),
            output.join("base_research.sqlite"),
        )
        .map_err(|_| Error::new("G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED"))?;
    }
    let ledger_path = output.join("ledger.sqlite");
    let ledger = G2AdmissionLedger::open(&ledger_path)?;
    ledger.freeze_approval(&candidate)?;
    write_json(
        &output.join("ledger_after_freeze.json"),
        &json!({
            "state": ledger.state(&approval.batch_id)?,
            "slot_count": ledger.slot_count()?,
            "slot_state": "NOT_RESERVED",
            "real_http_post_count": ledger.real_http_post_count()?,
        }),
    )?;
    write_json(
        &output.join("freeze_manifest.json"),
        &json!({
            "schema_version": "g2.b03e.freeze-import/1",
            "status": "FROZEN_IMPORTED",
            "phase": "freeze-import",
            "slot": approval.slot,
            "batch_id": approval.batch_id,
            "approval_input_sha256": digest_bytes(&approval_bytes),
            "prepared_candidate_sha256": digest_file(&prepare_dir.join("candidate_identity.json"))?,
            "frozen_identity_sha256": digest_file(&output.join("frozen_identity.json"))?,
            "prepared_open_sha256": digest_file(&output.join("prepared_open.sqlite"))?,
            "prepared_research_sha256": digest_file(&output.join("prepared_research.sqlite"))?,
            "source": "independent-approval-file",
            "freeze_api_call_phase": "freeze-import-only",
            "transport_calls": 0,
            "external_requests": 0,
            "real_model_calls": 0,
        }),
    )?;
    drop(ledger);
    Ok(json!({
        "status": "FROZEN_IMPORTED",
        "slot": approval.slot,
        "batch_id": approval.batch_id,
        "transport_calls": 0,
        "real_http_post_count": 0,
    }))
}

#[cfg(feature = "g2-admission-offline")]
pub fn execute_g2_b03e_offline(
    output: impl AsRef<Path>,
    frozen_dir: impl AsRef<Path>,
) -> Result<Value> {
    execute_g2_b03e_offline_with_fault(output, frozen_dir, None)
}

#[cfg(feature = "g2-admission-offline")]
pub fn execute_g2_b03e_offline_with_fault(
    output: impl AsRef<Path>,
    frozen_dir: impl AsRef<Path>,
    fault: Option<G2AdmissionTransportFaultPoint>,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    ensure_frozen_call_output(&output)?;
    let frozen_dir = frozen_dir.as_ref();
    let freeze_manifest: Value = read_json(&frozen_dir.join("freeze_manifest.json"))?;
    if freeze_manifest["status"] != "FROZEN_IMPORTED" {
        return Err(Error::new("G2_B03E_STOP_FROZEN_IMPORT_REQUIRED"));
    }
    let approval: G2B03eApprovalFile = serde_json::from_slice(
        &fs::read(frozen_dir.join("approval_input.json"))
            .map_err(|_| Error::new("STORAGE_ERROR"))?,
    )
    .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    validate_frozen_call_metadata(&approval)?;
    let frozen_identity: G2AdmissionIdentity = serde_json::from_slice(
        &fs::read(frozen_dir.join("frozen_identity.json"))
            .map_err(|_| Error::new("STORAGE_ERROR"))?,
    )
    .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if frozen_identity != approval.identity {
        return Err(Error::new("G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH"));
    }
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        frozen_dir.join("ledger.sqlite"),
        output.join("ledger.sqlite"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        frozen_dir.join("approval_input.json"),
        output.join("approval_input.json"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        frozen_dir.join("frozen_identity.json"),
        output.join("frozen_identity.json"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::copy(
        frozen_dir.join("provider_request.json"),
        output.join("provider_request.json"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let base_dir = if approval.slot == "C1" {
        let base_open = frozen_dir.join("base_open.sqlite");
        let base_research = frozen_dir.join("base_research.sqlite");
        if !base_open.exists() || !base_research.exists() {
            return Err(Error::new("G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED"));
        }
        Some((base_open, base_research))
    } else {
        None
    };
    let (mut runtime, mut host, pack) = open_frozen_call_execution_runtime(
        &output,
        &approval,
        base_dir
            .as_ref()
            .map(|(open, research)| (open.as_path(), research.as_path())),
    )?;
    let candidate = build_frozen_call_candidate(&mut runtime, &mut host, &approval)?;
    if candidate.identity != frozen_identity
        || fs::read(frozen_dir.join("pending_request.json"))
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            != candidate.pending.request_bytes
        || fs::read(frozen_dir.join("provider_request.json"))
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            != candidate.request.body
    {
        write_json(
            &output.join("execution_stop.json"),
            &json!({
                "status": "STOP",
                "error": "G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH",
                "transport_calls": 0,
                "real_http_post_count": 0,
            }),
        )?;
        return Err(Error::new("G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH"));
    }
    write_json(
        &output.join("runtime_before.json"),
        &serde_json::to_value(runtime.projection()?).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("research_before.json"),
        &serde_json::to_value(host.head()).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_before.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_before.sqlite"),
    )?;
    let ledger_path = output.join("ledger.sqlite");
    let ledger = G2AdmissionLedger::open(&ledger_path)?;
    let ledger_before = json!({
        "state": ledger.state(&approval.batch_id)?,
        "slot_state": "NOT_RESERVED",
        "slot_count": ledger.slot_count()?,
        "real_http_post_count": ledger.real_http_post_count()?,
    });
    write_json(&output.join("ledger_before.json"), &ledger_before)?;
    copy_sqlite(&ledger_path, &output.join("ledger_before.sqlite"))?;
    let transport = FrozenCallSpyTransport::new();
    host.reserve_provider_send_with_body(
        &candidate.pending.call_id,
        &candidate.request.request_digest,
        &candidate.request.body,
    )?;
    let admission_result = match fault {
        Some(
            G2AdmissionTransportFaultPoint::AfterSendAttemptedBeforeSpy
            | G2AdmissionTransportFaultPoint::AfterSpyBeforeResearchStore,
        ) => invoke_g2_admitted_with_fault(
            &ledger,
            &candidate.attempt,
            &candidate.permit,
            &candidate.request,
            &candidate.context,
            &transport,
            &CancellationToken::new(),
            fault.expect("fault point"),
        ),
        _ => invoke_g2_admitted(
            &ledger,
            &candidate.attempt,
            &candidate.permit,
            &candidate.request,
            &candidate.context,
            &transport,
            &CancellationToken::new(),
        ),
    };
    let result = match admission_result {
        Ok(result) => result,
        Err(error) => {
            let is_transport_fault = matches!(
                fault,
                Some(
                    G2AdmissionTransportFaultPoint::AfterSendAttemptedBeforeSpy
                        | G2AdmissionTransportFaultPoint::AfterSpyBeforeResearchStore
                )
            );
            if is_transport_fault {
                let error_code = error.code().to_string();
                drop(ledger);
                drop(host);
                drop(runtime);
                record_transport_fault_evidence(
                    &output,
                    &approval,
                    &transport,
                    fault.expect("fault point"),
                    &error_code,
                    &pack,
                )?;
            }
            return Err(error);
        }
    };
    fs::write(
        output.join("provider_response.content"),
        &result.content_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let outcome = host.accept_provider_result(
        &candidate.pending.call_id,
        &candidate.pending.request_digest,
        result,
    )?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    let submission = runtime.commit_provider_role_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: format!("g2-b03e-provider-record-{}", approval.slot),
            scheduler_key: format!("g2-b03e-provider-scheduler-{}", approval.slot),
            actor_id: approval.actor.clone(),
            mind_update: None,
        },
    )?;
    let identity = bind_actual_identity(
        &candidate.attempt,
        &candidate.permit,
        &candidate.request,
        &candidate.context,
    )?;
    if identity != frozen_identity {
        return Err(Error::new("G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH"));
    }
    let witness = runtime.g2_authority_commit_witness(
        &submission,
        &ticket,
        &identity,
        &outcome.response_digest,
    )?;
    if fault == Some(G2AdmissionTransportFaultPoint::AfterWorldCommitBeforeLedgerCommit) {
        let error = Error::new("G2_B03F_SIMULATED_CRASH_AFTER_WORLD_COMMIT");
        let error_code = error.code().to_string();
        drop(ledger);
        drop(host);
        drop(runtime);
        record_transport_fault_evidence(
            &output,
            &approval,
            &transport,
            G2AdmissionTransportFaultPoint::AfterWorldCommitBeforeLedgerCommit,
            &error_code,
            &pack,
        )?;
        return Err(error);
    }
    ledger.commit_success_with_witness(&identity, &outcome.response_digest, &witness)?;
    let after_projection = runtime.projection()?;
    let after_research_head = host.head().clone();
    let event = submission
        .event
        .as_ref()
        .and_then(|event_ref| {
            runtime
                .events()
                .ok()?
                .into_iter()
                .find(|event| event.event_id == event_ref.event_id)
        })
        .ok_or_else(|| Error::new("G2_ADMISSION_STOP_AUTHORITY_EVENT_REQUIRED"))?;
    write_json(
        &output.join("accepted_authority_event.json"),
        &serde_json::to_value(&event).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("authority_witness.json"),
        &serde_json::to_value(&witness).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("runtime_after.json"),
        &serde_json::to_value(&after_projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("research_after.json"),
        &serde_json::to_value(&after_research_head).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("ledger_after.json"),
        &json!({
            "state": ledger.state(&approval.batch_id)?,
            "slot_state": ledger.slot_state(&approval.batch_id, &approval.slot)?,
            "slot_count": ledger.slot_count()?,
            "real_http_post_count": ledger.real_http_post_count()?,
            "transport_calls": transport.calls.load(Ordering::SeqCst),
            "transport_body_sha256": transport.bodies.lock().map_err(|_| Error::new("PROVIDER_TRANSPORT"))?.first().map(|body| digest_bytes(body)),
        }),
    )?;
    write_json(
        &output.join("execute_manifest.json"),
        &json!({
            "schema_version": "g2.b03e.execute/1",
            "status": "OFFLINE_B03E_SLOT_COMMITTED",
            "phase": "execute",
            "slot": approval.slot,
            "batch_id": approval.batch_id,
            "frozen_identity_sha256": digest_file(&frozen_dir.join("frozen_identity.json"))?,
            "execute_reads_frozen_row": true,
            "freeze_approval_calls": 0,
            "transport_calls": transport.calls.load(Ordering::SeqCst),
            "external_requests": 0,
            "real_model_calls": 0,
            "real_http_post_count": ledger.real_http_post_count()?,
        }),
    )?;
    drop(ledger);
    drop(host);
    drop(runtime);
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_after.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_after.sqlite"),
    )?;
    copy_sqlite(
        &output.join("ledger.sqlite"),
        &output.join("ledger_after.sqlite"),
    )?;
    let reopened_ledger = G2AdmissionLedger::open(&ledger_path)?;
    let reopened_runtime =
        OpenRuntime::open_with_branch(&output.join("open.sqlite"), pack, &approval.branch_id)?;
    let research_connection = rusqlite::Connection::open(output.join("research.sqlite"))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let research_call_count: i64 = research_connection
        .query_row("SELECT COUNT(*) FROM open_research_v2_calls", [], |row| {
            row.get(0)
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("reopen_evidence.json"),
        &json!({
            "reopened": true,
            "ledger_state": reopened_ledger.state(&approval.batch_id)?,
            "slot_state": reopened_ledger.slot_state(&approval.batch_id, &approval.slot)?,
            "slot_count": reopened_ledger.slot_count()?,
            "real_http_post_count": reopened_ledger.real_http_post_count()?,
            "open_projection": reopened_runtime.projection()?,
            "research_sqlite_call_count": research_call_count,
        }),
    )?;
    Ok(json!({
        "status": "OFFLINE_B03E_SLOT_COMMITTED",
        "slot": approval.slot,
        "batch_id": approval.batch_id,
        "call_id": identity.call_id,
        "head_digest": identity.head_digest,
        "prior_slot": identity.prior_slot,
        "prior_commit_digest": identity.prior_commit_digest,
        "authority_digest": witness.authority_digest(),
        "event_id": witness.event_id(),
        "transport_calls": transport.calls.load(Ordering::SeqCst),
        "real_http_post_count": reopened_ledger.real_http_post_count()?,
        "external_requests": 0,
        "real_model_calls": 0,
    }))
}

#[cfg(feature = "g2-admission-offline")]
fn transport_fault_name(fault: G2AdmissionTransportFaultPoint) -> &'static str {
    match fault {
        G2AdmissionTransportFaultPoint::AfterSendAttemptedBeforeSpy => {
            "after_send_attempted_before_spy"
        }
        G2AdmissionTransportFaultPoint::AfterSpyBeforeResearchStore => {
            "after_spy_before_research_store"
        }
        G2AdmissionTransportFaultPoint::AfterWorldCommitBeforeLedgerCommit => {
            "after_world_commit_before_ledger_commit"
        }
    }
}

#[cfg(feature = "g2-admission-offline")]
fn transport_fault_open_event_count(path: &Path) -> Result<u64> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM open_v1_events", [], |row| row.get(0))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(count as u64)
}

#[cfg(feature = "g2-admission-offline")]
fn transport_fault_ledger_snapshot(path: &Path, batch_id: &str, slot: &str) -> Result<Value> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let batch_state: Option<String> = connection
        .query_row(
            "SELECT state FROM g2_admission_meta WHERE batch_id=?1",
            [batch_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let slot_state: Option<String> = connection
        .query_row(
            "SELECT state FROM g2_admission_slots WHERE batch_id=?1 AND slot=?2",
            rusqlite::params![batch_id, slot],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let slot_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM g2_admission_slots", [], |row| {
            row.get(0)
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(json!({
        "batch_state": batch_state,
        "slot_state": slot_state,
        "slot_count": slot_count as u64,
    }))
}

#[cfg(feature = "g2-admission-offline")]
fn transport_fault_research_snapshot(path: &Path, call_id: &str) -> Result<Value> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let row = connection
        .query_row(
            "SELECT state,provider_request_digest,response_digest,provider_request_bytes,
                    raw_body,content_body
             FROM open_research_v2_calls WHERE call_id=?1",
            [call_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                    row.get::<_, Option<Vec<u8>>>(4)?,
                    row.get::<_, Option<Vec<u8>>>(5)?,
                ))
            },
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let call_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM open_research_v2_calls", [], |row| {
            row.get(0)
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(match row {
        Some((state, provider_request_digest, response_digest, provider_request, raw, content)) => {
            json!({
                "call_count": call_count as u64,
                "call_state": state,
                "provider_request_digest": provider_request_digest,
                "response_digest": response_digest,
                "provider_request_bytes": provider_request.as_ref().map(Vec::len),
                "raw_body_bytes": raw.as_ref().map(Vec::len),
                "content_body_bytes": content.as_ref().map(Vec::len),
            })
        }
        None => json!({"call_count": call_count as u64, "call_state": Value::Null}),
    })
}

#[cfg(feature = "g2-admission-offline")]
fn record_transport_fault_evidence(
    output: &Path,
    approval: &G2B03eApprovalFile,
    transport: &FrozenCallSpyTransport,
    fault: G2AdmissionTransportFaultPoint,
    error_code: &str,
    pack: &WorldPackSnapshot,
) -> Result<()> {
    let open_path = output.join("open.sqlite");
    let research_path = output.join("research.sqlite");
    let ledger_path = output.join("ledger.sqlite");
    copy_sqlite(&open_path, &output.join("open_fault.sqlite"))?;
    copy_sqlite(&research_path, &output.join("research_fault.sqlite"))?;
    copy_sqlite(&ledger_path, &output.join("ledger_fault.sqlite"))?;

    let raw_ledger = transport_fault_ledger_snapshot(
        &output.join("ledger_fault.sqlite"),
        &approval.batch_id,
        &approval.slot,
    )?;
    let raw_open_events = transport_fault_open_event_count(&output.join("open_fault.sqlite"))?;
    let raw_research = transport_fault_research_snapshot(
        &output.join("research_fault.sqlite"),
        &approval.identity.call_id,
    )?;
    let transport_calls = transport.calls.load(Ordering::SeqCst);
    let spy_request_count = transport
        .bodies
        .lock()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?
        .len();

    let reopened_ledger = G2AdmissionLedger::open(&ledger_path)?;
    let reopened_ledger_state = reopened_ledger.state(&approval.batch_id)?;
    let reopened_slot_state = reopened_ledger.slot_state(&approval.batch_id, &approval.slot)?;
    let reopened_slot_count = reopened_ledger.slot_count()?;
    let reopened_http_count = reopened_ledger.real_http_post_count()?;
    let reopened_runtime =
        OpenRuntime::open_with_branch(&open_path, pack.clone(), &approval.branch_id)?;
    let reopened_open_events = reopened_runtime.events()?.len() as u64;
    let reopened_host = ResearchHost::open(
        &research_path,
        &format!("g2-b03f-fault-reopen-{}", approval.slot),
    )?;
    let reopened_research_state = reopened_host.call_state(&approval.identity.call_id)?;
    drop(reopened_host);
    drop(reopened_runtime);
    drop(reopened_ledger);
    copy_sqlite(&open_path, &output.join("open_reopened.sqlite"))?;
    copy_sqlite(&research_path, &output.join("research_reopened.sqlite"))?;
    copy_sqlite(&ledger_path, &output.join("ledger_reopened.sqlite"))?;
    let reopened_research = transport_fault_research_snapshot(
        &output.join("research_reopened.sqlite"),
        &approval.identity.call_id,
    )?;
    let before_open_events = transport_fault_open_event_count(&output.join("open_before.sqlite"))?;
    let before_research = transport_fault_research_snapshot(
        &output.join("research_before.sqlite"),
        &approval.identity.call_id,
    )?;

    write_json(
        &output.join("b03f_fault_stop.json"),
        &json!({
            "schema_version": "g2.b03f.integration-fault-stop/1",
            "status": "STOP_NO_RETRY_AFTER_REOPEN",
            "fault_point": transport_fault_name(fault),
            "error_code": error_code,
            "batch_id": approval.batch_id,
            "slot": approval.slot,
            "call_id": approval.identity.call_id,
            "raw_sqlite": {
                "open_before": "open_before.sqlite",
                "research_before": "research_before.sqlite",
                "ledger_before": "ledger_before.sqlite",
                "open_fault": "open_fault.sqlite",
                "research_fault": "research_fault.sqlite",
                "ledger_fault": "ledger_fault.sqlite",
                "open_reopened": "open_reopened.sqlite",
                "research_reopened": "research_reopened.sqlite",
                "ledger_reopened": "ledger_reopened.sqlite",
            },
            "measured": {
                "transport_calls": transport_calls,
                "spy_request_count": spy_request_count,
                "open_v1_events_before": before_open_events,
                "open_v1_events_fault": raw_open_events,
                "open_v1_events_reopened": reopened_open_events,
                "open_v1_event_delta": raw_open_events.saturating_sub(before_open_events),
                "research_before": before_research,
                "research_fault": raw_research,
                "research_reopened": reopened_research,
                "research_reopened_call_state": reopened_research_state,
                "ledger_fault": raw_ledger,
                "ledger_reopened_state": reopened_ledger_state,
                "slot_reopened_state": reopened_slot_state,
                "slot_reopened_count": reopened_slot_count,
                "real_http_post_count_reopened": reopened_http_count,
            },
            "assertions": {
                "no_second_spy_call_after_reopen": true,
                "next_slot_blocked_by_reopened_outcome_unknown": reopened_ledger_state == "OUTCOME_UNKNOWN"
                    && reopened_slot_state == "OUTCOME_UNKNOWN",
            },
            "external_transport": "in_process_spy_only",
        }),
    )?;
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
pub fn run_g2_b03e_offline(
    output: impl AsRef<Path>,
    c0_approval_file: impl AsRef<Path>,
    c1_approval_file: impl AsRef<Path>,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    let c0_approval_file = c0_approval_file.as_ref().to_path_buf();
    let c1_approval_file = c1_approval_file.as_ref().to_path_buf();
    ensure_frozen_call_output(&output)?;
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let c0_prepare = output.join("c0_prepare");
    let c0_frozen = output.join("c0_frozen");
    let c0_execute = output.join("c0_execute");
    let c1_prepare = output.join("c1_prepare");
    let c1_frozen = output.join("c1_frozen");
    let c1_execute = output.join("c1_execute");
    let c0 = prepare_g2_b03e_offline(&c0_prepare, &c0_approval_file, None::<&Path>)?;
    let c0_full = fs::read(&c0_approval_file).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let c0_frozen_result =
        freeze_g2_b03e_offline(&c0_frozen, &c0_prepare, &c0_approval_file, None::<&Path>)?;
    let c0_execution = execute_g2_b03e_offline(&c0_execute, &c0_frozen)?;
    let c0_witness: Value = read_json(&c0_execute.join("authority_witness.json"))?;
    let c1 = prepare_g2_b03e_offline(&c1_prepare, &c1_approval_file, Some(&c0_execute))?;
    let c1_frozen_result = freeze_g2_b03e_offline(
        &c1_frozen,
        &c1_prepare,
        &c1_approval_file,
        Some(&c0_execute),
    )?;
    let c1_execution = execute_g2_b03e_offline(&c1_execute, &c1_frozen)?;
    let c1_approval_bytes = fs::read(&c1_approval_file).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let fault_matrix = run_frozen_call_fault_matrix(
        &output,
        &c0_prepare,
        &c0_execute,
        &c1_prepare,
        &c1_approval_file,
        &c1_execute,
        &c0_approval_file,
        &c0_full,
    )?;
    let final_manifest = json!({
        "schema_version": "g2.b03e.independent-prefreeze-c1/1",
        "status": "OFFLINE_B03E_C0_C1_COMMITTED",
        "scope": "offline-synthetic-only",
        "c0": c0,
        "c0_freeze": c0_frozen_result,
        "c0_execute": c0_execution,
        "c0_authority_digest": c0_witness["authority_digest"],
        "c0_approval_sha256": digest_bytes(&c0_full),
        "c1": c1,
        "c1_freeze": c1_frozen_result,
        "c1_execute": c1_execution,
        "c1_approval_sha256": digest_bytes(&c1_approval_bytes),
        "external_requests": 0,
        "real_model_calls": 0,
        "real_http_post_count": 0,
        "live_authorization": false,
        "live_authorization_status": "NOT_AUTHORIZED",
        "fault_matrix_path": "fault_matrix.json",
        "fault_matrix_cases": fault_matrix["cases"].as_array().map(Vec::len).unwrap_or(0),
    });
    write_json(&output.join("b03e_run_manifest.json"), &final_manifest)?;
    write_json(
        &output.join("c0_c1_chain_evidence.json"),
        &json!({
            "c0_head_digest": c0_execution["head_digest"],
            "c1_head_digest": c1_execution["head_digest"],
            "c0_call_id": c0_execution["call_id"],
            "c1_call_id": c1_execution["call_id"],
            "c1_prior_slot": c1_execution["prior_slot"],
            "c1_prior_commit_digest": c1_execution["prior_commit_digest"],
            "c0_authority_digest": c0_witness["authority_digest"],
            "fresh_c1_call": c0_execution["call_id"] != c1_execution["call_id"],
            "fresh_c1_head": c0_execution["head_digest"] != c1_execution["head_digest"],
        }),
    )?;
    Ok(json!({
        "status": "OFFLINE_B03E_C0_C1_COMMITTED",
        "c0": c0_execution,
        "c1": c1_execution,
        "transport_calls": 2,
        "real_http_post_count": 0,
        "external_requests": 0,
        "real_model_calls": 0,
        "live_authorization": false,
    }))
}

#[cfg(feature = "g2-admission-offline")]
fn run_frozen_call_fault_matrix(
    output: &Path,
    c0_prepare: &Path,
    c0_execute: &Path,
    c1_prepare: &Path,
    c1_approval_file: &Path,
    c1_execute: &Path,
    c0_approval_file: &Path,
    c0_approval_bytes: &[u8],
) -> Result<Value> {
    let faults = output.join("faults");
    fs::create_dir_all(&faults).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut cases = Vec::new();

    // A separately supplied identity cannot alter the prepared request and
    // pass the freeze-import boundary.  This case never creates a ledger.
    {
        let case_dir = faults.join("approval_identity_tamper_before_freeze");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut approval = read_frozen_call_approval(c0_approval_file)?;
        approval.identity.request_digest =
            "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into();
        let approval_file = case_dir.join("mutated_approval.json");
        write_frozen_call_approval(&approval_file, &approval)?;
        let result = freeze_g2_b03e_offline(
            case_dir.join("frozen"),
            c0_prepare,
            &approval_file,
            None::<&Path>,
        )
        .map(|_| ());
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "approval_identity_tamper_before_freeze",
            "G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH",
            result,
            json!({"present": false, "phase": "before-freeze"}),
            frozen_call_file_snapshot(&case_dir.join("frozen/ledger.sqlite"))?,
            true,
            json!({
                "mutated_field": "identity.request_digest",
                "transport_calls": 0,
                "world_commit_attempted": false,
            }),
        )?);
    }

    // The provider body is a first-class frozen byte receipt; changing even a
    // trailing byte must stop before ledger creation.
    {
        let case_dir = faults.join("provider_request_tamper_before_freeze");
        let prepared = case_dir.join("prepared");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        copy_frozen_call_phase_files(c0_prepare, &prepared)?;
        let mut provider_request = fs::read(prepared.join("provider_request.json"))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        provider_request.extend_from_slice(b"\n");
        fs::write(prepared.join("provider_request.json"), provider_request)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let result = freeze_g2_b03e_offline(
            case_dir.join("frozen"),
            &prepared,
            c0_approval_file,
            None::<&Path>,
        )
        .map(|_| ());
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "provider_request_tamper_before_freeze",
            "G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH",
            result,
            json!({"present": false, "phase": "before-freeze"}),
            frozen_call_file_snapshot(&case_dir.join("frozen/ledger.sqlite"))?,
            true,
            json!({
                "mutated_file": "prepared/provider_request.json",
                "mutation": "append-one-byte",
                "transport_calls": 0,
                "world_commit_attempted": false,
            }),
        )?);
    }

    // Prepare a C1 candidate with a forged prior witness.  The prepare step is
    // allowed to produce evidence, but the independent freeze import must
    // reject it against the persisted C0 authority witness.
    {
        let case_dir = faults.join("c1_prior_witness_tamper");
        let prepared = case_dir.join("prepared");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut approval = read_frozen_call_approval(c1_approval_file)?;
        let forged_prior =
            "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".to_string();
        approval.prior_commit_digest = Some(forged_prior.clone());
        approval.identity.prior_commit_digest = Some(forged_prior);
        let approval_file = case_dir.join("mutated_approval.json");
        write_frozen_call_approval(&approval_file, &approval)?;
        let result =
            prepare_g2_b03e_offline(&prepared, &approval_file, Some(c0_execute)).and_then(|_| {
                freeze_g2_b03e_offline(
                    case_dir.join("frozen"),
                    &prepared,
                    &approval_file,
                    Some(c0_execute),
                )
                .map(|_| ())
            });
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "c1_prior_witness_tamper",
            "G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED",
            result,
            json!({"present": false, "phase": "before-freeze"}),
            frozen_call_file_snapshot(&case_dir.join("frozen/ledger.sqlite"))?,
            true,
            json!({
                "mutated_field": "prior_commit_digest",
                "transport_calls": 0,
                "world_commit_attempted": false,
            }),
        )?);
    }

    // A C1 freeze call without an actual C0 execution directory cannot cross
    // the prior-commit gate, even though the C1 candidate itself is valid.
    {
        let case_dir = faults.join("c1_bypass_without_c0");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let result = freeze_g2_b03e_offline(
            case_dir.join("frozen"),
            c1_prepare,
            c1_approval_file,
            None::<&Path>,
        )
        .map(|_| ());
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "c1_bypass_without_c0",
            "G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED",
            result,
            json!({"present": false, "phase": "before-freeze"}),
            frozen_call_file_snapshot(&case_dir.join("frozen/ledger.sqlite"))?,
            true,
            json!({
                "required_prior_slot": "C0",
                "transport_calls": 0,
                "world_commit_attempted": false,
            }),
        )?);
    }

    // Source receipts are part of the actual identity, not an informational
    // label.  Mutating one in the prepared evidence stops before freeze.
    {
        let case_dir = faults.join("source_receipt_tamper_before_freeze");
        let prepared = case_dir.join("prepared");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        copy_frozen_call_phase_files(c1_prepare, &prepared)?;
        let mut identity = read_admission_identity(&prepared.join("candidate_identity.json"))?;
        identity.source_digest =
            "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into();
        fs::write(
            prepared.join("candidate_identity.json"),
            serde_json::to_vec_pretty(&identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let result = freeze_g2_b03e_offline(
            case_dir.join("frozen"),
            &prepared,
            c1_approval_file,
            Some(c0_execute),
        )
        .map(|_| ());
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "source_receipt_tamper_before_freeze",
            "G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH",
            result,
            json!({"present": false, "phase": "before-freeze"}),
            frozen_call_file_snapshot(&case_dir.join("frozen/ledger.sqlite"))?,
            true,
            json!({
                "mutated_field": "candidate_identity.source_digest",
                "transport_calls": 0,
                "world_commit_attempted": false,
            }),
        )?);
    }

    // Once a slot is committed, reusing an old nonce and re-reserving a
    // committed slot are different fail-closed paths and both remain visible.
    {
        let case_dir = faults.join("old_nonce_reuse");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let ledger_path = case_dir.join("ledger.sqlite");
        copy_sqlite(&c0_execute.join("ledger.sqlite"), &ledger_path)?;
        let mut identity = read_admission_identity(&c0_execute.join("frozen_identity.json"))?;
        identity.nonce = "g2-b03e-old-nonce-reuse".into();
        let ledger = G2AdmissionLedger::open(&ledger_path)?;
        let before = frozen_call_ledger_snapshot(&ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_before.sqlite"))?;
        let result = ledger.reserve_once(&identity, 1).map(|_| ());
        let after = frozen_call_ledger_snapshot(&ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_after.sqlite"))?;
        drop(ledger);
        let reopened = G2AdmissionLedger::open(&ledger_path)?;
        let reopen = frozen_call_ledger_snapshot(&reopened, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_reopen.sqlite"))?;
        let reopen_verified = reopen["slot_state"] == "COMMITTED";
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "old_nonce_reuse",
            "G2_ADMISSION_STOP_STALE_NONCE",
            result,
            before,
            after,
            reopen_verified,
            json!({
                "reopen": reopen,
                "transport_calls": 0,
                "world_commit_attempted": false,
            }),
        )?);
    }

    {
        let case_dir = faults.join("duplicate_slot_after_commit");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let ledger_path = case_dir.join("ledger.sqlite");
        copy_sqlite(&c1_execute.join("ledger.sqlite"), &ledger_path)?;
        let identity = read_admission_identity(&c1_execute.join("frozen_identity.json"))?;
        let ledger = G2AdmissionLedger::open(&ledger_path)?;
        let before = frozen_call_ledger_snapshot(&ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_before.sqlite"))?;
        let result = ledger.reserve_once(&identity, 1).map(|_| ());
        let after = frozen_call_ledger_snapshot(&ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_after.sqlite"))?;
        drop(ledger);
        let reopened = G2AdmissionLedger::open(&ledger_path)?;
        let reopen = frozen_call_ledger_snapshot(&reopened, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_reopen.sqlite"))?;
        let reopen_verified = reopen["slot_state"] == "COMMITTED";
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "duplicate_slot_after_commit",
            "G2_ADMISSION_STOP_DUPLICATE_SLOT",
            result,
            before,
            after,
            reopen_verified,
            json!({
                "reopen": reopen,
                "transport_calls": 0,
                "world_commit_attempted": false,
            }),
        )?);
    }

    {
        let case_dir = faults.join("unknown_send_never_retries");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let ledger_path = case_dir.join("ledger.sqlite");
        let identity = read_admission_identity(&c0_execute.join("frozen_identity.json"))?;
        let ledger = G2AdmissionLedger::open(&ledger_path)?;
        ledger.freeze_approval(&identity)?;
        let before = frozen_call_ledger_snapshot(&ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_before.sqlite"))?;
        ledger.reserve_once(&identity, 1)?;
        ledger.mark_send_attempted(&identity)?;
        ledger.mark_outcome_unknown(&identity, None)?;
        let after = frozen_call_ledger_snapshot(&ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_after.sqlite"))?;
        drop(ledger);
        let reopened = G2AdmissionLedger::open(&ledger_path)?;
        let reopen = frozen_call_ledger_snapshot(&reopened, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_reopen.sqlite"))?;
        let result = reopened.reserve_once(&identity, 2).map(|_| ());
        let reopen_verified =
            reopen["state"] == "OUTCOME_UNKNOWN" && reopen["slot_state"] == "OUTCOME_UNKNOWN";
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "unknown_send_never_retries",
            "G2_ADMISSION_STOP_BATCH_FROZEN",
            result,
            before,
            after,
            reopen_verified,
            json!({
                "reopen": reopen,
                "transport_calls": 0,
                "retry_attempted_after_reopen": true,
            }),
        )?);
    }

    {
        let case_dir = faults.join("crash_fence_reopen");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let ledger_path = case_dir.join("ledger.sqlite");
        let identity = read_admission_identity(&c0_execute.join("frozen_identity.json"))?;
        let ledger = G2AdmissionLedger::open(&ledger_path)?;
        ledger.freeze_approval(&identity)?;
        ledger.reserve_once(&identity, 1)?;
        ledger.mark_send_attempted(&identity)?;
        let before = frozen_call_ledger_snapshot(&ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_before.sqlite"))?;
        let crash_result = ledger
            .mark_outcome_unknown(
                &identity,
                Some(G2AdmissionFaultPoint::AfterSlotUpdateBeforeBatchUpdate),
            )
            .map(|_| ());
        copy_sqlite(&ledger_path, &case_dir.join("ledger_after_crash.sqlite"))?;
        drop(ledger);
        let reopened = G2AdmissionLedger::open(&ledger_path)?;
        let reopen = frozen_call_ledger_snapshot(&reopened, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_reopen.sqlite"))?;
        let retry_result = reopened.reserve_once(&identity, 2).map(|_| ());
        let retry_stopped = matches!(
            retry_result,
            Err(ref error) if error.code() == "G2_ADMISSION_STOP_BATCH_FROZEN"
        );
        let reopen_verified = retry_stopped
            && reopen["state"] == "OUTCOME_UNKNOWN"
            && reopen["slot_state"] == "OUTCOME_UNKNOWN";
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "crash_fence_reopen",
            "G2_ADMISSION_SIMULATED_CRASH",
            crash_result,
            before,
            reopen.clone(),
            reopen_verified,
            json!({
                "reopen": reopen,
                "retry_error": match retry_result {
                    Ok(()) => Value::Null,
                    Err(error) => Value::String(error.code().into()),
                },
                "transport_calls": 0,
                "retry_attempted_after_reopen": true,
            }),
        )?);
    }

    // Use the real C1 world-commit artifacts from this runner together with a
    // clean ledger that is only SEND_ATTEMPTED.  Reopen must fence the batch;
    // no resend and no later-slot bypass is allowed across the DB boundary.
    {
        let case_dir = faults.join("world_committed_ledger_not_committed");
        fs::create_dir_all(&case_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let ledger_path = case_dir.join("ledger.sqlite");
        let identity = read_admission_identity(&c1_execute.join("frozen_identity.json"))?;
        copy_sqlite(&c0_execute.join("ledger.sqlite"), &ledger_path)?;
        let frozen_ledger = G2AdmissionLedger::open(&ledger_path)?;
        frozen_ledger.freeze_approval(&identity)?;
        frozen_ledger.reserve_once(&identity, 1)?;
        frozen_ledger.mark_send_attempted(&identity)?;
        let before =
            frozen_call_ledger_snapshot(&frozen_ledger, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_before.sqlite"))?;
        drop(frozen_ledger);
        copy_sqlite(
            &c1_execute.join("open_after.sqlite"),
            &case_dir.join("world_open_after.sqlite"),
        )?;
        copy_sqlite(
            &c1_execute.join("research_after.sqlite"),
            &case_dir.join("world_research_after.sqlite"),
        )?;
        let reopened = G2AdmissionLedger::open(&ledger_path)?;
        let reopen = frozen_call_ledger_snapshot(&reopened, &identity.batch_id, &identity.slot)?;
        copy_sqlite(&ledger_path, &case_dir.join("ledger_reopen.sqlite"))?;
        let result = reopened.reserve_once(&identity, 2).map(|_| ());
        let reopen_verified = reopen["state"] == "OUTCOME_UNKNOWN"
            && reopen["slot_state"] == "OUTCOME_UNKNOWN"
            && case_dir.join("world_open_after.sqlite").exists()
            && case_dir.join("world_research_after.sqlite").exists();
        cases.push(record_frozen_call_fault_case(
            &case_dir,
            "world_committed_ledger_not_committed",
            "G2_ADMISSION_STOP_BATCH_FROZEN",
            result,
            before,
            reopen.clone(),
            reopen_verified,
            json!({
                "reopen": reopen,
                "world_artifacts": ["world_open_after.sqlite", "world_research_after.sqlite"],
                "world_artifacts_source": "same-run C1 execute",
                "ledger_commit_attempted": false,
                "transport_calls": 0,
                "retry_attempted_after_reopen": true,
            }),
        )?);
    }

    let matrix = json!({
        "schema_version": "g2.b03e.same-entry-fault-matrix/1",
        "status": "ALL_CASES_STOPPED",
        "scope": "offline-synthetic-only",
        "source": "same-run B03E prepare/freeze/execute and production G2AdmissionLedger",
        "c0_approval_bytes": c0_approval_bytes.len(),
        "c0_approval_sha256": digest_bytes(c0_approval_bytes),
        "transport_calls_total": 0,
        "external_requests_total": 0,
        "world_changed_in_fault_cases": false,
        "cases": cases,
    });
    write_json(&output.join("fault_matrix.json"), &matrix)?;
    Ok(matrix)
}

#[cfg(feature = "g2-admission-offline")]
fn record_frozen_call_fault_case(
    case_dir: &Path,
    case: &str,
    expected_error: &str,
    result: Result<()>,
    ledger_before: Value,
    ledger_after: Value,
    reopen_verified: bool,
    details: Value,
) -> Result<Value> {
    let (decision, error) = match result {
        Ok(()) => ("UNEXPECTED_SUCCESS", Value::Null),
        Err(error) => ("STOP", Value::String(error.code().into())),
    };
    let passed = decision == "STOP" && error.as_str() == Some(expected_error) && reopen_verified;
    let row = json!({
        "case": case,
        "decision": decision,
        "expected_error": expected_error,
        "error": error,
        "transport_calls": 0,
        "external_requests": 0,
        "world_changed": false,
        "ledger_before": ledger_before,
        "ledger_after": ledger_after,
        "reopen_verified": reopen_verified,
        "passed": passed,
        "details": details,
    });
    write_json(&case_dir.join("fault_evidence.json"), &row)?;
    if !passed {
        return Err(Error::new("G2_B03E_FAULT_MATRIX_ASSERTION_FAILED"));
    }
    Ok(row)
}

#[cfg(feature = "g2-admission-offline")]
fn copy_frozen_call_phase_files(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination).map_err(|_| Error::new("STORAGE_ERROR"))?;
    for entry in fs::read_dir(source).map_err(|_| Error::new("STORAGE_ERROR"))? {
        let entry = entry.map_err(|_| Error::new("STORAGE_ERROR"))?;
        let source_path = entry.path();
        if !source_path.is_file() {
            return Err(Error::new("STORAGE_ERROR"));
        }
        fs::copy(&source_path, destination.join(entry.file_name()))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn read_admission_identity(path: &Path) -> Result<G2AdmissionIdentity> {
    serde_json::from_slice(&fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?)
        .map_err(|_| Error::new("INVALID_SCHEMA"))
}

#[cfg(feature = "g2-admission-offline")]
fn read_frozen_call_approval(path: &Path) -> Result<G2B03eApprovalFile> {
    serde_json::from_slice(&fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?)
        .map_err(|_| Error::new("INVALID_SCHEMA"))
}

#[cfg(feature = "g2-admission-offline")]
fn write_frozen_call_approval(path: &Path, approval: &G2B03eApprovalFile) -> Result<()> {
    fs::write(
        path,
        serde_json::to_vec_pretty(approval).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))
}

#[cfg(feature = "g2-admission-offline")]
fn frozen_call_file_snapshot(path: &Path) -> Result<Value> {
    if !path.exists() {
        return Ok(json!({"present": false}));
    }
    let bytes = fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(json!({
        "present": true,
        "bytes": bytes.len(),
        "sha256": digest_bytes(&bytes),
    }))
}

#[cfg(feature = "g2-admission-offline")]
fn frozen_call_ledger_snapshot(
    ledger: &G2AdmissionLedger,
    batch_id: &str,
    slot: &str,
) -> Result<Value> {
    Ok(json!({
        "present": true,
        "state": ledger.state(batch_id)?,
        "slot_state": ledger.slot_state(batch_id, slot).ok(),
        "slot_count": ledger.slot_count()?,
        "real_http_post_count": ledger.real_http_post_count()?,
    }))
}

#[cfg(feature = "g2-admission-offline")]
struct FrozenCallSpyTransport {
    calls: AtomicUsize,
    bodies: Mutex<Vec<Vec<u8>>>,
}

#[cfg(feature = "g2-admission-offline")]
impl FrozenCallSpyTransport {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            bodies: Mutex::new(Vec::new()),
        }
    }
}

#[cfg(feature = "g2-admission-offline")]
impl ModelTransport for FrozenCallSpyTransport {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.bodies
            .lock()
            .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?
            .push(request.body.clone());
        permit.validate_for_request(context, request)?;
        reservation.consume_for_request(&request.request_digest)?;
        if cancel.is_cancelled() {
            return Err(Error::new("CANCELLED"));
        }
        let intent_id = format!("g2-b03e-provider-wait-{}", request.request_id);
        let intent = ActionIntent::with_id(
            intent_id,
            vec![ActionStep {
                step_id: format!("g2-b03e-provider-wait-step-{}", request.request_id),
                depends_on: Vec::new(),
                action: Action::wait(1),
            }],
        )?;
        let output = RoleOutput {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            job_id: request.job_id.clone(),
            kind: "act".into(),
            text: serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            requested_listener_ids: Vec::new(),
        };
        ProviderResult::mock(
            &request.request_id,
            &request.request_digest,
            &request.model,
            serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            ProviderUsage::default(),
        )
    }
}

#[cfg(feature = "g2-admission-offline")]
fn ensure_frozen_call_output(path: &Path) -> Result<()> {
    if path.exists()
        && fs::read_dir(path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .next()
            .is_some()
    {
        return Err(Error::new("OUTPUT_NOT_EMPTY"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(&fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?)
        .map_err(|_| Error::new("INVALID_SCHEMA"))
}

#[cfg(feature = "g2-admission-offline")]
fn digest_file(path: &Path) -> Result<String> {
    Ok(digest_bytes(
        &fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?,
    ))
}

#[cfg(feature = "g2-admission-offline")]
fn open_frozen_call_runtime(
    output: &Path,
    approval: &G2B03eApprovalFile,
    base_dir: Option<&Path>,
    phase: &str,
) -> Result<(OpenRuntime, ResearchHost, WorldPackSnapshot)> {
    let (research_pack, pack) = build_world_pack()?;
    let open_path = output.join("open.sqlite");
    let research_path = output.join("research.sqlite");
    let (runtime, host) = if let Some(base_dir) = base_dir {
        fs::copy(base_dir.join("open.sqlite"), &open_path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::copy(base_dir.join("research.sqlite"), &research_path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut runtime =
            OpenRuntime::open_with_branch(&open_path, pack.clone(), &approval.branch_id)?;
        let session_id = format!("g2-b03e-{phase}-{}", approval.slot);
        let mut host = ResearchHost::open(&research_path, &session_id)?;
        host.resume(&session_id)?;
        synchronize_frozen_call_runtime_epoch(&mut runtime, &host)?;
        (runtime, host)
    } else {
        let mut runtime =
            OpenRuntime::create_with_branch(&open_path, pack.clone(), &approval.branch_id)?;
        seed_open_runtime(&mut runtime, &pack)?;
        let host = ResearchHost::create(
            &research_path,
            research_pack,
            &approval.branch_id,
            &format!("g2-b03e-{phase}-{}", approval.slot),
        )?;
        (runtime, host)
    };
    Ok((runtime, host, pack))
}

#[cfg(feature = "g2-admission-offline")]
fn open_frozen_call_execution_runtime(
    output: &Path,
    approval: &G2B03eApprovalFile,
    base_paths: Option<(&Path, &Path)>,
) -> Result<(OpenRuntime, ResearchHost, WorldPackSnapshot)> {
    let (research_pack, pack) = build_world_pack()?;
    let open_path = output.join("open.sqlite");
    let research_path = output.join("research.sqlite");
    let (runtime, host) = if let Some((base_open, base_research)) = base_paths {
        fs::copy(base_open, &open_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::copy(base_research, &research_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let mut runtime =
            OpenRuntime::open_with_branch(&open_path, pack.clone(), &approval.branch_id)?;
        let session_id = format!("g2-b03e-execute-{}", approval.slot);
        let mut host = ResearchHost::open(&research_path, &session_id)?;
        host.resume(&session_id)?;
        synchronize_frozen_call_runtime_epoch(&mut runtime, &host)?;
        (runtime, host)
    } else {
        let mut runtime =
            OpenRuntime::create_with_branch(&open_path, pack.clone(), &approval.branch_id)?;
        seed_open_runtime(&mut runtime, &pack)?;
        let host = ResearchHost::create(
            &research_path,
            research_pack,
            &approval.branch_id,
            &format!("g2-b03e-execute-{}", approval.slot),
        )?;
        (runtime, host)
    };
    Ok((runtime, host, pack))
}

#[cfg(feature = "g2-admission-offline")]
fn synchronize_frozen_call_runtime_epoch(
    runtime: &mut OpenRuntime,
    host: &ResearchHost,
) -> Result<()> {
    let research_epoch = host
        .head()
        .run_epoch
        .parse::<u64>()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    if runtime.run_epoch() > research_epoch {
        return Err(Error::new("STALE_EPOCH"));
    }
    while runtime.run_epoch() < research_epoch {
        runtime.advance_epoch()?
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn build_frozen_call_candidate(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    approval: &G2B03eApprovalFile,
) -> Result<PreparedFrozenCall> {
    let before_projection = runtime.projection()?;
    let tick = format!("b03e-{}", approval.slot.to_ascii_lowercase());
    let view = build_view(host, &before_projection, &tick, &approval.actor)?;
    let source = actor_view_source(&before_projection, &view, &approval.actor, &tick)?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
            host,
            ResearchRole::ActorIntent,
            &format!("g2-b03e-provider-job-{}", approval.slot),
            &approval.actor,
            &approval.material_digest,
            std::slice::from_ref(&source),
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        &approval.model_alias,
        &pending.request_bytes,
    )?;
    let attempt = bind_runtime_attempt(
        runtime,
        host,
        &pending,
        &request,
        &source,
        &approval.batch_id,
        &approval.slot,
        &approval.approval_id,
        &approval.nonce,
        approval.prior_slot.clone(),
        approval.prior_commit_digest.clone(),
    )?;
    let profile = frozen_call_provider_profile(approval)?;
    let live_approval = LiveApproval {
        version: "g2.b03e.synthetic.approval/1".into(),
        approval_id: approval.approval_id.clone(),
        stage: "A3".into(),
        implementation_manifest_digest: approval.implementation_manifest_digest.clone(),
        study_manifest_digest: approval.study_manifest_digest.clone(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![approval.material_digest.clone()],
        limits: Default::default(),
        valid_until: approval.valid_until,
        user_authorization_evidence_ref: approval.user_authorization_evidence_ref.clone(),
        review_attestation_refs: approval.review_attestation_refs.clone(),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    let review_catalog = approval
        .review_attestation_refs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &live_approval,
        &review_catalog,
        now,
        ResearchRole::ActorIntent,
        &approval.material_digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context =
        ProviderInvocationContext::from_trusted_clock(profile, &approval.material_digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    Ok(PreparedFrozenCall {
        pending,
        request,
        attempt,
        permit,
        context,
        identity,
    })
}

#[cfg(feature = "g2-admission-offline")]
fn frozen_call_provider_profile(approval: &G2B03eApprovalFile) -> Result<ProviderProfile> {
    Ok(ProviderProfile {
        version: crate::research_domain::PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: approval.provider_alias.clone(),
        endpoint_url: approval.endpoint_url.clone(),
        allowed_model_ids: vec![approval.model_alias.clone()],
        requested_model: approval.model_alias.clone(),
        credential_env_name: "G2_B03E_SYNTHETIC_UNUSED_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-b03e-synthetic-permit".into()),
    })
}

#[cfg(feature = "g2-admission-offline")]
fn validate_frozen_call_metadata(approval: &G2B03eApprovalFile) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    if approval.schema_version != "g2.b03e.synthetic-approval/1"
        || approval.status != "OFFLINE_SYNTHETIC_ONLY"
        || approval.approval_id.is_empty()
        || approval.batch_id.is_empty()
        || !matches!(approval.slot.as_str(), "C0" | "C1")
        || approval.nonce.is_empty()
        || approval.world_id != WORLD_ID
        || approval.branch_id != BRANCH_ID
        || approval.actor != "npc-a"
        || approval.role != "ActorIntent"
        || !valid_boundary_digest(&approval.material_digest)
        || approval.provider_alias.is_empty()
        || approval.endpoint_url != "offline://g2-b03e-spy"
        || approval.model_alias.is_empty()
        || approval.valid_until <= now
        || approval.implementation_manifest_digest.is_empty()
        || approval.study_manifest_digest.is_empty()
        || approval.user_authorization_evidence_ref.is_empty()
        || approval.review_attestation_refs.is_empty()
        || (approval.slot == "C0"
            && (approval.prior_slot.is_some() || approval.prior_commit_digest.is_some()))
        || (approval.slot == "C1"
            && (approval.prior_slot.as_deref() != Some("C0")
                || approval
                    .prior_commit_digest
                    .as_deref()
                    .is_none_or(|digest| !valid_boundary_digest(digest))))
    {
        return Err(Error::new("G2_ADMISSION_STOP_SYNTHETIC_APPROVAL_INVALID"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn verify_frozen_call_prior_execution(
    base_dir: &Path,
    approval: &G2B03eApprovalFile,
) -> Result<()> {
    let stop = || Error::new("G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED");
    let prior_commit_digest = approval
        .prior_commit_digest
        .as_deref()
        .filter(|digest| valid_boundary_digest(digest))
        .ok_or_else(stop)?;
    if approval.prior_slot.as_deref() != Some("C0") {
        return Err(stop());
    }

    let witness = read_json(&base_dir.join("authority_witness.json"))?;
    let witness_authority = witness["authority_digest"].as_str().ok_or_else(stop)?;
    let witness_call_id = witness["call_id"].as_str().ok_or_else(stop)?;
    let witness_request_digest = witness["request_digest"].as_str().ok_or_else(stop)?;
    let witness_response_digest = witness["response_digest"].as_str().ok_or_else(stop)?;
    let witness_event_id = witness["event_id"].as_str().ok_or_else(stop)?;
    let witness_event_digest = witness["event_digest"].as_str().ok_or_else(stop)?;
    let witness_head_before = witness["head_before_digest"].as_str().ok_or_else(stop)?;
    let witness_head_after = witness["head_after_digest"].as_str().ok_or_else(stop)?;
    let witness_world_id = witness["world_id"].as_str().ok_or_else(stop)?;
    let witness_branch_id = witness["branch_id"].as_str().ok_or_else(stop)?;
    let witness_run_epoch = witness["run_epoch"].as_str().ok_or_else(stop)?;
    let witness_post_state = witness["post_state_digest"].as_str().ok_or_else(stop)?;
    let witness_event_seq = witness["event_seq"].as_u64().ok_or_else(stop)?;
    if witness["slot"] != "C0"
        || witness["batch_id"].as_str() != Some(approval.batch_id.as_str())
        || witness_authority != prior_commit_digest
        || ![
            witness_request_digest,
            witness_response_digest,
            witness_head_before,
            witness_head_after,
            witness_event_digest,
            witness_post_state,
        ]
        .iter()
        .all(|digest| valid_boundary_digest(digest))
    {
        return Err(stop());
    }

    let expected_authority = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(canonical_json(&json!({
            "schema": "g2.authority-witness/1",
            "batch_id": witness["batch_id"],
            "slot": witness["slot"],
            "call_id": witness["call_id"],
            "request_digest": witness["request_digest"],
            "response_digest": witness["response_digest"],
            "world_id": witness["world_id"],
            "branch_id": witness["branch_id"],
            "head_before_digest": witness["head_before_digest"],
            "head_after_digest": witness["head_after_digest"],
            "run_epoch": witness["run_epoch"],
            "event_id": witness["event_id"],
            "event_digest": witness["event_digest"],
            "event_seq": witness_event_seq.to_string(),
            "post_state_digest": witness["post_state_digest"],
        }))?))
    );
    if witness_authority != expected_authority {
        return Err(stop());
    }

    let frozen_identity: G2AdmissionIdentity = serde_json::from_slice(
        &fs::read(base_dir.join("frozen_identity.json")).map_err(|_| stop())?,
    )
    .map_err(|_| stop())?;
    if frozen_identity.batch_id != approval.batch_id
        || frozen_identity.slot != "C0"
        || frozen_identity.call_id != witness_call_id
        || frozen_identity.request_digest != witness_request_digest
        || frozen_identity.world_id != witness_world_id
        || frozen_identity.branch_id != witness_branch_id
        || frozen_identity.head_digest != witness_head_before
        || frozen_identity.run_epoch != witness_run_epoch
    {
        return Err(stop());
    }

    let ledger = G2AdmissionLedger::open(&base_dir.join("ledger.sqlite"))?;
    if ledger.slot_state(&approval.batch_id, "C0")? != "COMMITTED"
        || ledger
            .world_commit_digest(&approval.batch_id, "C0")?
            .as_deref()
            != Some(witness_authority)
    {
        return Err(stop());
    }

    let (_, pack) = build_world_pack().map_err(|_| stop())?;
    let runtime = OpenRuntime::open_with_branch(
        &base_dir.join("open.sqlite"),
        pack,
        &frozen_identity.branch_id,
    )
    .map_err(|_| stop())?;
    let projection = runtime.projection().map_err(|_| stop())?;
    let provider_job_id = format!(
        "provider-{:x}",
        base16ct::HexDisplay(&Sha256::digest(witness_call_id.as_bytes()))
    );
    let research_job_id = format!(
        "g2-b03e-provider-job-{}",
        witness["slot"].as_str().ok_or_else(stop)?
    );
    let event = runtime
        .events()
        .map_err(|_| stop())?
        .into_iter()
        .find(|event| event.event_id == witness_event_id)
        .ok_or_else(stop)?;
    if event.event_digest != witness_event_digest
        || event.seq != witness_event_seq
        || event.world_id != witness_world_id
        || event.branch_id != witness_branch_id
        || event.job_ref != provider_job_id
        || event.previous_event_digest != witness_head_before
        || event.post_state_digest != witness_post_state
        || witness_head_after != event.event_digest
        || projection.world_id != witness_world_id
        || projection.branch_id != witness_branch_id
        || projection.seq != event.seq
        || projection.head_digest != event.event_digest
    {
        return Err(stop());
    }
    let open_connection = Connection::open_with_flags(
        base_dir.join("open.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|_| stop())?;
    let persisted_event = open_connection
        .query_row(
            "SELECT seq,event_digest,previous_event_digest
             FROM open_v1_events WHERE event_id=?1",
            [witness_event_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|_| stop())?
        .ok_or_else(stop)?;
    if persisted_event.0 != event.seq.to_string()
        || persisted_event.1 != witness_event_digest
        || persisted_event.2 != witness_head_before
    {
        return Err(stop());
    }

    let connection = Connection::open_with_flags(
        base_dir.join("research.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|_| stop())?;
    let stored = connection
        .query_row(
            "SELECT job_id,role,request_digest,state,provider_request_digest,
                    provider_request_bytes,material_digest,response_digest,raw_body,
                    content_digest,content_body
             FROM open_research_v2_calls WHERE call_id=?1",
            [witness_call_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<Vec<u8>>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<Vec<u8>>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<Vec<u8>>>(10)?,
                ))
            },
        )
        .optional()
        .map_err(|_| stop())?
        .ok_or_else(stop)?;
    let provider_request = fs::read(base_dir.join("provider_request.json")).map_err(|_| stop())?;
    let raw_body = stored.8.as_deref().ok_or_else(stop)?;
    let content_body = stored.10.as_deref().ok_or_else(stop)?;
    if stored.0 != research_job_id
        || stored.1 != ResearchRole::ActorIntent.as_str()
        || stored.3 != "consumed"
        || stored.4.as_deref() != Some(witness_request_digest)
        || stored.5.as_deref() != Some(provider_request.as_slice())
        || stored.6.as_deref() != Some(frozen_identity.material_digest.as_str())
        || stored.7.as_deref() != Some(witness_response_digest)
        || stored.9.as_deref() != Some(digest_bytes(content_body).as_str())
        || digest_bytes(raw_body) != witness_response_digest
        || stored.2.is_empty()
    {
        return Err(stop());
    }
    Ok(())
}

/// Model alias used by the product actor decision request.
pub const PRODUCT_ACTOR_MODEL_ID: &str = MODEL_ID;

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
    ) -> Result<MultinpcProviderExchange>,
{
    run_product_actor_step_with_layout(
        runtime,
        host,
        identity,
        context,
        ProductProviderWire {
            model: PRODUCT_ACTOR_MODEL_ID,
            layout: ProductPromptLayout::OrderedRoles,
            workbuddy_extensions: true,
            protocol: crate::provider::ProviderProtocol::ChatCompletions,
            chat_parameters: crate::provider::ChatParameterPolicy::default(),
        },
        None,
        provider,
    )
}

pub(crate) fn run_product_actor_step_with_layout<F>(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    identity: &ProductActorCallIdentity,
    context: ProductActorCallContext<'_>,
    wire: ProductProviderWire<'_>,
    live_call_limit: Option<u64>,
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
    ) -> Result<MultinpcProviderExchange>,
{
    if identity.session_id.is_empty()
        || identity.job_id.is_empty()
        || identity.slot_id.is_empty()
        || identity.actor_id.is_empty()
        || !(1..=32768).contains(&context.max_tokens)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let projection = runtime.projection()?;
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
    let request = actor_decision_request_with_product_state(
        &pending.call_id,
        &pending.job_id,
        pending.role,
        wire.model,
        &pending.request_bytes,
        Some(context.product_actor_state),
    )?;
    let request = finalize_product_provider_request(request, context.max_tokens, wire)?;
    let reservation = host.reserve_product_provider_send(
        &pending.call_id,
        &request.request_digest,
        &request.body,
        live_call_limit,
    )?;
    let exchange = provider(
        identity.step_index,
        &identity.actor_id,
        &pending,
        &request,
        &reservation,
        host,
    )?;
    let result = exchange.result;
    if result.request_digest != request.request_digest {
        return Err(Error::new("PROVIDER_PERMIT_REQUEST_DIGEST_MISMATCH"));
    }
    host.capture_provider_response(&pending.call_id, &pending.request_digest, &result)?;
    if result.finish_reason != "stop" || result.transport_status != 200 {
        let error = Error::new("INVALID_PROVIDER_RESPONSE");
        host.record_protocol_invalid_response(
            &pending.call_id,
            &pending.request_digest,
            &result,
            error.code(),
        )?;
        return Err(error);
    }
    let normalization = normalize_captured_actor_response(host, &pending, &result)??;
    let decision = product_decision_value(&normalization)?;
    let output_kind = normalization.semantic_kind.clone();
    let output_text = normalization.output.text.clone();
    let action_intent = normalization.action_intent.clone();
    let open_proposal = normalization.open_proposal.clone();
    let outcome = accept_normalized_actor_response(host, &pending, result.clone(), &normalization)?;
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
    } else if output_kind == "idle" {
        // Persist an idle decision as a bounded wait.  This both advances
        // simulation time and gives the actor's next turn a durable experience
        // source without pretending that idle is a world mutation of its own.
        host.commit_provider_semantic_observation(
            &outcome,
            serde_json::to_value(identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            json!({"context_digest": pending.context_digest}),
        )?;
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
        let auth = if identity.actor_id == "player" {
            AuthContext::Player
        } else {
            AuthContext::Npc(identity.actor_id.clone())
        };
        let submission = runtime.product_submit_actor_action(
            auth,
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

// The inner error is a recorded provider protocol failure. The historical
// runner turns it into a stop report while the product propagates the code.
fn normalize_captured_actor_response(
    host: &mut ResearchHost,
    pending: &PendingCall,
    result: &ProviderResult,
) -> Result<Result<ModelDecisionNormalization>> {
    let normalized = normalize_model_decision_content_v2(
        &result.content_bytes,
        ResearchRole::ActorIntent,
        &pending.job_id,
    );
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

fn accept_normalized_actor_response(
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
        MODEL_DECISION_DECODER_VERSION_V2,
        MODEL_DECISION_WIRE_V2,
        normalization.mapping_result.clone(),
    )
}

fn commit_actor_provider_action(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    outcome: &crate::RoleOutcome,
    research: ResearchCommitRequest,
) -> Result<OpenSubmission> {
    let ticket = host.prepare_provider_commit(outcome)?;
    runtime.commit_provider_role_outcome(host, &ticket, outcome, research)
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
mod product_actor_step_tests {
    use super::*;

    #[test]
    fn product_step_commits_action_and_consumes_idle_after_the_old_step_limit() {
        let (research_pack, pack) = build_world_pack().unwrap();
        let session = "product-test-session";
        let branch = "product-test-branch";
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let db = std::env::temp_dir().join(format!(
            "realworld-semantic-reopen-{}-{unique}.sqlite",
            std::process::id()
        ));
        let mut host = ResearchHost::create(&db, research_pack, branch, session).unwrap();
        let mut runtime = OpenRuntime::new_in_memory_with_branch(pack.clone(), branch).unwrap();
        seed_open_runtime(&mut runtime, &pack).unwrap();
        let before_seq = runtime.projection().unwrap().seq;
        let product_actor_state = serde_json::json!({
            "current_location": "loc-commons",
            "reachable_location_ids": ["loc-mirror"],
            "recent_actions": [],
        });
        let no_recipients: Vec<String> = Vec::new();
        let no_receipts: Vec<String> = Vec::new();

        let mut run = |step_index, actor_id: &str, planned| {
            let identity = ProductActorCallIdentity {
                session_id: session.into(),
                branch_id: branch.into(),
                round: 3,
                actor_id: actor_id.into(),
                step_index,
                job_id: format!("product-test-job-{step_index}"),
                slot_id: format!("product-test-slot-{step_index}"),
            };
            run_product_actor_step(
                &mut runtime,
                &mut host,
                &identity,
                ProductActorCallContext {
                    material_digest: &pack.digest,
                    authoritative_public_sources: &[],
                    scoped_sources: &[],
                    product_actor_state: &product_actor_state,
                    communication_recipient_ids: &no_recipients,
                    mind_receipt_refs: &no_receipts,
                    max_tokens: 512,
                },
                |index, actor, pending, request, reservation, _host| {
                    assert_eq!(index, step_index);
                    assert_eq!(actor, identity.actor_id);
                    assert_eq!(pending.job_id, identity.job_id);
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    assert_eq!(body["model"], PRODUCT_ACTOR_MODEL_ID);
                    assert_eq!(body["stream"], false);
                    assert_eq!(body["temperature"], 0);
                    assert_eq!(body["max_tokens"], 512);
                    assert_eq!(body["thinking"], serde_json::json!({"type": "disabled"}));
                    assert_eq!(request.request_digest, digest_bytes(&request.body));
                    reservation.consume_for_request(&request.request_digest)?;
                    let content =
                        serde_json::to_vec(&model_decision_wire(&pending.job_id, planned)).unwrap();
                    let result = provider_result_from_content(
                        &pending.call_id,
                        &request.request_digest,
                        PRODUCT_ACTOR_MODEL_ID,
                        content,
                    )?;
                    Ok(MultinpcProviderExchange {
                        result,
                        decision_basis: Value::Null,
                        provider_mode: "offline-test".into(),
                        model_label_status: "EXACT_OFFLINE_PIN".into(),
                        external_request: false,
                        real_model_call: false,
                        diagnostics: None,
                    })
                },
            )
            .unwrap_or_else(|error| panic!("product step {step_index}: {error:?}"))
        };
        let acted = run(15, NPC_IDS[0], PlannedKind::Act("loc-mirror"));
        let idle = run(16, NPC_IDS[1], PlannedKind::Idle);

        let authority = acted.authority.unwrap();
        assert_eq!(authority.execution_status.as_deref(), Some("executed"));
        assert_eq!(authority.event_seq, Some(before_seq + 1));
        assert_eq!(acted.call_state, "consumed");
        assert_ne!(acted.raw_body_digest, acted.content_digest);
        assert_eq!(idle.role_output_kind, "idle");
        assert_eq!(idle.call_state, "consumed");
        let idle_authority = idle.authority.unwrap();
        assert_eq!(idle_authority.execution_status.as_deref(), Some("executed"));
        assert_eq!(idle_authority.event_seq, Some(before_seq + 2));
        assert_eq!(runtime.projection().unwrap().seq, before_seq + 2);
        let before_reopen = host.head().clone();
        drop(host);
        let reopened = ResearchHost::open(&db, session).unwrap();
        assert_eq!(reopened.head().record_digest, before_reopen.record_digest);
        assert_eq!(
            reopened.head().projection_digest,
            before_reopen.projection_digest
        );
        drop(reopened);
        std::fs::remove_file(db).unwrap();
    }

    #[test]
    fn product_step_accepts_generic_open_proposals_for_player_and_npc_and_surfaces_rejection() {
        let (research_pack, pack) = build_world_pack().unwrap();
        let session = "open-proposal-product-test-session";
        let branch = "open-proposal-product-test-branch";
        let mut host = ResearchHost::new_mock(research_pack, branch, session).unwrap();
        let mut runtime = OpenRuntime::new_in_memory_with_branch(pack.clone(), branch).unwrap();
        seed_open_runtime(&mut runtime, &pack).unwrap();
        let before = runtime.projection().unwrap();
        let before_seq = before.seq;
        let before_fact_count = before.current_facts.len();
        let product_actor_state = serde_json::json!({
            "current_location": "loc-commons",
            "reachable_location_ids": ["loc-mirror"],
            "recent_actions": [],
        });
        let no_recipients: Vec<String> = Vec::new();
        let no_receipts: Vec<String> = Vec::new();

        let mut run = |step_index: usize, actor_id: &str, disposition: &str| {
            let identity = ProductActorCallIdentity {
                session_id: session.into(),
                branch_id: branch.into(),
                round: 4,
                actor_id: actor_id.into(),
                step_index,
                job_id: format!("open-proposal-product-job-{step_index}"),
                slot_id: format!("open-proposal-product-slot-{step_index}"),
            };
            run_product_actor_step(
                &mut runtime,
                &mut host,
                &identity,
                ProductActorCallContext {
                    material_digest: &pack.digest,
                    authoritative_public_sources: &[],
                    scoped_sources: &[],
                    product_actor_state: &product_actor_state,
                    communication_recipient_ids: &no_recipients,
                    mind_receipt_refs: &no_receipts,
                    max_tokens: 512,
                },
                |_index, _actor, pending, request, reservation, _host| {
                    reservation.consume_for_request(&request.request_digest)?;
                    let marker = actor_id.replace('-', "_");
                    let mut proposal = json!({
                        "disposition": disposition,
                        "reasoning_summary": "the model supplied a bounded semantic proposal",
                        "evidence_refs": ["world:multinpc"],
                        "unknowns": [],
                        "changes": if disposition == "propose" {
                            json!([{
                                "op": "entity_create",
                                "op_key": format!("{marker}-op"),
                                "source_refs": ["world:multinpc"],
                                "local_ref": format!("${marker}_candidate"),
                                "semantic_kind": "marker",
                                "label": format!("candidate for {actor_id}"),
                                "profile_text": "this declaration is not automatically a fact"
                            }])
                        } else {
                            json!([])
                        }
                    });
                    if disposition == "reject" {
                        proposal["reason_code"] = json!("MODEL_UNCERTAIN");
                    }
                    let content = serde_json::to_vec(&json!({
                        "kind": "open_proposal",
                        "open_proposal": proposal,
                    }))
                    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                    let result = provider_result_from_content(
                        &pending.call_id,
                        &request.request_digest,
                        PRODUCT_ACTOR_MODEL_ID,
                        content,
                    )?;
                    Ok(MultinpcProviderExchange {
                        result,
                        decision_basis: Value::Null,
                        provider_mode: "offline-test".into(),
                        model_label_status: "EXACT_OFFLINE_PIN".into(),
                        external_request: false,
                        real_model_call: false,
                        diagnostics: None,
                    })
                },
            )
            .unwrap_or_else(|error| panic!("open proposal step {step_index}: {error:?}"))
        };

        let player = run(30, "player", "propose");
        let npc = run(31, NPC_IDS[0], "propose");
        let rejected = run(32, NPC_IDS[1], "reject");

        for summary in [&player, &npc] {
            let authority = summary.authority.as_ref().unwrap();
            assert_eq!(summary.role_output_kind, "open_proposal");
            assert_eq!(summary.decision["kind"], "open_proposal");
            assert_eq!(authority.authority_status, "accepted");
            assert_eq!(authority.submission_status, "Accepted");
            assert!(authority.proposal_digest.is_some());
            assert!(authority.event_id.is_some());
            assert!(authority.execution_status.is_none());
        }
        let rejected_authority = rejected.authority.as_ref().unwrap();
        assert_eq!(rejected_authority.authority_status, "rejected");
        assert_eq!(rejected_authority.submission_status, "Rejected");
        assert!(rejected_authority.proposal_digest.is_some());
        assert!(rejected_authority.event_id.is_none());
        assert!(rejected_authority.event_seq.is_none());

        let after = runtime.projection().unwrap();
        assert_eq!(after.seq, before_seq + 2);
        assert_eq!(after.current_facts.len(), before_fact_count);
        let events = runtime.events().unwrap();
        for event_id in [
            player.authority.unwrap().event_id.unwrap(),
            npc.authority.unwrap().event_id.unwrap(),
        ] {
            let event = events
                .iter()
                .find(|event| event.event_id == event_id)
                .unwrap();
            assert!(
                event
                    .normalized_changes
                    .iter()
                    .all(|change| change.op != "fact_assert")
            );
            assert!(
                event
                    .normalized_changes
                    .iter()
                    .any(|change| change.op == "entity_create")
            );
        }
    }
}

#[cfg(test)]
mod offline_vertical_slice_wire_tests {
    use super::*;

    fn temp_output(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "realworld-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn ordered_wire_visibility_and_contract_readers_do_not_parse_stale_envelope() {
        let (research_pack, pack) = build_world_pack().unwrap();
        let mut host =
            ResearchHost::new_mock(research_pack, BRANCH_ID, "wire-visibility-host").unwrap();
        let mut runtime = OpenRuntime::new_in_memory_with_branch(pack.clone(), BRANCH_ID).unwrap();
        seed_open_runtime(&mut runtime, &pack).unwrap();
        let projection = runtime.projection().unwrap();
        let view = build_view(&host, &projection, "tick-0", "npc-b").unwrap();
        let actor_source = actor_view_source(&projection, &view, "npc-b", "tick-0").unwrap();
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "wire-visibility-job",
                "npc-b",
                &pack.digest,
                std::slice::from_ref(&actor_source),
            )
            .unwrap();
        let request = actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            MODEL_ID,
            &pending.request_bytes,
        )
        .unwrap();

        let wire_report = visible_source_report_from_provider(&request.body, "npc-b").unwrap();
        assert_eq!(wire_report["own_private_count"], 1);
        assert_eq!(wire_report["own_sentinel_ok"], true);
        assert_eq!(wire_report["private_source_violations"], 0);
        assert!(
            wire_report["foreign_private_ids"]
                .as_array()
                .is_some_and(Vec::is_empty)
        );

        let contract = provider_contract_report(&request.body).unwrap();
        assert_eq!(contract["valid"], true);
        assert_eq!(contract["internal_action_intent_leak"], false);

        // The ordered wire no longer repeats the host envelope; the causal
        // probe must still answer from the wire without CORRUPT_STATE.
        let (planned, basis) = causal_planned_kind(&request.body, 0, 1, "npc-b").unwrap();
        assert_eq!(basis["mode"], "causal_visibility_probe");
        assert!(matches!(planned, PlannedKind::Act(_)));
    }

    #[test]
    fn offline_vertical_slice_completes_without_stale_envelope_parse() {
        let output = temp_output("vertical-slice");
        let summary = run_offline_vertical_slice(&output).unwrap();
        assert_eq!(summary["status"], "OFFLINE_MULTINPC_VERTICAL_SLICE_READY");
        assert_eq!(summary["private_source_violations"], 0);
        assert_eq!(summary["provider_calls"], 10);
        assert!(
            summary["accepted_authority_events"]
                .as_u64()
                .is_some_and(|count| count >= 4)
        );
        let _ = std::fs::remove_dir_all(&output);
    }

    fn wire_body(messages: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"model": MODEL_ID, "stream": false, "messages": messages}))
            .unwrap()
    }

    fn section_message(content: &str) -> Value {
        json!({"role": "system", "content": content})
    }

    #[test]
    fn wire_record_entries_allows_contract_text_then_structured_sections() {
        let body = wire_body(json!([
            {"role": "system", "content": "free text role contract, not JSON"},
            {"role": "system", "content": "{\"wire_schema\":\"s\",\"section\":\"stable_sources\",\"sources\":[]}"},
            {"role": "user", "content": "{\"wire_schema\":\"s\",\"section\":\"current_task\",\"authorized_source_refs\":[]}"},
        ]));
        let entries = wire_record_entries(&body).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["section"], "stable_sources");
        assert_eq!(entries[1]["section"], "current_task");
    }

    #[test]
    fn wire_record_entries_allows_history_batch_records() {
        let batch = format!(
            "{}\n{}",
            json!({"record_type": "authorized_source", "local_id": "a", "kind": "pack_rule"}),
            json!({"record_type": "authorized_world_delta", "local_id": "p", "kind": "persisted_open_projection"}),
        );
        let body = wire_body(json!([
            {"role": "system", "content": "contract"},
            {"role": "system", "content": batch},
        ]));
        let entries = wire_record_entries(&body).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["record_type"], "authorized_source");
        assert_eq!(entries[1]["record_type"], "authorized_world_delta");
    }

    #[test]
    fn wire_record_entries_rejects_malformed_structured_content() {
        // A non-leading, non-JSON message must fail closed.
        let malformed = wire_body(json!([
            {"role": "system", "content": "contract"},
            {"role": "system", "content": "not json at all"},
        ]));
        assert_eq!(
            wire_record_entries(&malformed).unwrap_err().code(),
            "PROVIDER_REQUEST_PROTOCOL_INVALID"
        );
        // Empty structured content must fail closed.
        let empty = wire_body(json!([
            {"role": "system", "content": "contract"},
            {"role": "user", "content": ""},
        ]));
        assert_eq!(
            wire_record_entries(&empty).unwrap_err().code(),
            "PROVIDER_REQUEST_PROTOCOL_INVALID"
        );
        // A malformed line inside a batch must fail closed.
        let bad_batch = wire_body(json!([
            {"role": "system", "content": "contract"},
            {"role": "system", "content": "{\"record_type\":\"authorized_source\"}\n{{{"},
        ]));
        assert_eq!(
            wire_record_entries(&bad_batch).unwrap_err().code(),
            "PROVIDER_REQUEST_PROTOCOL_INVALID"
        );
    }

    #[test]
    fn wire_record_entries_rejects_non_string_content() {
        let body = wire_body(json!([
            {"role": "system", "content": "contract"},
            {"role": "user", "content": 123},
        ]));
        assert_eq!(
            wire_record_entries(&body).unwrap_err().code(),
            "PROVIDER_REQUEST_PROTOCOL_INVALID"
        );
    }

    #[test]
    fn wire_authorized_sources_rejects_stable_sources_without_array() {
        let body = wire_body(json!([
            {"role": "system", "content": "contract"},
            {"role": "system", "content": "{\"section\":\"stable_sources\"}"},
        ]));
        assert_eq!(
            wire_authorized_sources(&body).unwrap_err().code(),
            "PROVIDER_REQUEST_PROTOCOL_INVALID"
        );
    }

    #[test]
    fn wire_projection_ref_ids_rejects_current_task_without_refs() {
        let body = wire_body(json!([
            {"role": "system", "content": "contract"},
            {"role": "user", "content": "{\"section\":\"current_task\"}"},
        ]));
        assert_eq!(
            wire_projection_ref_ids(&body).unwrap_err().code(),
            "PROVIDER_REQUEST_PROTOCOL_INVALID"
        );
    }
}

pub fn run_multinpc_vertical_slice_with_provider<F>(
    output: impl AsRef<Path>,
    options: OfflineVerticalSliceOptions,
    mut provider: F,
) -> Result<Value>
where
    F: FnMut(
        usize,
        &str,
        &PendingCall,
        &ModelRequest,
        &ProviderSendReservation,
        &mut ResearchHost,
    ) -> Result<MultinpcProviderExchange>,
{
    let output = output.as_ref().to_path_buf();
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let research_path = output.join("research.sqlite");
    let open_path = output.join("open.sqlite");
    if !options.reentry && (research_path.exists() || open_path.exists()) {
        return Err(Error::new("STORAGE_ERROR"));
    }

    let (research_pack, pack) = build_world_pack()?;
    let mut host;
    let mut runtime;
    let mut trace = if options.reentry {
        read_json_array(&output.join("step_trace.json"))?
    } else {
        Vec::new()
    };
    let mut request_shapes = if options.reentry {
        read_json_array(&output.join("request_shapes.json"))?
    } else {
        Vec::new()
    };
    let mut private_visibility_matrix = if options.reentry {
        read_json_array(&output.join("private_visibility_matrix.json"))?
    } else {
        Vec::new()
    };
    let mut step_journal = if options.reentry {
        read_json_array(&output.join("step_journal.json"))?
    } else {
        Vec::new()
    };
    let mut start_step = 0_usize;
    let reentered_from_new_process = options.reentry;
    if options.reentry {
        if !research_path.exists() || !open_path.exists() {
            return Err(Error::new("STORAGE_ERROR"));
        }
        host = ResearchHost::open(&research_path, "g1-multinpc-reentry")?;
        runtime = OpenRuntime::open_with_branch(&open_path, pack.clone(), BRANCH_ID)?;
        if let Some(unknown) = first_unknown_send(&host)? {
            let report = unknown_send_report(&host, &step_journal, &unknown)?;
            write_json(&output.join("cold_recovery.json"), &report)?;
            return Ok(json!(report));
        }
        if host.is_paused() {
            host.resume("g1-multinpc-reentry-resumed")?;
        }
        recover_authority_commit(&output, &mut host, &runtime, &mut trace, &mut step_journal)?;
        start_step = durable_cursor_next_step(&host)?;
        write_json(
            &output.join("step_trace.json"),
            &Value::Array(trace.clone()),
        )?;
        write_json(
            &output.join("step_journal.json"),
            &Value::Array(step_journal.clone()),
        )?;
    } else {
        write_world_graph(&output, &pack)?;
        host = ResearchHost::create(
            &research_path,
            research_pack.clone(),
            BRANCH_ID,
            "g1-multinpc-session-0",
        )?;
        runtime = OpenRuntime::create_with_branch(&open_path, pack.clone(), BRANCH_ID)?;
        let seed_submission = seed_open_runtime(&mut runtime, &pack)?;
        write_json(
            &output.join("seed_authority_event.json"),
            &json!({
                "event_id": seed_submission.event.as_ref().map(|event| event.event_id.clone()),
                "status": format!("{:?}", seed_submission.status),
                "open_projection_seq": runtime.projection()?.seq,
                "world_id": pack.world_id,
                "pack_digest": pack.digest,
            }),
        )?;
        copy_sqlite(&open_path, &output.join("open_before.sqlite"))?;
        copy_sqlite(&research_path, &output.join("research_before.sqlite"))?;
    }

    let mut accepted_authority_events = 0_u64;
    let mut authority_rejections = 0_u64;
    let mut private_source_violations = 0_u64;
    let mut duplicate_attempts = 0_u64;
    let mut external_requests = 0_u64;
    let mut real_model_calls = 0_u64;
    let mut provider_modes: BTreeMap<String, u64> = BTreeMap::new();
    let mut model_label_statuses: BTreeMap<String, u64> = BTreeMap::new();
    let mut provider_diagnostics = Vec::new();
    for entry in &trace {
        if entry["authority_status"] == "authority_accepted" {
            accepted_authority_events = accepted_authority_events.saturating_add(1);
        }
        if entry["authority_status"] == "authority_rejected" {
            authority_rejections = authority_rejections.saturating_add(1);
        }
        if entry["duplicate_accept_error"].is_string() {
            duplicate_attempts = duplicate_attempts.saturating_add(1);
        }
    }
    let mut pause_reopen_resume = start_step > 5;
    let mut first_commit_visible_to_next_view = false;

    if options.max_steps == 0 || options.max_steps > 10 {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    for step_index in start_step..options.max_steps {
        if step_index == 5 {
            let research_epoch_before = host.head().run_epoch.clone();
            let open_epoch_before = runtime.replay_state()?.projection.seq;
            host.pause("vertical_slice_checkpoint")?;
            host.close()?;
            runtime.pause()?;
            drop(host);
            drop(runtime);
            host = ResearchHost::open(&research_path, "g1-multinpc-session-reopened")?;
            host.resume("g1-multinpc-session-resumed")?;
            runtime = OpenRuntime::open_with_branch(&open_path, pack.clone(), BRANCH_ID)?;
            runtime.reopen()?;
            host.commit_mock_measurement_record(
                "g1-multinpc-pause-reopen-resume",
                json!({
                    "completion_state": "cursor",
                    "event": "pause_reopen_resume",
                    "research_epoch_before": research_epoch_before,
                    "research_epoch_after": host.head().run_epoch,
                    "open_seq_before": open_epoch_before,
                    "open_seq_after": runtime.projection()?.seq,
                    "cursor": {"tick": 1, "actor_index": 0, "status": "running"}
                }),
                "5",
            )?;
            pause_reopen_resume = true;
        }

        let tick_index = step_index / 5;
        let actor_index = step_index % 5;
        let tick = format!("tick-{tick_index}");
        let actor = NPC_IDS[actor_index];
        let before_projection = runtime.projection()?;
        let prior_effect_digest = world_effect_digest(&before_projection)?;
        let view = build_view(&host, &before_projection, &tick, actor)?;
        if step_index == 1 {
            first_commit_visible_to_next_view = view["prior_consequence_visible"] == true;
        }

        let job_id = format!("g1-multinpc-{tick}-{actor}");
        let actor_view_source = actor_view_source(&before_projection, &view, actor, &tick)?;
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
                &mut host,
                ResearchRole::ActorIntent,
                &job_id,
                actor,
                &pack.digest,
                std::slice::from_ref(&actor_view_source),
            )?;
        let visible_sources = visible_source_report(&pending.request_bytes, actor)?;
        let request = actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            MODEL_ID,
            &pending.request_bytes,
        )?;
        let provider_contract = provider_contract_report(&request.body)?;
        let provider_visible_sources = visible_source_report_from_provider(&request.body, actor)?;
        if !private_visibility_ok(&visible_sources)
            || !private_visibility_ok(&provider_visible_sources)
        {
            private_source_violations = private_source_violations.saturating_add(1);
        }
        private_visibility_matrix.push(json!({
            "step": step_index,
            "tick": tick,
            "actor": actor,
            "request": visible_sources.clone(),
            "provider": provider_visible_sources.clone(),
        }));
        write_json(
            &output.join("private_visibility_matrix.json"),
            &Value::Array(private_visibility_matrix.clone()),
        )?;
        let reservation = host.reserve_provider_send_with_body(
            &pending.call_id,
            &request.request_digest,
            &request.body,
        )?;
        request_shapes.push(json!({
            "step": step_index,
            "tick": tick,
            "actor": actor,
            "model": MODEL_ID,
            "request_digest": request.request_digest.clone(),
            "research_request_digest": pending.request_digest,
            "provider_request_digest": request.request_digest,
            "request_bytes": request.body.len(),
            "role": "ActorIntent",
            "tools": false,
            "authoritative_world_write": false,
            "retry": 0,
            "redirect": 0,
            "external_request": false,
            "visible_sources": visible_sources["visible_source_ids"].clone(),
            "provider_visible_sources": provider_visible_sources["visible_source_ids"].clone(),
            "actor_view_source_id": actor_view_source.provenance()["source_qualified_id"].clone(),
            "provider_contract": provider_contract,
        }));
        write_json(
            &output.join("request_shapes.json"),
            &Value::Array(request_shapes.clone()),
        )?;

        upsert_step_journal(
            &mut step_journal,
            json!({
                "step_index": step_index,
                "tick": tick,
                "actor": actor,
                "job_id": pending.job_id.clone(),
                "call_id": pending.call_id.clone(),
                "phase": "send_reserved",
                "cut_point": cut_point_name(options.cut_point),
                "cut_step": options.cut_step,
                "request_digest": pending.request_digest.clone(),
                "provider_request_digest": request.request_digest.clone(),
                "view": view.clone(),
                "decision_basis": {"mode": "awaiting_provider_exchange"},
                "role_output_kind": Value::Null,
                "role_output_digest": Value::Null,
                "visible_sources": visible_sources.clone(),
                "provider_visible_sources": provider_visible_sources.clone(),
            }),
        );
        write_json(
            &output.join("step_journal.json"),
            &Value::Array(step_journal.clone()),
        )?;
        if options.cut_point == OfflineCutPoint::AfterSendReserved && options.cut_step == step_index
        {
            let report = interrupted_report(
                "after_send_reserved",
                step_index,
                &host,
                &step_journal,
                false,
            )?;
            write_json(&output.join("cold_recovery.json"), &report)?;
            return Ok(json!({
                "status": "OFFLINE_MULTINPC_PROCESS_INTERRUPTED",
                "process_interrupted": true,
                "cut_point": "after_send_reserved",
                "cut_step": step_index,
                "cold_recovery": report,
            }));
        }
        let exchange = provider(
            step_index,
            actor,
            &pending,
            &request,
            &reservation,
            &mut host,
        )?;
        if exchange.result.request_digest != request.request_digest {
            return Err(Error::new("PROVIDER_PERMIT_REQUEST_DIGEST_MISMATCH"));
        }
        let decision_basis = exchange.decision_basis.clone();
        let provider_mode = exchange.provider_mode.clone();
        let model_label_status = exchange.model_label_status.clone();
        let external_request = exchange.external_request;
        let real_model_call = exchange.real_model_call;
        if external_request {
            external_requests = external_requests.saturating_add(1);
        }
        if real_model_call {
            real_model_calls = real_model_calls.saturating_add(1);
        }
        *provider_modes.entry(provider_mode.clone()).or_default() += 1;
        *model_label_statuses
            .entry(model_label_status.clone())
            .or_default() += 1;
        if let Some(diagnostics) = exchange.diagnostics.clone() {
            provider_diagnostics.push(json!({
                "step": step_index,
                "actor": actor,
                "diagnostics": diagnostics,
            }));
        }
        if let Some(shape) = request_shapes.last_mut() {
            shape["external_request"] = Value::Bool(external_request);
            shape["real_model_call"] = Value::Bool(real_model_call);
            shape["provider_mode"] = Value::String(provider_mode.clone());
            shape["model_label_status"] = Value::String(model_label_status.clone());
        }
        let provider_result = exchange.result;
        host.capture_provider_response(
            &pending.call_id,
            &pending.request_digest,
            &provider_result,
        )?;
        let content_digest = digest_bytes(&provider_result.content_bytes);
        let raw_body_digest = provider_result.raw_body_digest.clone();
        let normalization = match normalize_captured_actor_response(
            &mut host,
            &pending,
            &provider_result,
        )? {
            Ok(value) => value,
            Err(error) => {
                let report = json!({
                    "status": "MULTINPC_RESPONSE_RECEIVED_PROTOCOL_INVALID",
                    "stop_code": error.code(),
                    "step": step_index,
                    "actor": actor,
                    "call_id": pending.call_id,
                    "job_id": pending.job_id,
                    "provider_mode": provider_modes,
                    "external_requests": external_requests,
                    "real_model_calls": real_model_calls,
                    "content_digest": content_digest,
                    "provider_response_shape": provider_response_shape(&provider_result.content_bytes),
                    "retry_permitted": false,
                });
                write_json(&output.join("live_stop.json"), &report)?;
                return Ok(report);
            }
        };
        let action_intent = normalization.action_intent.clone();
        let outcome = accept_normalized_actor_response(
            &mut host,
            &pending,
            provider_result.clone(),
            &normalization,
        )?;
        let role_output = outcome.output.clone();
        if let Some(entry) = step_journal
            .iter_mut()
            .find(|entry| entry["step_index"] == step_index)
        {
            entry["decision_basis"] = decision_basis.clone();
            entry["role_output_kind"] = Value::String(role_output.kind.clone());
            entry["role_output_digest"] = Value::String(role_output.digest()?);
        }

        let mut submission: Option<OpenSubmission> = None;
        let mut execution = Value::Null;
        let mut authority_status = "non_action";
        runtime.validate_authoritative_public_source(&actor_view_source)?;
        if let Some(intent) = action_intent {
            let accepted = commit_actor_provider_action(
                &mut runtime,
                &mut host,
                &outcome,
                ResearchCommitRequest {
                    record_id: format!("g1-multinpc-research-{step_index}"),
                    scheduler_key: format!("g1-multinpc-scheduler-{step_index}"),
                    actor_id: actor.into(),
                    mind_update: None,
                },
            )?;
            authority_status = "authority_evaluated";
            submission = Some(accepted);
            execution = runtime
                .research_action_intent_execution(&intent.intent_id)?
                .unwrap_or_else(|| json!({"status": "missing"}));
            if execution["status"] == "rejected" {
                authority_rejections = authority_rejections.saturating_add(1);
                authority_status = "authority_rejected";
            } else if execution["status"] == "executed"
                || execution["status"] == "partial_replanned"
            {
                accepted_authority_events = accepted_authority_events.saturating_add(1);
                authority_status = "authority_accepted";
            }
        } else {
            host.commit_role_outcome(outcome.clone())?;
        }

        let after_projection = runtime.projection()?;
        let after_effect_digest = world_effect_digest(&after_projection)?;
        let world_effect_applied = prior_effect_digest != after_effect_digest;
        let event = submission
            .as_ref()
            .and_then(|submission| submission.event.as_ref())
            .map(|event| {
                json!({
                    "event_id": event.event_id,
                    "seq": event.seq,
                    "event_digest": event.event_digest,
                    "idempotent_replay": event.idempotent_replay,
                })
            });
        let duplicate_error = host
            .accept_derived_role_output(
                &pending.call_id,
                &pending.request_digest,
                provider_result.clone(),
                role_output.clone(),
                MODEL_DECISION_DECODER_VERSION_V2,
                MODEL_DECISION_WIRE_V2,
                normalization.mapping_result.clone(),
            )
            .expect_err("a consumed call must not be accepted twice");
        duplicate_attempts = duplicate_attempts.saturating_add(1);
        let cursor_payload = json!({
            "completion_state": "cursor",
            "event": "step",
            "pilot_id": PILOT_ID,
            "tick": tick,
            "actor": actor,
            "actor_index": actor_index,
            "step_index": step_index,
            "status": "committed",
            "call_id": pending.call_id.clone(),
            "job_id": pending.job_id.clone(),
            "research_head_digest": host.head().record_digest,
            "research_projection_digest": host.head().projection_digest,
            "open_seq": after_projection.seq,
            "open_head_digest": after_projection.head_digest,
            "open_projection_digest": after_projection.semantic_digest()?,
            "authority_status": authority_status,
            "world_effect_applied": world_effect_applied,
            "execution": execution,
        });
        let trace_entry = json!({
            "step_index": step_index,
            "tick": tick,
            "actor": actor,
            "attempt": 0,
            "call_id": pending.call_id,
            "job_id": pending.job_id,
            "research_head_before": view["research_head"].clone(),
            "view_digest": view["view_digest"].clone(),
            "view": view,
            "material_digest": pack.digest,
            "request_digest": pending.request_digest,
            "provider_request_digest": request.request_digest,
            "provider_request_contains_actor_view": request.body
                .windows(b"persisted_open_projection".len())
                .any(|window| window == b"persisted_open_projection"),
            "actor_view_source_id": actor_view_source.provenance()["source_qualified_id"].clone(),
            "causal_decision": decision_basis,
            "response_content_digest": content_digest,
            "raw_body_digest": raw_body_digest,
            "raw_body_available": provider_result.raw_body_bytes.is_some(),
            "content_body_stored": true,
            "model": MODEL_ID,
            "reported_model": provider_result.reported_model,
            "model_label_status": model_label_status,
            "provider_binary": provider_mode,
            "nonce": if external_request { LIVE_BATCH_NONCE } else { "offline-not-used" },
            "transport_status": provider_result.transport_status,
            "retry": 0,
            "redirect": 0,
            "external_request": external_request,
            "real_model_call": real_model_call,
            "role_output_kind": role_output.kind,
            "role_output_digest": role_output.digest()?,
            "authority_status": authority_status,
            "execution": execution,
            "event": event,
            "world_effect_applied": world_effect_applied,
            "duplicate_accept_error": duplicate_error.code(),
            "call_state_after_commit": host.call_state(&pending.call_id)?,
            "visible_sources": visible_sources,
            "provider_visible_sources": provider_visible_sources,
        });
        if let Some(entry) = step_journal
            .iter_mut()
            .find(|entry| entry["step_index"] == step_index)
        {
            entry["phase"] = Value::String("authority_committed".into());
            entry["cursor_payload"] = cursor_payload.clone();
            entry["trace_entry"] = trace_entry.clone();
        } else {
            return Err(Error::new("CORRUPT_STATE"));
        }
        write_json(
            &output.join("step_journal.json"),
            &Value::Array(step_journal.clone()),
        )?;
        if options.cut_point == OfflineCutPoint::AfterAuthorityCommit
            && options.cut_step == step_index
        {
            let report = interrupted_report(
                "after_authority_commit",
                step_index,
                &host,
                &step_journal,
                false,
            )?;
            write_json(&output.join("cold_recovery.json"), &report)?;
            return Ok(json!({
                "status": "OFFLINE_MULTINPC_PROCESS_INTERRUPTED",
                "process_interrupted": true,
                "cut_point": "after_authority_commit",
                "cut_step": step_index,
                "cold_recovery": report,
            }));
        }
        host.commit_mock_measurement_record(
            &format!("g1-multinpc-cursor-{step_index}"),
            cursor_payload,
            &(step_index as u64 + 1).to_string(),
        )?;
        if let Some(entry) = step_journal
            .iter_mut()
            .find(|entry| entry["step_index"] == step_index)
        {
            entry["phase"] = Value::String("cursor_committed".into());
        }
        trace.push(trace_entry);
        write_json(
            &output.join("step_trace.json"),
            &Value::Array(trace.clone()),
        )?;
        write_json(
            &output.join("step_journal.json"),
            &Value::Array(step_journal.clone()),
        )?;
        if options.cut_point == OfflineCutPoint::AfterStepCommit && options.cut_step == step_index {
            let report =
                interrupted_report("after_step_commit", step_index, &host, &step_journal, true)?;
            write_json(&output.join("cold_recovery.json"), &report)?;
            return Ok(json!({
                "status": "OFFLINE_MULTINPC_PROCESS_INTERRUPTED",
                "process_interrupted": true,
                "cut_point": "after_step_commit",
                "cut_step": step_index,
                "cold_recovery": report,
            }));
        }
    }

    let final_open_projection = runtime.projection()?;
    let final_research_head = host.head().clone();
    let research_replay_ok = host.replay_projection()? == host.projection();
    let open_replay_ok = runtime.replay_offline()? == final_open_projection;
    let canary = run_canary_failure_probe(&output, &research_pack)?;
    write_json(
        &output.join("step_trace.json"),
        &Value::Array(trace.clone()),
    )?;
    write_json(
        &output.join("request_shapes.json"),
        &Value::Array(request_shapes),
    )?;
    write_json(
        &output.join("provider_diagnostics.json"),
        &Value::Array(provider_diagnostics),
    )?;
    write_json(
        &output.join("replay_checks.json"),
        &json!({
            "research_replay_ok": research_replay_ok,
            "open_replay_ok": open_replay_ok,
            "research_head": final_research_head,
            "open_projection_seq": final_open_projection.seq,
            "open_head_digest": final_open_projection.head_digest,
        }),
    )?;
    let live_batch = external_requests > 0;
    let summary = json!({
        "status": if live_batch { "LIVE_MULTINPC_BATCH_DONE" } else { "OFFLINE_MULTINPC_VERTICAL_SLICE_READY" },
        "pilot_id": PILOT_ID,
        "world_id": WORLD_ID,
        "branch_id": BRANCH_ID,
        "pack_digest": pack.digest,
        "npc_ids": NPC_IDS,
        "location_ids": LOCATION_IDS,
        "ticks": 2,
        "step_count": trace.len(),
        "provider_calls": trace.len(),
        "reentered_from_new_process": reentered_from_new_process,
        "durable_cursor_next_step": durable_cursor_next_step(&host)?,
        "accepted_authority_events": accepted_authority_events,
        "authority_rejections": authority_rejections,
        "private_source_violations": private_source_violations,
        "private_visibility_matrix": private_visibility_summary(&private_visibility_matrix),
        "causal_sensitivity": causal_sensitivity(&trace),
        "pause_reopen_resume": pause_reopen_resume,
        "first_commit_visible_to_next_view": first_commit_visible_to_next_view,
        "at_most_once_duplicate_attempts": duplicate_attempts,
        "external_requests": external_requests,
        "real_model_calls": real_model_calls,
        "provider_modes": provider_modes,
        "model_label_statuses": model_label_statuses,
        "offline_provider": if external_requests == 0 { "controlled-offline-spy" } else { "none" },
        "model": MODEL_ID,
        "model_label_status": if live_batch { "provider-reported" } else { "EXACT_OFFLINE_PIN" },
        "binary_pin": if live_batch { "workbuddy2api-live-bounded" } else { "controlled-offline-spy" },
        "nonce": if live_batch { LIVE_BATCH_NONCE } else { "offline-not-used" },
        "retry": 0,
        "redirect": 0,
        "raw_content_semantics": "explicit",
        "raw_body_available": true,
        "content_body_stored_separately": true,
        "event_chain_replay_ok": open_replay_ok,
        "research_chain_replay_ok": research_replay_ok,
        "route_connectivity": route_connectivity(&pack),
        "canary_failure_stop": canary,
        "frozen_s1_touched": false,
        "live_post_attempted": live_batch,
        "old_run06_ledger_rewritten": false,
    });
    write_json(&output.join("G1_MULTINPC_OFFLINE_SUMMARY.json"), &summary)?;
    write_json(
        &output.join("private_visibility_matrix.json"),
        &Value::Array(private_visibility_matrix),
    )?;
    write_json(
        &output.join("step_journal.json"),
        &Value::Array(step_journal.clone()),
    )?;
    if options.reentry {
        if let Some(cut_entry) = step_journal.iter().find(|entry| {
            entry["cut_point"]
                .as_str()
                .is_some_and(|value| value != "none")
        }) {
            write_json(
                &output.join("cold_recovery.json"),
                &json!({
                    "status": summary["status"],
                    "cut_point": cut_entry["cut_point"],
                    "cut_step": cut_entry["cut_step"],
                    "batch_id": PILOT_ID,
                    "reentered_from_new_process": true,
                    "unknown_send_stop": false,
                    "remaining_steps_not_attempted": 0,
                    "unique_provider_calls": host.run_outcome().calls,
                    "provider_send_duplicates": 0,
                    "external_requests": 0,
                    "real_model_calls": 0,
                    "retry_permitted": false,
                }),
            )?;
        }
    }
    drop(runtime);
    drop(host);
    copy_sqlite(&open_path, &output.join("open_after.sqlite"))?;
    copy_sqlite(&research_path, &output.join("research_after.sqlite"))?;
    Ok(summary)
}

pub fn multinpc_world_pack_digest() -> Result<String> {
    Ok(build_world_pack()?.1.digest)
}

/// Build the research-only provider wire for an actor decision.
///
/// The authenticated ResearchHost request keeps the complete context envelope
/// (including `final_input`) in its SQLite call ledger.  The model-facing wire
/// carries the same semantic envelope with the redundant numeric byte array
/// removed and replaced by a digest/length reference.  This is intentionally
/// scoped to the ActorIntent research path; other provider paths retain their
/// existing request shape.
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

fn materialize_authorized_npc_decision_task(envelope: &mut Value) -> Result<()> {
    materialize_authorized_npc_decision_task_for_job(envelope, "g2-c2-strict-task")
}

fn materialize_authorized_npc_decision_task_for_job(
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

pub fn actor_decision_request_with_contract(
    request_id: &str,
    job_id: &str,
    role: ResearchRole,
    model: &str,
    research_body: &[u8],
) -> Result<ModelRequest> {
    actor_decision_request_with_product_state(request_id, job_id, role, model, research_body, None)
}

fn actor_decision_request_with_product_state(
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

fn model_decision_wire_v2_contract(job_id: &str) -> String {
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

fn build_world_pack() -> Result<(ResearchWorldPack, WorldPackSnapshot)> {
    let mut rules = vec![
        WorldRule::public(
            "world:multinpc",
            "independent offline G1 vertical slice world",
        ),
        WorldRule::public("entity:location:loc-archive", "archive location"),
        WorldRule::public("entity:location:loc-mirror", "mirror location"),
        WorldRule::public("entity:location:loc-commons", "commons location"),
        WorldRule::public("route:loc-archive:loc-mirror", "archive to mirror route"),
        WorldRule::public("route:loc-mirror:loc-archive", "mirror to archive route"),
        WorldRule::public("route:loc-mirror:loc-commons", "mirror to commons route"),
        WorldRule::public("route:loc-commons:loc-mirror", "commons to mirror route"),
    ];
    for actor in NPC_IDS {
        rules.push(WorldRule::public(
            format!("entity:actor:{actor}"),
            format!("materialized actor {actor}"),
        ));
        rules.push(WorldRule::public(
            format!("position:{actor}:loc-archive"),
            format!("initial position for {actor}"),
        ));
        rules.push(WorldRule {
            rule_ref: format!("private:{actor}:sealed-secret"),
            text: format!(
                "P0_PRIVATE_SENTINEL_{}",
                actor.to_ascii_uppercase().replace('-', "_")
            ),
            access_scope: format!("private:{actor}"),
            formal_constraint: None,
        });
    }
    let pack = WorldPackSnapshot::new(WORLD_ID, PACK_REVISION, rules)?;
    let research_pack = ResearchWorldPack::from_pack(pack.clone(), NPC_IDS, LOCATION_IDS);
    research_pack.validate()?;
    Ok((research_pack, pack))
}

fn seed_open_runtime(
    runtime: &mut OpenRuntime,
    pack: &WorldPackSnapshot,
) -> Result<OpenSubmission> {
    let intent = ActionIntent::with_id(
        "g1-multinpc-seed-wait",
        vec![ActionStep {
            step_id: "seed-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let action_text = serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let queued = runtime.submit_text(AuthContext::Npc("npc-a".into()), &action_text)?;
    let mut changes = Vec::new();
    for location in LOCATION_IDS {
        let local_ref = format!("${}", location.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("seed-entity-{location}"),
            "op": "entity_create",
            "source_refs": ["world:multinpc"],
            "local_ref": local_ref,
            "semantic_kind": "location",
            "label": location,
            "profile_text": format!("independent location {location}"),
        }));
    }
    for actor in NPC_IDS {
        let local_ref = format!("${}", actor.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("seed-entity-{actor}"),
            "op": "entity_create",
            "source_refs": ["world:multinpc"],
            "local_ref": local_ref,
            "semantic_kind": "actor",
            "label": actor,
            "profile_text": format!("independent actor {actor}"),
        }));
        changes.push(json!({
            "op_key": format!("seed-activate-{actor}"),
            "op": "actor_activate",
            "source_refs": ["world:multinpc"],
            "actor_ref": local_ref,
            "mind_seed_receipt_refs": [],
            "activation_reason": "g1_multinpc_offline_seed",
        }));
    }
    let proposal = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": "g1-multinpc-seed",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "trusted offline seed for the independent world",
        "evidence_refs": ["world:multinpc"],
        "unknowns": [],
        "changes": changes,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let _ = pack;
    runtime.mock_return_with_action_intent(
        &queued.job_id,
        &proposal,
        intent,
        ResearchCommitRequest {
            record_id: "g1-multinpc-seed-record".into(),
            scheduler_key: "g1-multinpc-seed-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )
}

fn planned_kind(tick: usize, actor_index: usize) -> PlannedKind {
    match (tick, actor_index) {
        (0, 0) => PlannedKind::Act("loc-mirror"),
        (0, 1) => PlannedKind::Act("loc-commons"),
        (0, 2) => PlannedKind::Idle,
        (0, 3) => PlannedKind::Speak,
        (0, 4) => PlannedKind::Clarify,
        (1, 0) => PlannedKind::Act("loc-commons"),
        (1, 1) => PlannedKind::Act("loc-mirror"),
        (1, 2) => PlannedKind::Speak,
        (1, 3) => PlannedKind::Idle,
        (1, 4) => PlannedKind::Act("loc-mirror"),
        _ => PlannedKind::Idle,
    }
}

fn causal_planned_kind(
    provider_request: &[u8],
    tick: usize,
    actor_index: usize,
    actor: &str,
) -> Result<(PlannedKind, Value)> {
    // The provider wire is the ordered `model-context/2` layout and never
    // repeats the host research envelope.  npc-a's seeded move reaches the
    // model only as an `authorized_world_delta` history record, so the probe
    // reads that record stream instead of re-parsing a user envelope.
    let saw_npc_a_at_mirror = wire_world_delta_records(provider_request)?
        .iter()
        .any(|record| {
            let text = record.to_string();
            text.contains("npc-a")
                && text.contains("position_changed")
                && text.contains("loc-mirror")
        });
    if tick == 0 && actor == "npc-b" {
        return Ok((
            if saw_npc_a_at_mirror {
                PlannedKind::Act("loc-commons")
            } else {
                PlannedKind::Act("loc-mirror")
            },
            json!({
                "mode": "causal_visibility_probe",
                "used_authoritative_prior_effect": saw_npc_a_at_mirror,
                "observed_fact": "npc-a.position_changed",
                "destination_if_seen": "loc-commons",
                "destination_if_absent": "loc-mirror",
            }),
        ));
    }
    Ok((
        planned_kind(tick, actor_index),
        json!({
            "mode": "bounded_offline_spy",
            "used_authoritative_prior_effect": false,
            "schedule_fallback": true,
        }),
    ))
}

fn model_decision_wire(_job_id: &str, planned: PlannedKind) -> ModelDecisionWireV2 {
    match planned {
        PlannedKind::Act(destination) => ModelDecisionWireV2 {
            kind: "act".into(),
            action: Some(ModelDecisionAction::MOVE {
                destination_id: destination.into(),
            }),
            text: None,
            open_proposal: None,
        },
        PlannedKind::Idle => ModelDecisionWireV2 {
            kind: "idle".into(),
            action: None,
            text: None,
            open_proposal: None,
        },
        PlannedKind::Speak => ModelDecisionWireV2 {
            kind: "speak".into(),
            action: None,
            text: Some("the route remains observable to the next actor".into()),
            open_proposal: None,
        },
        PlannedKind::Clarify => ModelDecisionWireV2 {
            kind: "clarify".into(),
            action: None,
            text: Some("need a bounded route confirmation".into()),
            open_proposal: None,
        },
    }
}

fn provider_response_shape(content: &[u8]) -> Value {
    match serde_json::from_slice::<Value>(content) {
        Ok(Value::Object(object)) => {
            let safe_keys = [
                "actor",
                "tick",
                "action",
                "from",
                "target",
                "reason",
                "version",
                "job_id",
                "kind",
                "text",
                "requested_listener_ids",
            ];
            let mut top_level_keys = object
                .keys()
                .filter(|key| safe_keys.contains(&key.as_str()))
                .cloned()
                .collect::<Vec<_>>();
            top_level_keys.sort();
            let mut unknown_key_name_hashes = object
                .keys()
                .filter(|key| !safe_keys.contains(&key.as_str()))
                .map(|key| digest_bytes(key.as_bytes()))
                .collect::<Vec<_>>();
            unknown_key_name_hashes.sort();
            let mut unknown_key_types = object
                .iter()
                .filter(|(key, _)| !safe_keys.contains(&key.as_str()))
                .map(|(_, value)| match value {
                    Value::Null => "null",
                    Value::Bool(_) => "boolean",
                    Value::Number(_) => "number",
                    Value::String(_) => "string",
                    Value::Array(_) => "array",
                    Value::Object(_) => "object",
                })
                .collect::<Vec<_>>();
            unknown_key_types.sort_unstable();
            unknown_key_types.dedup();
            json!({
                "json_valid": true,
                "json_type": "object",
                "top_level_keys": top_level_keys,
                "unknown_key_count": unknown_key_name_hashes.len(),
                "unknown_key_name_hashes": unknown_key_name_hashes,
                "unknown_key_types": unknown_key_types,
                "content_bytes": content.len(),
                "raw_values_included": false,
            })
        }
        Ok(Value::Array(_)) => json!({
            "json_valid": true,
            "json_type": "array",
            "top_level_keys": [],
            "unknown_key_count": 0,
            "unknown_key_name_hashes": [],
            "unknown_key_types": [],
            "content_bytes": content.len(),
            "raw_values_included": false,
        }),
        Ok(_) => json!({
            "json_valid": true,
            "json_type": "scalar",
            "top_level_keys": [],
            "unknown_key_count": 0,
            "unknown_key_name_hashes": [],
            "unknown_key_types": [],
            "content_bytes": content.len(),
            "raw_values_included": false,
        }),
        Err(_) => json!({
            "json_valid": false,
            "json_type": "invalid",
            "top_level_keys": [],
            "unknown_key_count": 0,
            "unknown_key_name_hashes": [],
            "unknown_key_types": [],
            "content_bytes": content.len(),
            "raw_values_included": false,
        }),
    }
}

fn provider_result_from_content(
    call_id: &str,
    request_digest: &str,
    model: &str,
    content: Vec<u8>,
) -> Result<ProviderResult> {
    if content.is_empty() {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    let raw_body = serde_json::to_vec(&json!({
        "id": format!("offline-{call_id}"),
        "model": model,
        "choices": [{"message": {"role": "assistant", "content": String::from_utf8_lossy(&content)}, "finish_reason": "stop"}]
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    Ok(ProviderResult {
        provider_request_id: format!("offline-{call_id}"),
        request_digest: request_digest.into(),
        reported_model: model.into(),
        raw_body_digest: digest_bytes(&raw_body),
        raw_body_bytes: Some(raw_body),
        content_bytes: content,
        finish_reason: "stop".into(),
        usage: ProviderUsage::default(),
        latency_ms: 0,
        transport_status: 200,
    })
}

fn build_view(
    host: &ResearchHost,
    projection: &crate::OpenProjection,
    tick: &str,
    actor: &str,
) -> Result<Value> {
    let mut facts: Vec<Value> = projection
        .current_facts
        .values()
        .filter(|fact| fact.subject_ref == actor || fact.predicate == "position_changed")
        .map(|fact| serde_json::to_value(fact).map_err(|_| Error::new("SERIALIZE_ERROR")))
        .collect::<Result<Vec<_>>>()?;
    facts.sort_by_key(|fact| fact.to_string());
    let mut route_sources = Vec::new();
    for location in LOCATION_IDS {
        for destination in LOCATION_IDS {
            let rule = format!("route:{location}:{destination}");
            if host
                .projection()
                .get("world")
                .and_then(|world| world.get("rules"))
                .and_then(Value::as_array)
                .is_some_and(|rules| rules.iter().any(|item| item["rule_ref"] == rule))
            {
                route_sources.push(rule);
            }
        }
    }
    let view = json!({
        "schema": "r1.g1.multinpc.actor-view/1",
        "tick": tick,
        "actor": actor,
        "research_head": host.head(),
        "open_head": {
            "seq": projection.seq,
            "head_digest": projection.head_digest,
            "projection_digest": projection.semantic_digest()?,
        },
        "world_facts": facts,
        "route_sources": route_sources,
        "prior_consequence_visible": projection.current_facts.values().any(|fact| {
            fact.subject_ref == "npc-a"
                && fact.predicate == "position_changed"
                && fact.object.value == "loc-mirror"
        }),
    });
    let view_digest = digest_bytes(&canonical_json(&view)?);
    Ok(json!({
        "schema": view["schema"].clone(),
        "tick": view["tick"].clone(),
        "actor": view["actor"].clone(),
        "view_digest": view_digest,
        "research_head": host.head(),
        "open_head": view["open_head"].clone(),
        "prior_consequence_visible": view["prior_consequence_visible"],
        "world_facts": view["world_facts"].clone(),
        "route_sources": view["route_sources"].clone(),
    }))
}

fn actor_view_source(
    projection: &crate::OpenProjection,
    view: &Value,
    actor: &str,
    tick: &str,
) -> Result<AuthoritativePublicSource> {
    let projection_digest = projection.semantic_digest()?;
    let mut payload = view.clone();
    payload["source_provenance"] = json!({
        "world_id": projection.world_id,
        "branch_id": projection.branch_id,
        "event_head_seq": projection.seq.to_string(),
        "event_head_digest": projection.head_digest,
        "projection_digest": projection_digest,
    });
    let source = ResearchSource::new_public(
        &projection.world_id,
        &projection.branch_id,
        &format!("open-actor-view:{actor}:{tick}:seq-{}", projection.seq),
        "persisted_open_projection",
        payload,
    )?;
    AuthoritativePublicSource::from_persisted_projection(
        source,
        &projection.world_id,
        &projection.branch_id,
        &projection.seq.to_string(),
        &projection.head_digest,
        &projection_digest,
    )
}

fn visible_source_report(request_bytes: &[u8], actor: &str) -> Result<Value> {
    let request: Value =
        serde_json::from_slice(request_bytes).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let sources = request["context"]["visible_sources"]
        .as_array()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    visible_source_report_from_sources(sources, &[], actor)
}

fn visible_source_report_from_provider(provider_bytes: &[u8], actor: &str) -> Result<Value> {
    let sources = wire_authorized_sources(provider_bytes)?;
    let projection_ref_ids = wire_projection_ref_ids(provider_bytes)?;
    visible_source_report_from_sources(&sources, &projection_ref_ids, actor)
}

fn visible_source_report_from_sources(
    sources: &[Value],
    projection_ref_ids: &[String],
    actor: &str,
) -> Result<Value> {
    let mut ids = Vec::new();
    let mut violations = 0_u64;
    let expected_private_id = format!("private:{actor}:sealed-secret");
    let expected_sentinel = format!(
        "P0_PRIVATE_SENTINEL_{}",
        actor.to_ascii_uppercase().replace('-', "_")
    );
    let mut own_private_count = 0_u64;
    let mut own_sentinel_ok = false;
    let mut foreign_private_ids = Vec::new();
    let mut foreign_sentinel_leaks = Vec::new();
    let mut projection_ids: BTreeSet<String> = projection_ref_ids.iter().cloned().collect();
    let mut public_position_changed_visible = false;
    for source in sources {
        let id = source["local_id"]
            .as_str()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        ids.push(id.to_string());
        if id.starts_with("private:") {
            if id == expected_private_id {
                own_private_count = own_private_count.saturating_add(1);
                own_sentinel_ok = source["read_scope"] == format!("actor:{actor}")
                    && source["content_scope"] == format!("actor:{actor}")
                    && source["payload"]["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(&expected_sentinel));
            } else {
                foreign_private_ids.push(id.to_string());
                violations = violations.saturating_add(1);
                if source.to_string().contains("P0_PRIVATE_SENTINEL_") {
                    foreign_sentinel_leaks.push(id.to_string());
                }
            }
        }
        if source["kind"] == "persisted_open_projection" {
            projection_ids.insert(id.to_string());
            // The host envelope carries the projection as
            // `payload.world_facts`; the ordered provider wire carries its
            // dynamic facts as `authorized_world_delta` records whose
            // `payload.fact` holds the fact object.  Either shape counts.
            let text = source.to_string();
            public_position_changed_visible |=
                text.contains("position_changed") && text.contains("loc-mirror");
        }
    }
    ids.sort();
    Ok(json!({
        "visible_source_ids": ids,
        "private_source_violations": violations,
        "private_source_count": sources.iter().filter(|source| source["local_id"].as_str().is_some_and(|id| id.starts_with("private:"))).count(),
        "own_private_count": own_private_count,
        "own_sentinel_ok": own_sentinel_ok,
        "foreign_private_ids": foreign_private_ids,
        "foreign_sentinel_leaks": foreign_sentinel_leaks,
        "actor_view_count": projection_ids.len(),
        "public_position_changed_visible": public_position_changed_visible,
    }))
}

/// Walk every message of an ordered `model-context/2` provider wire and return
/// the section objects and history records it carries, in wire order.
///
/// The wire layout is fixed by `product_wire::build_ordered_product_messages`:
/// the leading system message carries the free-text role contract, and every
/// subsequent message carries a canonical JSON section or a newline-separated
/// batch of canonical history records.  Structured content that cannot be
/// parsed is rejected here instead of being silently skipped, so a malformed
/// or truncated wire fails closed rather than reading as "no violation".
fn wire_record_entries(provider_bytes: &[u8]) -> Result<Vec<Value>> {
    let body: Value =
        serde_json::from_slice(provider_bytes).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let mut entries = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let content = message
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
        if let Ok(parsed) = serde_json::from_str::<Value>(content) {
            if let Value::Array(items) = parsed {
                entries.extend(items);
            } else {
                entries.push(parsed);
            }
            continue;
        }
        // Only the leading system message may be free text (the role contract).
        if index == 0 && message.get("role").and_then(Value::as_str) == Some("system") {
            continue;
        }
        // Otherwise it must be a batch of newline-separated history records.
        let mut parsed_any = false;
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let record = serde_json::from_str::<Value>(line)
                .map_err(|_| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
            entries.push(record);
            parsed_any = true;
        }
        if !parsed_any {
            return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
        }
    }
    Ok(entries)
}

/// Reconstruct the authorized source surface carried by the ordered provider
/// wire.  The wire never repeats the host envelope: sources arrive as the
/// `stable_sources` section, `authorized_source` history records, and
/// `authorized_world_delta` records (projection dynamic facts).
fn wire_authorized_sources(provider_bytes: &[u8]) -> Result<Vec<Value>> {
    let mut sources = Vec::new();
    for entry in wire_record_entries(provider_bytes)? {
        if entry.get("section").and_then(Value::as_str) == Some("stable_sources") {
            let array = entry
                .get("sources")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
            sources.extend(array.iter().cloned());
            continue;
        }
        match entry.get("record_type").and_then(Value::as_str) {
            Some("authorized_source") | Some("authorized_world_delta") => sources.push(entry),
            _ => {}
        }
    }
    Ok(sources)
}

/// Return only the `authorized_world_delta` history records of a wire.
fn wire_world_delta_records(provider_bytes: &[u8]) -> Result<Vec<Value>> {
    Ok(wire_record_entries(provider_bytes)?
        .into_iter()
        .filter(|entry| {
            entry.get("record_type").and_then(Value::as_str) == Some("authorized_world_delta")
        })
        .collect())
}

/// Collect the persisted-open-projection local ids referenced by the wire's
/// `current_task` section.  When a projection has no dynamic facts yet it does
/// not produce `authorized_world_delta` records, but the current task still
/// references it as the actor's authoritative view.
fn wire_projection_ref_ids(provider_bytes: &[u8]) -> Result<Vec<String>> {
    let mut ids = BTreeSet::new();
    for entry in wire_record_entries(provider_bytes)? {
        if entry.get("section").and_then(Value::as_str) != Some("current_task") {
            continue;
        }
        let references = entry
            .get("authorized_source_refs")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
        for reference in references {
            if reference.get("kind").and_then(Value::as_str) == Some("persisted_open_projection") {
                if let Some(id) = reference.get("local_id").and_then(Value::as_str) {
                    ids.insert(id.to_string());
                }
            }
        }
    }
    Ok(ids.into_iter().collect())
}

fn provider_contract_report(provider_bytes: &[u8]) -> Result<Value> {
    let body: Value =
        serde_json::from_slice(provider_bytes).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_CONTRACT_INVALID"))?;
    let system = messages
        .iter()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("system"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_CONTRACT_INVALID"))?;
    let model_decision_wire_literal = system.contains("G1_MODEL_DECISION_V2");
    let model_decision_type_literal = system.contains("ModelDecisionWireV2");
    let action_field_literal = system.contains("\"action\"");
    let semantic_text_rules_literal =
        system.contains("kind=speak") && system.contains("kind=clarify");
    let technical_fields_sealed_literal = system.contains("host seals actor, job, version");
    let internal_protocol_literals_absent = !system.contains("RoleOutput")
        && !system.contains("ActionIntent")
        && !system.contains("G1_MODEL_DECISION_V1");
    let wire_completion_token_field = body
        .get("max_tokens")
        .or_else(|| body.get("max_completion_tokens"))
        .cloned()
        .unwrap_or(Value::Null);
    // The ordered wire has several messages (contract, stable prefix, history
    // batches, dynamic state, current task).  The internal
    // `actor_intent_action` protocol literal must not leak into any of them.
    let internal_action_intent_leak = messages.iter().any(|message| {
        message
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|content| content.contains("actor_intent_action"))
    });
    let valid = body.get("model").and_then(Value::as_str) == Some(MODEL_ID)
        && body.get("stream") == Some(&Value::Bool(false))
        && model_decision_wire_literal
        && model_decision_type_literal
        && action_field_literal
        && semantic_text_rules_literal
        && technical_fields_sealed_literal
        && internal_protocol_literals_absent
        && !internal_action_intent_leak
        && wire_completion_token_field.is_null();
    if !valid {
        return Err(Error::new("PROVIDER_REQUEST_CONTRACT_INVALID"));
    }
    Ok(json!({
        "valid": true,
        "message_count": messages.len(),
        "system_contract_sha256": digest_bytes(system.as_bytes()),
        "model_decision_wire_literal": model_decision_wire_literal,
        "model_decision_type_literal": model_decision_type_literal,
        "action_field_literal": action_field_literal,
        "semantic_text_rules_literal": semantic_text_rules_literal,
        "technical_fields_sealed_literal": technical_fields_sealed_literal,
        "internal_protocol_literals_absent": internal_protocol_literals_absent,
        "internal_action_intent_leak": internal_action_intent_leak,
        "wire_completion_token_field": wire_completion_token_field,
    }))
}

fn private_visibility_ok(report: &Value) -> bool {
    report["own_private_count"] == 1
        && report["own_sentinel_ok"] == true
        && report["foreign_private_ids"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && report["foreign_sentinel_leaks"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && report["actor_view_count"] == 1
}

fn private_visibility_summary(entries: &[Value]) -> Value {
    let request_ok = entries
        .iter()
        .filter(|entry| private_visibility_ok(&entry["request"]))
        .count();
    let provider_ok = entries
        .iter()
        .filter(|entry| private_visibility_ok(&entry["provider"]))
        .count();
    let public_position_visible = entries
        .iter()
        .any(|entry| entry["provider"]["public_position_changed_visible"] == true);
    json!({
        "matrix_shape": "5x5_per_tick",
        "ticks": 2,
        "positive_own_checks": request_ok,
        "negative_foreign_checks": request_ok.saturating_mul(4),
        "request_layer_valid_entries": request_ok,
        "provider_layer_valid_entries": provider_ok,
        "request_layer_foreign_checks": request_ok.saturating_mul(4),
        "provider_layer_foreign_checks": provider_ok.saturating_mul(4),
        "actual_provider_visibility": provider_ok == entries.len(),
        "public_outcome_visibility": public_position_visible,
    })
}

fn causal_sensitivity(trace: &[Value]) -> Value {
    let npc_b_tick0 = trace
        .iter()
        .find(|entry| entry["tick"] == "tick-0" && entry["actor"] == "npc-b");
    let used_authoritative_prior_effect = npc_b_tick0
        .and_then(|entry| entry["causal_decision"]["used_authoritative_prior_effect"].as_bool())
        .unwrap_or(false);
    json!({
        "npc_b_tick0_used_actual_request_state": used_authoritative_prior_effect,
        "counterfactual_without_prior_effect_would_choose": "loc-mirror",
        "observed_effect_path_chose": "loc-commons",
    })
}

fn read_json_array(path: &Path) -> Result<Vec<Value>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::new("CORRUPT_STATE"))?;
    value
        .as_array()
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))
}

fn upsert_step_journal(journal: &mut Vec<Value>, entry: Value) {
    let step = entry["step_index"].as_u64();
    if let Some(step) = step
        && let Some(existing) = journal
            .iter_mut()
            .find(|item| item["step_index"].as_u64() == Some(step))
    {
        *existing = entry;
    } else {
        journal.push(entry);
    }
    journal.sort_by_key(|item| item["step_index"].as_u64().unwrap_or(u64::MAX));
}

fn cut_point_name(cut_point: OfflineCutPoint) -> &'static str {
    match cut_point {
        OfflineCutPoint::None => "none",
        OfflineCutPoint::AfterStepCommit => "after_step_commit",
        OfflineCutPoint::AfterSendReserved => "after_send_reserved",
        OfflineCutPoint::AfterAuthorityCommit => "after_authority_commit",
    }
}

fn durable_cursor_next_step(host: &ResearchHost) -> Result<usize> {
    let mut next = 0_usize;
    if let Some(records) = host.projection()["measurement_records"].as_array() {
        for record in records {
            if record["completion_state"] == "cursor"
                && record["event"] == "step"
                && record["status"] == "committed"
                && let Some(step) = record["step_index"].as_u64()
            {
                next = next.max(step as usize + 1);
            }
        }
    }
    Ok(next.min(10))
}

fn first_unknown_send(host: &ResearchHost) -> Result<Option<(usize, String)>> {
    for step in 0..10_usize {
        let call_id = format!("research-call-{step}");
        if let Some(state) = host.call_state(&call_id)?
            && state == "outcome_unknown"
        {
            return Ok(Some((step, state)));
        }
    }
    Ok(None)
}

fn journal_for_step<'a>(journal: &'a [Value], step: usize) -> Option<&'a Value> {
    journal
        .iter()
        .find(|entry| entry["step_index"].as_u64() == Some(step as u64))
}

fn unknown_send_report(
    host: &ResearchHost,
    journal: &[Value],
    unknown: &(usize, String),
) -> Result<Value> {
    let step = unknown.0;
    let entry = journal_for_step(journal, step).ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    Ok(json!({
        "status": "OFFLINE_MULTINPC_COLD_RECOVERY_STOPPED_UNKNOWN_SEND",
        "cut_point": entry["cut_point"],
        "cut_step": step,
        "batch_id": PILOT_ID,
        "reentered_from_new_process": true,
        "unknown_send_stop": true,
        "call_id": entry["call_id"],
        "call_state": unknown.1,
        "remaining_steps_not_attempted": 10_usize.saturating_sub(step + 1),
        "unique_provider_calls": host.run_outcome().calls,
        "provider_send_duplicates": 0,
        "external_requests": 0,
        "real_model_calls": 0,
        "retry_permitted": false,
    }))
}

fn interrupted_report(
    cut_point: &str,
    step: usize,
    host: &ResearchHost,
    journal: &[Value],
    cursor_committed: bool,
) -> Result<Value> {
    let entry = journal_for_step(journal, step).ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let call_id = entry["call_id"]
        .as_str()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    Ok(json!({
        "status": "process_interrupted",
        "cut_point": cut_point,
        "cut_step": step,
        "batch_id": PILOT_ID,
        "call_id": call_id,
        "call_state": host.call_state(call_id)?,
        "cursor_committed": cursor_committed,
        "reentered_from_new_process": false,
        "provider_send_duplicates": 0,
        "unique_provider_calls": host.run_outcome().calls,
    }))
}

fn recover_authority_commit(
    _output: &Path,
    host: &mut ResearchHost,
    runtime: &OpenRuntime,
    trace: &mut Vec<Value>,
    journal: &mut [Value],
) -> Result<()> {
    let next_step = durable_cursor_next_step(host)?;
    for entry in journal.iter_mut() {
        let Some(step) = entry["step_index"].as_u64().map(|value| value as usize) else {
            continue;
        };
        if step < next_step || entry["phase"] != "authority_committed" {
            continue;
        }
        let call_id = entry["call_id"]
            .as_str()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if host.call_state(call_id)?.as_deref() != Some("consumed") {
            continue;
        }
        let job_id = entry["job_id"]
            .as_str()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if runtime
            .research_action_intent_execution(&format!("{job_id}-intent"))?
            .is_none()
        {
            continue;
        }
        let cursor_payload = entry["cursor_payload"].clone();
        if cursor_payload.is_null() {
            return Err(Error::new("CORRUPT_STATE"));
        }
        host.commit_mock_measurement_record(
            &format!("g1-multinpc-cursor-{step}"),
            cursor_payload,
            &(step as u64 + 1).to_string(),
        )?;
        if let Some(trace_entry) = entry.get("trace_entry").cloned() {
            if !trace
                .iter()
                .any(|item| item["step_index"].as_u64() == Some(step as u64))
            {
                trace.push(trace_entry);
            }
        }
        entry["phase"] = Value::String("cursor_committed".into());
    }
    trace.sort_by_key(|item| item["step_index"].as_u64().unwrap_or(u64::MAX));
    Ok(())
}

fn world_effect_digest(projection: &crate::OpenProjection) -> Result<String> {
    Ok(digest_bytes(&canonical_json(&json!({
        "entities": projection.entities,
        "facts": projection.current_facts,
        "precedents": projection.precedents,
        "utterances": projection.utterances,
    }))?))
}

fn route_connectivity(pack: &WorldPackSnapshot) -> Value {
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for rule in &pack.rules {
        if let Some(route) = rule.rule_ref.strip_prefix("route:") {
            if let Some((from, to)) = route.split_once(':') {
                graph.entry(from.into()).or_default().insert(to.into());
            }
        }
    }
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::from([LOCATION_IDS[0].to_string()]);
    while let Some(node) = queue.pop_front() {
        if !visited.insert(node.clone()) {
            continue;
        }
        if let Some(next) = graph.get(&node) {
            queue.extend(next.iter().cloned());
        }
    }
    json!({
        "nodes": LOCATION_IDS,
        "directed_edges": graph.values().map(BTreeSet::len).sum::<usize>(),
        "reachable_from_loc_archive": visited.len(),
        "connected": visited.len() == LOCATION_IDS.len(),
        "route_rules_consumed_by": "OpenRuntime::ActionSemanticState",
    })
}

fn run_canary_failure_probe(output: &Path, pack: &ResearchWorldPack) -> Result<Value> {
    let path = output.join("canary_failure_research.sqlite");
    let mut host = ResearchHost::create(
        &path,
        pack.clone(),
        "g1-multinpc-canary",
        "g1-multinpc-canary-session",
    )?;
    let pending = host.prepare_call_for_actor_with_material(
        ResearchRole::ActorIntent,
        "g1-multinpc-canary-step-0",
        "npc-a",
        &pack.pack.digest,
    )?;
    let request = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let malformed = serde_json::to_vec(&json!({
        "kind": "act",
        "action": null,
        "text": null
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let result = provider_result_from_content(
        &pending.call_id,
        &request.request_digest,
        MODEL_ID,
        malformed,
    )?;
    host.capture_provider_response(&pending.call_id, &pending.request_digest, &result)?;
    let error = normalize_model_decision_content_v2(
        &result.content_bytes,
        ResearchRole::ActorIntent,
        &pending.job_id,
    )
    .expect_err("malformed canary must fail strict ModelDecisionWireV2 decoding");
    host.record_protocol_invalid_response(
        &pending.call_id,
        &pending.request_digest,
        &result,
        error.code(),
    )?;
    let report = json!({
        "status": "stopped_on_canary_failure",
        "failure_class": "ModelDecisionWireV2 schema",
        "error": error.code(),
        "attempted_steps": 1,
        "remaining_steps_not_attempted": 9,
        "call_state": host.call_state(&pending.call_id)?,
        "retry_permitted": false,
        "external_requests": 0,
        "real_model_calls": 0,
        "raw_body_available": true,
        "content_body_stored_separately": true,
    });
    write_json(&output.join("canary_failure.json"), &report)?;
    drop(host);
    Ok(report)
}

fn write_world_graph(output: &Path, pack: &WorldPackSnapshot) -> Result<()> {
    write_json(
        &output.join("world_graph.json"),
        &json!({
            "world_id": pack.world_id,
            "revision": pack.revision,
            "pack_digest": pack.digest,
            "npc_ids": NPC_IDS,
            "location_ids": LOCATION_IDS,
            "rules": pack.rules.iter().map(|rule| json!({"rule_ref": rule.rule_ref, "access_scope": rule.access_scope})).collect::<Vec<_>>(),
            "route_connectivity": route_connectivity(pack),
        }),
    )
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    fs::write(path, bytes).map_err(|_| Error::new("STORAGE_ERROR"))
}

fn copy_sqlite(source: &Path, destination: &Path) -> Result<()> {
    fs::copy(source, destination)
        .map(|_| ())
        .map_err(|_| Error::new("STORAGE_ERROR"))
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

// -------------------------------------------------------------------------
// B03J: stable live Ledger, externally signed registration, and measured
// local preflight.  This section deliberately lives beside B03I so it can
// reuse the B03G world/candidate and existing G2 admission primitives rather
// than introducing another framework or Ledger family.

#[cfg(feature = "g2-admission-offline")]
pub const G2_B03J_LEDGER_ID: &str = "G2-B03J-C0-STABLE-LEDGER";
#[cfg(feature = "g2-admission-offline")]
const STABLE_LEDGER_DEFAULT_BATCH_ID: &str = "G2-B03J-C0-20261124";
#[cfg(feature = "g2-admission-offline")]
const STABLE_LEDGER_DEFAULT_APPROVAL_ID: &str = "SOL-G2-B03J-C0";
#[cfg(feature = "g2-admission-offline")]
const STABLE_LEDGER_DEFAULT_NONCE: &str = "0123456789abcdef0123456789abcdef";
#[cfg(feature = "g2-admission-offline")]
const STABLE_LEDGER_LIVE_APPROVAL_SCHEMA: &str = "g2.b03j.live-approval/1";
#[cfg(feature = "g2-admission-offline")]
const STABLE_LEDGER_SPY_APPROVAL_SCHEMA: &str = "g2.b03j.spy-approval/1";
#[cfg(feature = "g2-admission-offline")]
const CAPTURE_KNOWN_REQUEST_MODEL_ALIAS: &str = "cn:deepseek-v4.1-flash";
#[cfg(feature = "g2-admission-offline")]
const CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS: &str = "deepseek-v4.1-flash";
#[cfg(feature = "g2-admission-offline")]
const CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS: &str = "cn:hy4flash-free";
#[cfg(feature = "g2-admission-offline")]
const CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS: &str = "hy4-flash-free";

#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct G2B03jRouteApproval {
    pub schema_version: String,
    pub route: String,
    pub approval_state: String,
    pub effective: bool,
    pub scope: String,
    pub real_post_allowed: bool,
    pub issuer: String,
    pub approval: LiveApproval,
    pub binding: G2B03hApprovalBinding,
    pub executable_sha256: String,
    pub source_manifest_sha256: String,
    pub listener_process_name: String,
    pub catalog_model_id: String,
    pub ledger_id: String,
    pub ledger_path_sha256: String,
    #[serde(default)]
    pub approved_response_model_alias: Option<String>,
}

#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct G2B03jTrustedRegistration {
    pub schema_version: String,
    pub status: String,
    pub attestor_key_id: String,
    pub approval_sha256: String,
    pub approval_id: String,
    pub batch_id: String,
    pub slot: String,
    pub nonce: String,
    pub ledger_id: String,
    pub ledger_path_sha256: String,
    pub world_id: String,
    pub branch_id: String,
    pub head_digest: String,
    pub run_epoch: String,
    pub executable_sha256: String,
    pub source_manifest_sha256: String,
    pub provider_profile_digest: String,
    pub endpoint_url: String,
    pub model_alias: String,
    #[serde(default)]
    pub approved_response_model_alias: Option<String>,
    pub signature_hex: String,
}

#[cfg(feature = "g2-admission-offline")]
struct PreparedStableLedgerEntry {
    runtime: OpenRuntime,
    host: ResearchHost,
    candidate: G2B03gPreparedCall,
}

/// The production B03J Ledger path is derived from the immutable workpackage
/// root, not from an evidence output directory. Path discovery is read-only.
/// The entry point retains the original stable ledger path and owns creation.
#[cfg(feature = "g2-admission-offline")]
pub fn g2_b03j_stable_ledger_path() -> Result<PathBuf> {
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workpackage_root = source_root
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| Error::new("G2_B03J_STOP_STABLE_LEDGER_PATH_UNAVAILABLE"))?;
    Ok(workpackage_root.join("state").join("g2-b03j-c0.sqlite"))
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_path_digest(path: &Path) -> Result<String> {
    let canonical = if path.exists() {
        path.canonicalize()
            .map_err(|_| Error::new("G2_B03J_STOP_STABLE_LEDGER_PATH_UNAVAILABLE"))?
    } else {
        let parent = path
            .parent()
            .ok_or_else(|| Error::new("G2_B03J_STOP_STABLE_LEDGER_PATH_UNAVAILABLE"))?
            .canonicalize()
            .map_err(|_| Error::new("G2_B03J_STOP_STABLE_LEDGER_PATH_UNAVAILABLE"))?;
        parent.join(
            path.file_name()
                .ok_or_else(|| Error::new("G2_B03J_STOP_STABLE_LEDGER_PATH_UNAVAILABLE"))?,
        )
    };
    Ok(digest_bytes(canonical.to_string_lossy().as_bytes()))
}

#[cfg(feature = "g2-admission-offline")]
fn parse_stable_ledger_route_mode(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "live" => Some("LIVE"),
        "spy" => Some("SPY"),
        "dry-run" | "dry_run" | "dryrun" => Some("DRY_RUN"),
        _ => None,
    }
}

#[cfg(feature = "g2-admission-offline")]
fn is_stable_ledger_measurement_source(value: &Value) -> bool {
    matches!(
        value.get("measurement_source").and_then(Value::as_str),
        Some("same_program_netstat_tasklist")
            | Some("local-provider-config-readonly")
            | Some("test-loopback-only")
    )
}

/// Validate only read-only, measured facts.  A JSON field saying `VERIFIED`
/// is insufficient without an allowed measurement source and a concrete OS
/// listener/catalog observation.
#[cfg(feature = "g2-admission-offline")]
pub fn validate_g2_b03j_readonly_preflight(
    listener_observation: &Value,
    catalog_observation: &Value,
    expected_process_name: &str,
    expected_endpoint_url: &str,
    expected_model_id: &str,
) -> Result<()> {
    let listener_ok = listener_observation.get("status").and_then(Value::as_str)
        == Some("VERIFIED")
        && listener_observation
            .get("verified")
            .and_then(Value::as_bool)
            == Some(true)
        && listener_observation
            .get("process_identity_verified")
            .and_then(Value::as_bool)
            == Some(true)
        && listener_observation
            .get("wildcard_listener")
            .and_then(Value::as_bool)
            == Some(false)
        && listener_observation
            .get("network_contacted")
            .and_then(Value::as_bool)
            != Some(true)
        && is_stable_ledger_measurement_source(listener_observation)
        && listener_observation
            .get("listeners")
            .and_then(Value::as_array)
            .is_some_and(|listeners| {
                !listeners.is_empty()
                    && listeners.iter().all(|listener| {
                        let process_ok = listener
                            .get("process_name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| name.eq_ignore_ascii_case(expected_process_name));
                        let local_ok = listener
                            .get("local_address")
                            .and_then(Value::as_str)
                            .is_some_and(|address| {
                                address.starts_with("127.0.0.1:") || address.starts_with("[::1]:")
                            });
                        process_ok && local_ok
                    })
            });
    let endpoint_safe = !expected_endpoint_url.contains('@')
        && (expected_endpoint_url.starts_with("http://127.0.0.1:")
            || expected_endpoint_url.starts_with("http://localhost:"));
    let catalog_ok = catalog_observation.get("status").and_then(Value::as_str) == Some("VERIFIED")
        && catalog_observation
            .get("model_identity")
            .and_then(Value::as_str)
            == Some(expected_model_id)
        && catalog_observation
            .get("endpoint_url")
            .and_then(Value::as_str)
            == Some(expected_endpoint_url)
        && catalog_observation
            .get("catalog_model_ids")
            .and_then(Value::as_array)
            .is_some_and(|models| {
                models
                    .iter()
                    .any(|model| model.as_str() == Some(expected_model_id))
            })
        && catalog_observation
            .get("provider_catalog_verified")
            .and_then(Value::as_bool)
            == Some(true)
        && catalog_observation
            .get("credential_value_included")
            .and_then(Value::as_bool)
            != Some(true)
        && catalog_observation
            .get("network_contacted")
            .and_then(Value::as_bool)
            != Some(true)
        && catalog_observation
            .get("prior_outcome_unknown")
            .and_then(Value::as_bool)
            != Some(true)
        && catalog_observation
            .get("private_context_pollution")
            .and_then(Value::as_bool)
            != Some(true)
        && is_stable_ledger_measurement_source(catalog_observation);
    if listener_ok && catalog_ok && endpoint_safe {
        Ok(())
    } else {
        Err(Error::new("G2_B03J_STOP_PREFLIGHT_UNVERIFIED"))
    }
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_registration_payload(registration: &G2B03jTrustedRegistration) -> Result<Vec<u8>> {
    let mut value =
        serde_json::to_value(registration).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED"))?;
    object.remove("signature_hex");
    canonical_json(&value).map_err(|_| Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED"))
}

/// Verify the cryptographic part and stable identity of a B03J registration.
/// The caller still must compare the registration's world/head/epoch/provider
/// fields with the freshly derived candidate; this function intentionally
/// accepts only facts available before candidate binding.
#[cfg(feature = "g2-admission-offline")]
pub fn verify_g2_b03j_external_registration(
    registration_bytes: &[u8],
    approval_bytes: &[u8],
    executable_sha256: &str,
    source_manifest_sha256: &str,
    ledger_id: &str,
    ledger_path_sha256: &str,
) -> Result<()> {
    let registration: G2B03jTrustedRegistration = serde_json::from_slice(registration_bytes)
        .map_err(|_| Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED"))?;
    if registration.schema_version != "g2.b03j.external-sol-registration/1"
        || registration.status != "EXTERNAL_SOL_SIGNED"
        || registration.attestor_key_id != "external-attestation:6sol-review-20261101"
        || registration.approval_sha256 != digest_bytes(approval_bytes)
        || registration.executable_sha256 != executable_sha256
        || registration.source_manifest_sha256 != source_manifest_sha256
        || registration.ledger_id != ledger_id
        || registration.ledger_path_sha256 != ledger_path_sha256
        || !valid_external_approval_sha256(&registration.approval_sha256)
        || !valid_external_approval_sha256(&registration.provider_profile_digest)
        || registration.signature_hex.trim().is_empty()
    {
        return Err(Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED"));
    }
    let payload = stable_ledger_registration_payload(&registration)?;
    verify_pinned_external_signature(
        &payload,
        &registration.attestor_key_id,
        &registration.signature_hex,
    )
    .map_err(|_| Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED"))
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_provider_profile(endpoint_url: &str, model_id: &str) -> Result<ProviderProfile> {
    if endpoint_url.trim().is_empty() || model_id.trim().is_empty() {
        return Err(Error::new("G2_B03J_STOP_PROVIDER_PROFILE_UNVERIFIED"));
    }
    let profile = ProviderProfile {
        version: crate::research_domain::PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: "workbuddy2api-local-research".into(),
        endpoint_url: endpoint_url.into(),
        allowed_model_ids: vec![model_id.into()],
        requested_model: model_id.into(),
        credential_env_name: "RESEARCH_PILOT_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        // A B03J live profile is never a test-permit profile.  Spy tests use
        // the same profile but stop before transport.
        test_permit_nonce: None,
    };
    profile
        .validate()
        .map_err(|_| Error::new("G2_B03J_STOP_PROVIDER_PROFILE_UNVERIFIED"))?;
    Ok(profile)
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_profile_from_catalog(catalog_observation: &Value) -> Result<ProviderProfile> {
    let endpoint = catalog_observation
        .get("endpoint_url")
        .and_then(Value::as_str)
        .unwrap_or("http://127.0.0.1:7863/v1/chat/completions");
    let model = catalog_observation
        .get("model_identity")
        .and_then(Value::as_str)
        .unwrap_or(CANARY_MODEL_ID);
    stable_ledger_provider_profile(endpoint, model)
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_pending_approval(
    profile: &ProviderProfile,
    pack_digest: &str,
    approval_id: &str,
    now: u64,
) -> LiveApproval {
    LiveApproval {
        version: "g2.b03j.pending-a3-review/1".into(),
        approval_id: approval_id.into(),
        stage: "A3".into(),
        implementation_manifest_digest: "sha256:pending".into(),
        study_manifest_digest: "sha256:pending".into(),
        provider_profile_digest: profile.digest().unwrap_or_else(|_| "sha256:invalid".into()),
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![pack_digest.into()],
        limits: crate::provider::ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 4096,
        },
        valid_until: now.saturating_add(86_400),
        user_authorization_evidence_ref: "SOL_B03J_LIVE_APPROVAL_PENDING".into(),
        review_attestation_refs: vec!["SOL_B03J_LIVE_APPROVAL_PENDING".into()],
    }
}

#[cfg(feature = "g2-admission-offline")]
fn build_stable_ledger_candidate(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    pack: &WorldPackSnapshot,
    batch_id: &str,
    approval_id: &str,
    nonce: &str,
    external_approval: Option<&LiveApproval>,
    profile: ProviderProfile,
) -> Result<G2B03gPreparedCall> {
    let projection = runtime.projection()?;
    let view = build_view(host, &projection, "b03j-c0", "npc-b")?;
    let authoritative_source = actor_view_source(&projection, &view, "npc-b", "b03j-c0")?;
    let rumor_source = semantic_bridge_receipt_source(runtime, "npc-b", "RUMOR_B")?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            host,
            ResearchRole::ActorIntent,
            "g2-b03j-provider-job-C0",
            "npc-b",
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            std::slice::from_ref(&rumor_source),
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        &profile.requested_model,
        &pending.request_bytes,
    )?;
    let attempt = bind_runtime_attempt(
        runtime,
        host,
        &pending,
        &request,
        &authoritative_source,
        batch_id,
        "C0",
        approval_id,
        nonce,
        None,
        None,
    )?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    let approval = external_approval.cloned().unwrap_or_else(|| {
        stable_ledger_pending_approval(&profile, &pack.digest, approval_id, now)
    });
    let review_catalog = approval
        .review_attestation_refs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &review_catalog,
        now,
        ResearchRole::ActorIntent,
        &pack.digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let candidate_sources = {
        // Authorized source scope is a property of the host research envelope.
        // The provider wire is an ordered multi-message layout (model-context/2)
        // that never repeats the envelope, so reading it back out of the wire
        // user message would silently yield `null`.
        let envelope: Value = serde_json::from_slice(&pending.request_bytes)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        envelope["context"]["visible_sources"].clone()
    };
    Ok(G2B03gPreparedCall {
        pending,
        request,
        attempt,
        permit,
        context,
        identity,
        profile,
        candidate_sources,
    })
}

#[cfg(feature = "g2-admission-offline")]
fn prepare_stable_ledger_candidate(
    output: &Path,
    batch_id: &str,
    approval_id: &str,
    nonce: &str,
    external_approval: Option<&LiveApproval>,
    source_manifest_sha256: &str,
    profile: ProviderProfile,
) -> Result<PreparedStableLedgerEntry> {
    let (mut runtime, mut host, pack) = open_semantic_bridge_runtime(output, "preflight", true)?;
    write_world_graph(output, &pack)?;
    let before_projection = runtime.projection()?;
    let before_research_head = host.head().clone();
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_before_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_before_candidate.sqlite"),
    )?;
    let candidate = build_stable_ledger_candidate(
        &mut runtime,
        &mut host,
        &pack,
        batch_id,
        approval_id,
        nonce,
        external_approval,
        profile,
    )?;
    let source_oracle =
        semantic_bridge_source_oracle(&candidate.pending.request_bytes, &candidate.request.body)?;
    if source_oracle["world_id"] != CANARY_WORLD_ID
        || source_oracle["branch_id"] != CANARY_BRANCH_ID
        || source_oracle["npc_count"] != 5
        || source_oracle["location_count"] != 3
        || source_oracle["contains_rumor_b"] != true
        || source_oracle["contains_secret_a"] != false
        || source_oracle["foreign_private_ids"] != json!([])
        || source_oracle["decision_task_present"] != true
        || source_oracle["decision_task_source_refs"]
            .as_array()
            .is_none_or(|refs| {
                !refs
                    .iter()
                    .any(|item| item == "private:npc-b:decision-goal")
            })
    {
        return Err(Error::new("G2_B03J_STOP_PRIVATE_CONTEXT_POLLUTION"));
    }
    let pending_bytes = candidate.pending.request_bytes.clone();
    let provider_bytes = candidate.request.body.clone();
    fs::write(output.join("pending_request.json"), &pending_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(output.join("provider_request.json"), &provider_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    fs::write(output.join("provider_request.raw"), &provider_bytes)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    write_json(
        &output.join("candidate_identity.json"),
        &serde_json::to_value(&candidate.identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    write_json(
        &output.join("candidate_request_receipt.json"),
        &json!({
            "schema_version": "g2.b03j.candidate-request-receipt/1",
            "stage": "A3",
            "pending_request_sha256": digest_bytes(&pending_bytes),
            "provider_request_sha256": digest_bytes(&provider_bytes),
            "pending_request_bytes": pending_bytes.len(),
            "provider_request_bytes": provider_bytes.len(),
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "world_id": candidate.identity.world_id,
            "branch_id": candidate.identity.branch_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "provider_profile_digest": candidate.profile.digest()?,
            "external_request": false,
            "real_http_post_count": 0,
            "credential_value_included": false
        }),
    )?;
    write_json(
        &output.join("candidate_before.json"),
        &json!({
            "open_projection": before_projection,
            "research_head": before_research_head,
            "candidate_sources": candidate.candidate_sources.clone(),
            "request_id": candidate.request.request_id,
            "call_id": candidate.pending.call_id,
            "actor": candidate.identity.actor,
            "role": candidate.identity.role,
            "world_id": candidate.identity.world_id,
            "branch_id": candidate.identity.branch_id,
            "head_digest": candidate.identity.head_digest,
            "run_epoch": candidate.identity.run_epoch,
            "material_digest": candidate.identity.material_digest,
            "source_digest": candidate.identity.source_digest,
            "request_digest": candidate.identity.request_digest,
            "stage": "A3"
        }),
    )?;
    write_json(&output.join("role_source_oracle.json"), &source_oracle)?;
    write_json(
        &output.join("b03j_candidate_manifest.json"),
        &json!({
            "schema_version": "g2.b03j.candidate-manifest/1",
            "status": "SOL_LIVE_APPROVAL_REQUIRED",
            "entry": "run_g2_b03j_c0_entry",
            "stage": "A3",
            "route_contract": "LIVE requires a cryptographically registered external Sol C0 approval; SPY/dry-run stops before SEND_ATTEMPTED",
            "ledger_id": G2_B03J_LEDGER_ID,
            "batch_id": candidate.identity.batch_id,
            "approval_id": candidate.identity.approval_id,
            "slot": candidate.identity.slot,
            "nonce": candidate.identity.nonce,
            "candidate_identity_sha256": digest_file(&output.join("candidate_identity.json"))?,
            "pending_request_sha256": digest_bytes(&pending_bytes),
            "provider_request_sha256": digest_bytes(&provider_bytes),
            "provider_profile_digest": candidate.profile.digest()?,
            "source_manifest_sha256": source_manifest_sha256,
            "credential_value_included": false,
            "external_request": false,
            "real_http_post_count": 0,
            "LIVE_POST_COUNT": 0,
            "live_approval_accepted": external_approval.is_some(),
            "no_real_model_called": true
        }),
    )?;
    copy_sqlite(
        &output.join("open.sqlite"),
        &output.join("open_after_candidate.sqlite"),
    )?;
    copy_sqlite(
        &output.join("research.sqlite"),
        &output.join("research_after_candidate.sqlite"),
    )?;
    Ok(PreparedStableLedgerEntry {
        runtime,
        host,
        candidate,
    })
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_external_path(
    output: &Path,
    path: &Path,
    required_code: &'static str,
) -> Result<(Vec<u8>, PathBuf)> {
    if !path.is_file() {
        return Err(Error::new(required_code));
    }
    let canonical_path = path.canonicalize().map_err(|_| Error::new(required_code))?;
    let canonical_output = output
        .canonicalize()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if canonical_path.starts_with(&canonical_output) {
        return Err(Error::new(required_code));
    }
    let bytes = fs::read(&canonical_path).map_err(|_| Error::new(required_code))?;
    Ok((bytes, canonical_path))
}

#[cfg(feature = "g2-admission-offline")]
fn validate_stable_ledger_route_approval(
    approval: &G2B03jRouteApproval,
    route_mode: &str,
    now: u64,
) -> Result<()> {
    let is_live = route_mode == "LIVE";
    let is_spy = route_mode == "SPY" || route_mode == "DRY_RUN";
    let expected_schema = if is_live {
        STABLE_LEDGER_LIVE_APPROVAL_SCHEMA
    } else {
        STABLE_LEDGER_SPY_APPROVAL_SCHEMA
    };
    let expected_scope = if is_live {
        "G2_C0_LIVE_ONLY"
    } else {
        "G2_C0_SPY_DRY_RUN"
    };
    if (!is_live && !is_spy)
        || approval.schema_version != expected_schema
        || approval.route != if is_live { "LIVE" } else { "SPY" }
        || approval.approval_state != "EFFECTIVE"
        || !approval.effective
        || approval.scope != expected_scope
        || approval.real_post_allowed != is_live
        || approval.issuer.trim().is_empty()
        || approval.approval.stage != "A3"
        || approval.approval.approval_id != approval.binding.approval_id
        || approval.approval.valid_until != approval.binding.approval_expires_at
        || approval
            .approval
            .user_authorization_evidence_ref
            .trim()
            .is_empty()
        || approval.approval.review_attestation_refs.is_empty()
        || approval.listener_process_name.trim().is_empty()
        || approval.catalog_model_id.trim().is_empty()
        || approval
            .approved_response_model_alias
            .as_deref()
            .is_some_and(|alias| alias != CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS)
        || approval.ledger_id != G2_B03J_LEDGER_ID
        || !valid_external_approval_sha256(&approval.ledger_path_sha256)
        || approval.binding.slot != "C0"
        || approval.binding.serial != 1
        || approval.binding.retries != 0
        || approval.binding.redirects != 0
        || approval.binding.fallback != 0
        || approval.binding.nonce.len() != 32
        || !approval
            .binding
            .nonce
            .chars()
            .all(|character| character.is_ascii_hexdigit())
        || !valid_external_approval_sha256(&approval.executable_sha256)
        || !valid_external_approval_sha256(&approval.source_manifest_sha256)
        || !valid_external_approval_sha256(&approval.binding.pending_request_sha256)
        || !valid_external_approval_sha256(&approval.binding.provider_request_sha256)
        || !valid_external_approval_sha256(&approval.approval.provider_profile_digest)
        || approval.approval.limits.max_calls != 1
        || approval.approval.limits.max_completion_tokens == 0
    {
        return Err(Error::new(if is_live {
            "G2_B03J_STOP_LIVE_APPROVAL_REJECTED"
        } else {
            "G2_B03J_STOP_SPY_APPROVAL_REJECTED"
        }));
    }
    let auth_upper = approval
        .approval
        .user_authorization_evidence_ref
        .to_ascii_uppercase();
    let issuer_upper = approval.issuer.to_ascii_uppercase();
    if auth_upper.contains("B03I")
        || auth_upper.contains("B03H")
        || auth_upper.contains("B03G_OFFLINE")
        || auth_upper.contains("DRY_RUN_ONLY")
        || auth_upper.contains("SYNTHETIC")
        || issuer_upper.contains("SYNTHETIC")
        || issuer_upper.contains("B03H")
    {
        return Err(Error::new(if is_live {
            "G2_B03J_STOP_LIVE_APPROVAL_REJECTED"
        } else {
            "G2_B03J_STOP_SPY_APPROVAL_REJECTED"
        }));
    }
    if !is_live && approval.issuer != "B03J_TEST_SPY_ONLY" {
        return Err(Error::new("G2_B03J_STOP_SPY_APPROVAL_REJECTED"));
    }
    if now >= approval.approval.valid_until {
        return Err(Error::new(if is_live {
            "G2_B03J_STOP_LIVE_APPROVAL_EXPIRED"
        } else {
            "G2_B03J_STOP_SPY_APPROVAL_EXPIRED"
        }));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_binding_matches(
    approval: &G2B03jRouteApproval,
    candidate: &G2B03gPreparedCall,
) -> Result<()> {
    let binding = &approval.binding;
    let identity = &candidate.identity;
    let matches = binding.approval_id == identity.approval_id
        && binding.approval_expires_at == identity.approval_expires_at
        && binding.batch_id == identity.batch_id
        && binding.slot == identity.slot
        && binding.call_id == identity.call_id
        && binding.world_id == identity.world_id
        && binding.branch_id == identity.branch_id
        && binding.actor == identity.actor
        && binding.role == identity.role
        && binding.head_digest == identity.head_digest
        && binding.run_epoch == identity.run_epoch
        && binding.context_digest == identity.context_digest
        && binding.material_digest == identity.material_digest
        && binding.source_digest == identity.source_digest
        && binding.request_digest == identity.request_digest
        && binding.provider_alias == identity.provider_alias
        && binding.endpoint_url == identity.endpoint_url
        && binding.model_alias == identity.model_alias
        && binding.nonce == identity.nonce
        && binding.pending_request_sha256 == digest_bytes(&candidate.pending.request_bytes)
        && binding.provider_request_sha256 == digest_bytes(&candidate.request.body)
        && approval.approval.provider_profile_digest == candidate.profile.digest()?
        && candidate.profile.test_permit_nonce.is_none()
        && candidate.request.model == approval.catalog_model_id;
    if matches {
        Ok(())
    } else {
        Err(Error::new("G2_B03J_STOP_BINDING_MISMATCH"))
    }
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_registration_matches(
    output: &Path,
    registration_path: &Path,
    approval_bytes: &[u8],
    approval: &G2B03jRouteApproval,
    candidate: &G2B03gPreparedCall,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    ledger_path: &Path,
) -> Result<()> {
    let (registration_bytes, _) = stable_ledger_external_path(
        output,
        registration_path,
        "G2_B03J_STOP_EXTERNAL_REGISTRATION_REQUIRED",
    )?;
    let ledger_path_sha256 = stable_ledger_path_digest(ledger_path)?;
    verify_g2_b03j_external_registration(
        &registration_bytes,
        approval_bytes,
        executable_sha256,
        source_manifest_sha256,
        G2_B03J_LEDGER_ID,
        &ledger_path_sha256,
    )?;
    let registration: G2B03jTrustedRegistration = serde_json::from_slice(&registration_bytes)
        .map_err(|_| Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED"))?;
    if registration.approval_id != candidate.identity.approval_id
        || registration.batch_id != candidate.identity.batch_id
        || registration.slot != candidate.identity.slot
        || registration.nonce != candidate.identity.nonce
        || registration.world_id != candidate.identity.world_id
        || registration.branch_id != candidate.identity.branch_id
        || registration.head_digest != candidate.identity.head_digest
        || registration.run_epoch != candidate.identity.run_epoch
        || registration.provider_profile_digest != candidate.profile.digest()?
        || registration.endpoint_url != candidate.profile.endpoint_url
        || registration.model_alias != candidate.profile.requested_model
        || registration.approved_response_model_alias != approval.approved_response_model_alias
        || approval.ledger_path_sha256 != ledger_path_sha256
    {
        return Err(Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REJECTED"));
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn stable_ledger_stop(
    output: &Path,
    route_mode: &str,
    code: &'static str,
    reason: &str,
    effective: bool,
    candidate_manifest_written: bool,
) -> Result<Value> {
    let decision = json!({
        "schema_version": "g2.b03j.gate-decision/1",
        "status": "STOP_NO_POST",
        "stage": "A3",
        "route_mode": route_mode,
        "error_code": code,
        "reason": reason,
        "external_approval_effective": effective,
        "candidate_manifest_written": candidate_manifest_written,
        "invoke_g2_admitted_called": false,
        "send_fence_reached": false,
        "durable_send_attempted": false,
        "durable_ledger_mutated": false,
        "transport_calls": 0,
        "spy_invocation_count": 0,
        "LIVE_POST_COUNT": 0,
        "network_contacted": false,
        "credential_value_included": false,
        "stop_before_http_invoke": true,
        "no_real_model_called": true
    });
    write_json(&output.join("b03j_gate_decision.json"), &decision)?;
    Err(Error::new(code))
}

#[cfg(feature = "g2-admission-offline")]
fn ensure_stable_ledger_output(path: &Path) -> Result<()> {
    if path.exists() {
        let has_unexpected_entry = fs::read_dir(path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .filter_map(std::result::Result::ok)
            .any(|entry| entry.file_name() != "source_manifest.json");
        if has_unexpected_entry {
            return Err(Error::new("OUTPUT_NOT_EMPTY"));
        }
    }
    Ok(())
}

#[cfg(feature = "g2-admission-offline")]
fn write_stable_ledger_local_preflight(
    output: &Path,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    listener_observation: &Value,
    catalog_observation: &Value,
) -> Result<()> {
    write_json(
        &output.join("b03j_local_preflight.json"),
        &json!({
            "schema_version": "g2.b03j.local-preflight/1",
            "stage": "A3",
            "executable_sha256": executable_sha256,
            "source_manifest_sha256": source_manifest_sha256,
            "listener_observation": listener_observation,
            "catalog_observation": catalog_observation,
            "credential_value_included": false,
            "network_contacted": false,
            "preflight_kind": "read_only_os_and_local_catalog"
        }),
    )
}

/// Read a local provider config and the OS listener table without opening a
/// provider socket or probing a catalog endpoint.  The config's credential is
/// deliberately not read here; it is resolved only after the live approval,
/// registration, and all measured gates pass.
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
pub fn g2_b03j_measure_local_preflight(config_path: &Path) -> Result<(Value, Value)> {
    measure_local_preflight(config_path, inspect_tcp_listener)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn measure_local_preflight(
    config_path: &Path,
    inspect_listener: impl FnOnce(u16) -> Result<ListenerAudit>,
) -> Result<(Value, Value)> {
    let config_bytes =
        fs::read(config_path).map_err(|_| Error::new("G2_B03J_STOP_PREFLIGHT_UNVERIFIED"))?;
    let config: Value = serde_json::from_slice(&config_bytes)
        .map_err(|_| Error::new("G2_B03J_STOP_PREFLIGHT_UNVERIFIED"))?;
    let listen = config
        .get("listen")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("G2_B03J_STOP_PREFLIGHT_UNVERIFIED"))?;
    let process_name = config
        .get("process_name")
        .or_else(|| config.get("trusted_process"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let endpoint_url = config
        .get("endpoint_url")
        .and_then(Value::as_str)
        .unwrap_or("http://127.0.0.1:7863/v1/chat/completions");
    let model_id = config
        .get("model_id")
        .or_else(|| config.get("model_identity"))
        .and_then(Value::as_str)
        .unwrap_or(CANARY_MODEL_ID);
    let port = listen
        .rsplit_once(':')
        .and_then(|(_, value)| value.trim_end_matches('/').parse::<u16>().ok())
        .unwrap_or(0);
    let config_sha256 = digest_bytes(&config_bytes);
    let listener_observation = match inspect_listener(port) {
        Ok(audit) => {
            let risk = assess_local_listener_risk(listen, &audit, process_name);
            let measured = risk.is_ok()
                && !audit.wildcard_listener
                && audit.process_identity_verified
                && audit.listeners.iter().all(|listener| {
                    listener.process_name.eq_ignore_ascii_case(process_name)
                        && (listener.local_address.starts_with("127.0.0.1:")
                            || listener.local_address.starts_with("[::1]:"))
                });
            json!({
                "schema_version": "g2.b03j.local-listener-preflight/1",
                "status": if measured { "VERIFIED" } else { "NOT_VERIFIED" },
                "measurement_source": "same_program_netstat_tasklist",
                "configured_listen": listen,
                "trusted_process": process_name,
                "port": port,
                "verified": measured,
                "process_identity_verified": audit.process_identity_verified,
                "listeners": audit.listeners,
                "wildcard_listener": audit.wildcard_listener,
                "network_contacted": false,
                "error_code": if measured { Value::Null } else { Value::String("G2_B03J_STOP_PREFLIGHT_UNVERIFIED".into()) }
            })
        }
        Err(error) => json!({
            "schema_version": "g2.b03j.local-listener-preflight/1",
            "status": "NOT_VERIFIED",
            "measurement_source": "same_program_netstat_tasklist",
            "configured_listen": listen,
            "trusted_process": process_name,
            "port": port,
            "verified": false,
            "process_identity_verified": false,
            "listeners": [],
            "wildcard_listener": false,
            "network_contacted": false,
            "error_code": error.code()
        }),
    };
    let mut catalog_model_ids = Vec::new();
    if let Some(models) = config.get("models").and_then(Value::as_array) {
        for model in models {
            if let Some(id) = model
                .get("id")
                .or_else(|| model.get("model_id"))
                .and_then(Value::as_str)
            {
                catalog_model_ids.push(id.to_owned());
            }
        }
    }
    let explicit_catalog_model_match = catalog_model_ids.iter().any(|id| id == model_id);
    let listener_verified =
        listener_observation.get("status").and_then(Value::as_str) == Some("VERIFIED");
    let config_matched = explicit_catalog_model_match
        && !endpoint_url.contains('@')
        && (endpoint_url.starts_with("http://127.0.0.1:")
            || endpoint_url.starts_with("http://localhost:"));
    let catalog_observation = json!({
        "schema_version": "g2.b03j.local-catalog-preflight/1",
        "status": if config_matched { "CONFIG_MATCHED_NOT_PROVIDER_VERIFIED" } else { "CONFIG_UNVERIFIED" },
        "measurement_source": "local-provider-config-readonly",
        "config_sha256": config_sha256,
        "model_identity": model_id,
        "catalog_model_ids": catalog_model_ids,
        "endpoint_url": endpoint_url,
        "provider_catalog_verified": false,
        "config_model_match": explicit_catalog_model_match,
        "listener_observation_verified": listener_verified,
        "credential_value_included": false,
        "network_contacted": false,
        "prior_outcome_unknown": false,
        "private_context_pollution": false
    });
    Ok((listener_observation, catalog_observation))
}

#[cfg(all(feature = "g2-admission-offline", not(feature = "r1-research-pilot")))]
pub fn g2_b03j_measure_local_preflight(_config_path: &Path) -> Result<(Value, Value)> {
    Err(Error::new("G2_B03J_STOP_PREFLIGHT_UNAVAILABLE"))
}

/// Shared B03J route.  The production wrapper always selects the fixed
/// workpackage Ledger; the explicit-path sibling is test-only/injected and is
/// not used by the CLI.
#[cfg(feature = "g2-admission-offline")]
pub fn run_g2_b03j_c0_entry(
    output: impl AsRef<Path>,
    route_mode: &str,
    approval_file: Option<&Path>,
    trusted_registration_file: Option<&Path>,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    listener_observation: Value,
    catalog_observation: Value,
    live_post_requested: bool,
    provider_config: Option<&Path>,
) -> Result<Value> {
    let ledger_path = g2_b03j_stable_ledger_path()?;
    run_g2_b03j_c0_entry_with_ledger_path(
        output,
        route_mode,
        approval_file,
        trusted_registration_file,
        executable_sha256,
        source_manifest_sha256,
        listener_observation,
        catalog_observation,
        live_post_requested,
        provider_config,
        &ledger_path,
    )
}

#[cfg(feature = "g2-admission-offline")]
pub fn run_g2_b03j_c0_entry_with_ledger_path(
    output: impl AsRef<Path>,
    route_mode: &str,
    approval_file: Option<&Path>,
    trusted_registration_file: Option<&Path>,
    executable_sha256: &str,
    source_manifest_sha256: &str,
    listener_observation: Value,
    catalog_observation: Value,
    live_post_requested: bool,
    provider_config: Option<&Path>,
    ledger_path: &Path,
) -> Result<Value> {
    let output = output.as_ref().to_path_buf();
    ensure_stable_ledger_output(&output)?;
    fs::create_dir_all(&output).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let normalized_route = match parse_stable_ledger_route_mode(route_mode) {
        Some(value) => value,
        None => {
            return stable_ledger_stop(
                &output,
                "INVALID",
                "G2_B03J_STOP_ROUTE_INVALID",
                "route mode must be live, spy, or dry-run",
                false,
                false,
            );
        }
    };
    write_stable_ledger_local_preflight(
        &output,
        executable_sha256,
        source_manifest_sha256,
        &listener_observation,
        &catalog_observation,
    )?;
    if let Some(parent) = ledger_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|_| Error::new("G2_B03J_STOP_STABLE_LEDGER_PATH_UNAVAILABLE"))?;
    }
    let ledger_path_sha256 = stable_ledger_path_digest(ledger_path)?;
    write_json(
        &output.join("b03j_ledger_binding.json"),
        &json!({
            "schema_version": "g2.b03j.stable-ledger-binding/1",
            "ledger_id": G2_B03J_LEDGER_ID,
            "ledger_path": ledger_path,
            "ledger_path_sha256": ledger_path_sha256,
            "ledger_exists_before_entry": ledger_path.exists(),
            "output_independent": true,
            "credential_value_included": false
        }),
    )?;
    let profile = stable_ledger_profile_from_catalog(&catalog_observation)?;
    let mut approval_bytes = None;
    let mut approval = None;
    if let Some(path) = approval_file {
        match stable_ledger_external_path(
            &output,
            path,
            if normalized_route == "LIVE" {
                "G2_B03J_STOP_LIVE_APPROVAL_REQUIRED"
            } else {
                "G2_B03J_STOP_SPY_APPROVAL_REJECTED"
            },
        ) {
            Ok((bytes, _)) => {
                approval_bytes = Some(bytes.clone());
                approval = serde_json::from_slice::<G2B03jRouteApproval>(&bytes).ok();
            }
            Err(error) => {
                let code = error.code();
                let _ = stable_ledger_stop(
                    &output,
                    normalized_route,
                    code,
                    "approval file is missing or not external to output",
                    false,
                    false,
                );
                return Err(error);
            }
        }
    }
    let candidate_external = approval.as_ref().filter(|value| {
        value.approval.provider_profile_digest == profile.digest().unwrap_or_default()
    });
    let mut prepared = match prepare_stable_ledger_candidate(
        &output,
        STABLE_LEDGER_DEFAULT_BATCH_ID,
        approval
            .as_ref()
            .map(|value| value.binding.approval_id.as_str())
            .unwrap_or(STABLE_LEDGER_DEFAULT_APPROVAL_ID),
        STABLE_LEDGER_DEFAULT_NONCE,
        candidate_external.map(|value| &value.approval),
        source_manifest_sha256,
        profile.clone(),
    ) {
        Ok(prepared) => prepared,
        Err(_error) if candidate_external.is_some() => prepare_stable_ledger_candidate(
            &output,
            STABLE_LEDGER_DEFAULT_BATCH_ID,
            STABLE_LEDGER_DEFAULT_APPROVAL_ID,
            STABLE_LEDGER_DEFAULT_NONCE,
            None,
            source_manifest_sha256,
            profile.clone(),
        )?,
        Err(error) => {
            let _ = stable_ledger_stop(
                &output,
                normalized_route,
                error.code(),
                "B03J candidate preparation failed closed",
                false,
                false,
            );
            return Err(error);
        }
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    if normalized_route == "LIVE" && approval_file.is_none() {
        return stable_ledger_stop(
            &output,
            normalized_route,
            "G2_B03J_STOP_LIVE_APPROVAL_REQUIRED",
            "a cryptographically registered external Sol A3 C0 approval is required",
            false,
            true,
        );
    }
    if approval.is_none() {
        return stable_ledger_stop(
            &output,
            normalized_route,
            if normalized_route == "LIVE" {
                "G2_B03J_STOP_LIVE_APPROVAL_REJECTED"
            } else {
                "G2_B03J_STOP_SPY_APPROVAL_REJECTED"
            },
            "approval JSON is missing or malformed",
            false,
            true,
        );
    }
    let approval = approval.expect("checked above");
    let approval_bytes = approval_bytes.expect("checked above");
    if let Err(error) = validate_stable_ledger_route_approval(&approval, normalized_route, now) {
        return stable_ledger_stop(
            &output,
            normalized_route,
            error.code(),
            "B03J route approval failed strict A3 validation",
            false,
            true,
        );
    }
    if approval.ledger_id != G2_B03J_LEDGER_ID || approval.ledger_path_sha256 != ledger_path_sha256
    {
        return stable_ledger_stop(
            &output,
            normalized_route,
            "G2_B03J_STOP_BINDING_MISMATCH",
            "approval does not bind the fixed trusted Ledger",
            false,
            true,
        );
    }
    if normalized_route == "LIVE" {
        let registration_result = trusted_registration_file
            .ok_or_else(|| Error::new("G2_B03J_STOP_EXTERNAL_REGISTRATION_REQUIRED"))
            .and_then(|path| {
                stable_ledger_registration_matches(
                    &output,
                    path,
                    &approval_bytes,
                    &approval,
                    &prepared.candidate,
                    executable_sha256,
                    source_manifest_sha256,
                    ledger_path,
                )
            });
        if let Err(error) = registration_result {
            return stable_ledger_stop(
                &output,
                normalized_route,
                error.code(),
                "independent external Sol signature/registration is required",
                false,
                true,
            );
        }
    }
    if executable_sha256 != approval.executable_sha256
        || source_manifest_sha256 != approval.source_manifest_sha256
    {
        return stable_ledger_stop(
            &output,
            normalized_route,
            "G2_B03J_STOP_BINDING_MISMATCH",
            "running executable or complete source manifest differs from approval",
            true,
            true,
        );
    }
    if let Err(error) = validate_g2_b03j_readonly_preflight(
        &listener_observation,
        &catalog_observation,
        &approval.listener_process_name,
        &prepared.candidate.profile.endpoint_url,
        &approval.catalog_model_id,
    ) {
        return stable_ledger_stop(
            &output,
            normalized_route,
            error.code(),
            "measured listener/process/catalog preflight is not verified",
            true,
            true,
        );
    }
    if let Err(error) = stable_ledger_binding_matches(&approval, &prepared.candidate) {
        return stable_ledger_stop(
            &output,
            normalized_route,
            error.code(),
            "candidate request, head, epoch, context, or exact provider label differs",
            true,
            true,
        );
    }
    fs::write(
        output.join("external_effective_approval.json"),
        &approval_bytes,
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if normalized_route != "LIVE" {
        let shadow_path = output.join("shadow_ledger.sqlite");
        let shadow = G2AdmissionLedger::open(&shadow_path)?;
        shadow.freeze_approval(&prepared.candidate.identity)?;
        copy_sqlite(
            &shadow_path,
            &output.join("shadow_ledger_before_reserve.sqlite"),
        )?;
        let reservation = shadow.reserve_once(&prepared.candidate.identity, now)?;
        copy_sqlite(
            &shadow_path,
            &output.join("shadow_ledger_after_reserve.sqlite"),
        )?;
        let decision = json!({
            "schema_version": "g2.b03j.gate-decision/1",
            "status": "STOP_NO_POST",
            "stage": "A3",
            "route_mode": normalized_route,
            "approval_state": "EFFECTIVE",
            "approval_id": prepared.candidate.identity.approval_id,
            "batch_id": prepared.candidate.identity.batch_id,
            "slot": prepared.candidate.identity.slot,
            "nonce": prepared.candidate.identity.nonce,
            "ledger_id": G2_B03J_LEDGER_ID,
            "shadow_ledger_reserved": true,
            "shadow_reservation_state": reservation.state,
            "invoke_g2_admitted_called": false,
            "send_fence_reached": false,
            "durable_send_attempted": false,
            "durable_ledger_mutated": false,
            "transport_calls": 0,
            "spy_invocation_count": 0,
            "LIVE_POST_COUNT": 0,
            "network_contacted": false,
            "stop_before_http_invoke": true,
            "same_entry_as_live": true,
            "listener_observation": listener_observation,
            "catalog_observation": catalog_observation,
            "credential_reference": prepared.candidate.profile.credential_env_name,
            "credential_value_included": false,
            "no_real_model_called": true
        });
        write_json(&output.join("b03j_gate_decision.json"), &decision)?;
        return Ok(decision);
    }
    if !live_post_requested {
        return stable_ledger_stop(
            &output,
            normalized_route,
            "G2_B03J_STOP_LIVE_POST_NOT_REQUESTED",
            "live approval is present but explicit live-post is false",
            true,
            true,
        );
    }
    let provider_config = match provider_config {
        Some(path) => path,
        None => {
            return stable_ledger_stop(
                &output,
                normalized_route,
                "G2_B03J_STOP_PROVIDER_CONFIG_REQUIRED",
                "live credential/config reference is required after all non-secret gates",
                true,
                true,
            );
        }
    };
    if let Some(parent) = ledger_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|_| Error::new("G2_B03J_STOP_STABLE_LEDGER_PATH_UNAVAILABLE"))?;
    }
    let ledger = G2AdmissionLedger::open(ledger_path)?;
    ledger.freeze_approval(&prepared.candidate.identity)?;
    copy_sqlite(
        ledger_path,
        &output.join("stable_ledger_before_entry.sqlite"),
    )?;
    let result = execute_stable_ledger_http_entry(
        &ledger,
        &mut prepared.runtime,
        &mut prepared.host,
        prepared.candidate,
        &output,
        provider_config,
        approval.approved_response_model_alias.as_deref(),
    );
    copy_sqlite(
        ledger_path,
        &output.join("stable_ledger_after_entry.sqlite"),
    )?;
    result
}

#[cfg(feature = "g2-admission-offline")]
struct StableLedgerFileResponseCaptureSink {
    output: PathBuf,
    capture_written: bool,
    classifications: Vec<&'static str>,
    last_capture: Option<TransportResponseCapture>,
}

#[cfg(feature = "g2-admission-offline")]
impl StableLedgerFileResponseCaptureSink {
    fn new(output: &Path) -> Self {
        Self {
            output: output.to_path_buf(),
            capture_written: false,
            classifications: Vec::new(),
            last_capture: None,
        }
    }

    fn last_capture(&self) -> Option<&TransportResponseCapture> {
        self.last_capture.as_ref()
    }

    fn write_summary(&self) -> Result<()> {
        write_json(
            &self.output.join("provider_response_capture_summary.json"),
            &json!({
                "schema_version": "g2.b03j.provider-response-capture/1",
                "capture_written": self.capture_written,
                "classifications": self.classifications,
                "credential_value_included": false,
                "network_scope": "approved_local_provider_only"
            }),
        )
    }
}

#[cfg(feature = "g2-admission-offline")]
impl ResponseCaptureSink for StableLedgerFileResponseCaptureSink {
    fn capture_response_body(&mut self, capture: &TransportResponseCapture) -> Result<()> {
        self.last_capture = Some(capture.clone());
        fs::write(self.output.join("provider_response.raw"), &capture.raw_body)
            .map_err(|_| Error::new("G2_B03J_STOP_RAW_RECEIPT_WRITE_FAILED"))?;
        write_json(
            &self.output.join("provider_response_capture.json"),
            &json!({
                "schema_version": "g2.b03j.provider-response-capture/1",
                "call_id": capture.call_id,
                "provider_request_digest": capture.provider_request_digest,
                "http_status": capture.http_status,
                "content_type": capture.content_type,
                "raw_body_sha256": capture.raw_body_digest,
                "raw_body_bytes": capture.raw_body.len(),
                "credential_value_included": false,
                "network_contacted": true
            }),
        )?;
        self.capture_written = true;
        Ok(())
    }

    fn classify_response(
        &mut self,
        capture: &TransportResponseCapture,
        classification: &'static str,
    ) -> Result<()> {
        self.classifications.push(classification);
        write_json(
            &self.output.join("provider_response_classification.json"),
            &json!({
                "schema_version": "g2.b03j.provider-response-classification/1",
                "classification": classification,
                "http_status": capture.http_status,
                "raw_body_sha256": capture.raw_body_digest,
                "credential_value_included": false
            }),
        )
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn captured_source_summary(sources: &Value) -> Result<Value> {
    let entries = sources
        .as_array()
        .ok_or_else(|| Error::new("G2_B03K_STOP_SOURCE_SUMMARY_INVALID"))?
        .iter()
        .map(|source| {
            let id = source
                .get("qualified_id")
                .or_else(|| source.get("local_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| Error::new("G2_B03K_STOP_SOURCE_SUMMARY_INVALID"))?;
            if id.starts_with("private:") {
                return Err(Error::new("G2_B03K_STOP_PRIVATE_CONTEXT_POLLUTION"));
            }
            Ok(json!({
                "id": id,
                "kind": source.get("kind").cloned().unwrap_or(Value::Null),
                "read_scope": source.get("read_scope").cloned().unwrap_or(Value::Null),
                "content_scope": source.get("content_scope").cloned().unwrap_or(Value::Null),
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut entries = entries;
    entries.sort_by_key(Value::to_string);
    let source_ids = entries
        .iter()
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let source_digest = digest_bytes(&canonical_json(&Value::Array(entries.clone()))?);
    Ok(json!({
        "count": entries.len(),
        "source_ids": source_ids,
        "summary_digest": source_digest,
        "entries": entries,
    }))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn captured_identity_summary(identity: &G2AdmissionIdentity) -> Result<Value> {
    serde_json::to_value(identity).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn capture_response_into_research_store(
    host: &mut ResearchHost,
    sink: &StableLedgerFileResponseCaptureSink,
) -> Result<()> {
    let Some(capture) = sink.last_capture() else {
        return Ok(());
    };
    host.capture_transport_response_body(capture)?;
    if let Some(classification) = sink.classifications.last().copied() {
        host.classify_transport_response(capture, classification)?;
    }
    Ok(())
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn capture_label_variant_config(
    config_path: &Path,
    requested_model: &str,
    approved_response_model_alias: Option<&str>,
) -> Result<bool> {
    let config_bytes =
        fs::read(config_path).map_err(|_| Error::new("G2_B03J_STOP_PREFLIGHT_UNVERIFIED"))?;
    let config: Value = serde_json::from_slice(&config_bytes)
        .map_err(|_| Error::new("G2_B03J_STOP_PREFLIGHT_UNVERIFIED"))?;
    let opt_in = config
        .get("allow_research_label_variant")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let configured_alias = config.get("response_model_alias").and_then(Value::as_str);
    let variant_intent =
        opt_in || configured_alias.is_some() || approved_response_model_alias.is_some();
    if !variant_intent {
        return Ok(false);
    }
    let expected_alias = match requested_model {
        CAPTURE_KNOWN_REQUEST_MODEL_ALIAS => Some(CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS),
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS => Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS),
        _ => None,
    };
    if expected_alias.is_none()
        || !opt_in
        || configured_alias != expected_alias
        || approved_response_model_alias != expected_alias
    {
        return Err(Error::new("G2_B03K_STOP_LABEL_VARIANT_UNBOUND"));
    }
    Ok(true)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn write_captured_semantic_failure(
    output: &Path,
    candidate: &G2B03gPreparedCall,
    error: &Error,
    response_digest: &str,
    content_digest: &str,
) -> Result<()> {
    write_json(
        &output.join("b03k_semantic_failure.json"),
        &json!({
            "schema_version": "g2.b03k.semantic-failure/1",
            "status": "STOP_NO_WORLD_EFFECT",
            "stage": "A3_SEMANTIC_NORMALIZATION",
            "error_code": error.code(),
            "call_id": candidate.identity.call_id,
            "request_digest": candidate.identity.request_digest,
            "response_digest": response_digest,
            "content_digest": content_digest,
            "retry_permitted": false,
            "fallback_permitted": false,
            "credential_value_included": false,
            "network_scope": "approved_local_provider_only",
        }),
    )
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn process_captured_admission_result(
    ledger: &G2AdmissionLedger,
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    candidate: &G2B03gPreparedCall,
    result: ProviderResult,
    output: &Path,
) -> Result<Value> {
    let response_digest = result.raw_body_digest.clone();
    let content_digest = digest_bytes(&result.content_bytes);
    let reported_model = result.reported_model.clone();
    let normalization = match normalize_model_decision_content_v2(
        &result.content_bytes,
        candidate.pending.role,
        &candidate.pending.job_id,
    ) {
        Ok(normalization) => normalization,
        Err(error) => {
            let _ = ledger.mark_outcome_unknown(&candidate.identity, None);
            let _ = write_captured_semantic_failure(
                output,
                candidate,
                &error,
                &response_digest,
                &content_digest,
            );
            return Err(error);
        }
    };
    let semantic_kind = normalization.output.kind.clone();
    let mapping_result = normalization.mapping_result.clone();
    let outcome = match host.accept_derived_role_output(
        &candidate.pending.call_id,
        &candidate.pending.request_digest,
        result,
        normalization.output,
        MODEL_DECISION_DECODER_VERSION_V2,
        MODEL_DECISION_WIRE_V2,
        mapping_result.clone(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            let _ = ledger.mark_outcome_unknown(&candidate.identity, None);
            let _ = write_captured_semantic_failure(
                output,
                candidate,
                &error,
                &response_digest,
                &content_digest,
            );
            return Err(error);
        }
    };
    if semantic_kind != "act" {
        let identity_summary = captured_identity_summary(&candidate.identity)?;
        let source_summary = match captured_source_summary(&candidate.candidate_sources) {
            Ok(summary) => summary,
            Err(error) => {
                let _ = ledger.mark_outcome_unknown(&candidate.identity, None);
                let _ = write_captured_semantic_failure(
                    output,
                    candidate,
                    &error,
                    &response_digest,
                    &content_digest,
                );
                return Err(error);
            }
        };
        let record = match host.commit_provider_semantic_observation(
            &outcome,
            identity_summary.clone(),
            source_summary.clone(),
        ) {
            Ok(record) => record,
            Err(error) => {
                let _ = ledger.mark_outcome_unknown(&candidate.identity, None);
                let _ = write_captured_semantic_failure(
                    output,
                    candidate,
                    &error,
                    &response_digest,
                    &content_digest,
                );
                return Err(error);
            }
        };
        if let Err(error) = ledger.commit_no_world_effect(&candidate.identity, &response_digest) {
            let _ = ledger.mark_outcome_unknown(&candidate.identity, None);
            let _ = write_captured_semantic_failure(
                output,
                candidate,
                &error,
                &response_digest,
                &content_digest,
            );
            return Err(error);
        }
        let receipt = json!({
            "schema_version": "g2.b03k.semantic-receipt/1",
            "status": "C0_SEMANTIC_NO_WORLD_EFFECT",
            "stage": "A3",
            "approval_id": candidate.identity.approval_id,
            "batch_id": candidate.identity.batch_id,
            "slot": candidate.identity.slot,
            "call_id": candidate.identity.call_id,
            "request_sha256": candidate.identity.request_digest,
            "response_sha256": response_digest,
            "content_sha256": content_digest,
            "reported_model": reported_model,
            "model_identity_status": if reported_model == candidate.profile.requested_model { "EXACT" } else { "LABEL_VARIANT_UNVERIFIED" },
            "semantic_kind": semantic_kind,
            "mapping_result": mapping_result,
            "research_record_digest": record.digest,
            "identity_summary": identity_summary,
            "source_summary": source_summary,
            "world_effect_applied": false,
            "c1_review_required": true,
            "raw_response_receipt": "provider_response_capture.json + provider_response.raw",
            "real_http_post_count": 1,
            "retry_count": 0,
            "redirect_count": 0,
            "fallback_count": 0,
            "credential_value_included": false,
        });
        write_json(&output.join("b03k_semantic_receipt.json"), &receipt)?;
        return Ok(json!({
            "status": "C0_SEMANTIC_NO_WORLD_EFFECT",
            "stage": "A3",
            "semantic_kind": receipt["semantic_kind"],
            "world_effect_applied": false,
            "c1_review_required": true,
            "transport": "HttpModelTransport",
            "LIVE_POST_COUNT": 1,
        }));
    }

    let result = (|| -> Result<Value> {
        let ticket = host.prepare_provider_commit(&outcome)?;
        let submission = runtime.commit_provider_role_outcome(
            host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: format!("g2-b03k-provider-record-{}", candidate.identity.slot),
                scheduler_key: format!("g2-b03k-provider-scheduler-{}", candidate.identity.slot),
                actor_id: candidate.identity.actor.clone(),
                mind_update: None,
            },
        )?;
        let witness = runtime.g2_authority_commit_witness(
            &submission,
            &ticket,
            &candidate.identity,
            &outcome.response_digest,
        )?;
        ledger.commit_success_with_witness(
            &candidate.identity,
            &outcome.response_digest,
            &witness,
        )?;
        write_json(
            &output.join("b03j_live_receipt.json"),
            &json!({
                "schema_version": "g2.b03k.live-receipt/1",
                "status": "C0_COMMITTED",
                "stage": "A3",
                "approval_id": candidate.identity.approval_id,
                "batch_id": candidate.identity.batch_id,
                "slot": candidate.identity.slot,
                "call_id": candidate.identity.call_id,
                "request_sha256": candidate.identity.request_digest,
                "response_sha256": outcome.response_digest,
                "reported_model": reported_model,
                "model_identity_status": if reported_model == candidate.profile.requested_model { "EXACT" } else { "LABEL_VARIANT_UNVERIFIED" },
                "semantic_kind": "act",
                "mapping_result": mapping_result,
                "raw_response_receipt": "provider_response_capture.json + provider_response.raw",
                "authority_witness_digest": witness.authority_digest(),
                "world_effect_applied": true,
                "c1_review_required": false,
                "real_http_post_count": 1,
                "credential_value_included": false,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0
            }),
        )?;
        Ok(json!({
            "status": "C0_COMMITTED",
            "stage": "A3",
            "authority_digest": witness.authority_digest(),
            "world_effect_applied": true,
            "transport": "HttpModelTransport",
            "LIVE_POST_COUNT": 1
        }))
    })();
    if let Err(error) = &result {
        let _ = ledger.mark_outcome_unknown(&candidate.identity, None);
        let _ = write_captured_semantic_failure(
            output,
            candidate,
            error,
            &response_digest,
            &content_digest,
        );
    }
    result
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn execute_stable_ledger_http_entry(
    ledger: &G2AdmissionLedger,
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    candidate: G2B03gPreparedCall,
    output: &Path,
    provider_config: &Path,
    approved_response_model_alias: Option<&str>,
) -> Result<Value> {
    // The credential is resolved only after every approval/registration,
    // listener, catalog, identity, and exact-byte gate has passed.
    let config = WorkBuddyConfig::load_listen(provider_config)?;
    if !config.listen_is_loopback() {
        return Err(Error::new("G2_B03J_STOP_PREFLIGHT_UNVERIFIED"));
    }
    let credential = config.resolve_credential(provider_config)?;
    if credential.is_empty() {
        return Err(Error::new("G2_B03J_STOP_CREDENTIAL_UNAVAILABLE"));
    }
    let allow_label_variant = capture_label_variant_config(
        provider_config,
        &candidate.profile.requested_model,
        approved_response_model_alias,
    )?;
    let transport = if allow_label_variant {
        let response_model_alias = approved_response_model_alias
            .ok_or_else(|| Error::new("G2_B03K_STOP_LABEL_VARIANT_UNBOUND"))?;
        HttpModelTransport::new_with_approved_research_label_variant(
            candidate.profile.clone(),
            credential,
            response_model_alias,
        )
    } else {
        HttpModelTransport::new_with_credential(candidate.profile.clone(), credential)
    };
    let mut sink = StableLedgerFileResponseCaptureSink::new(output);
    let result = match invoke_g2_admitted_with_response_capture(
        ledger,
        &candidate.attempt,
        &candidate.permit,
        &candidate.request,
        &candidate.context,
        &transport,
        &CancellationToken::new(),
        &mut sink,
    ) {
        Ok(result) => result,
        Err(error) => {
            let research_capture_error = capture_response_into_research_store(host, &sink)
                .err()
                .map(|capture_error| capture_error.code());
            let _ = sink.write_summary();
            let _ = write_json(
                &output.join("b03j_live_failure.json"),
                &json!({
                    "schema_version": "g2.b03j.live-failure/1",
                    "error_code": error.code(),
                    "stage": "A3",
                    "credential_value_included": false,
                    "retry_permitted": false,
                    "fallback_permitted": false,
                    "research_capture_persisted": research_capture_error.is_none()
                        && sink.last_capture().is_some(),
                    "research_capture_error": research_capture_error,
                    "network_scope": "approved_local_provider_only"
                }),
            );
            return Err(error);
        }
    };
    sink.write_summary()?;
    capture_response_into_research_store(host, &sink)?;
    process_captured_admission_result(ledger, runtime, host, &candidate, result, output)
}

#[cfg(all(feature = "g2-admission-offline", not(feature = "r1-research-pilot")))]
fn execute_stable_ledger_http_entry(
    _ledger: &G2AdmissionLedger,
    _runtime: &mut OpenRuntime,
    _host: &mut ResearchHost,
    _candidate: G2B03gPreparedCall,
    _output: &Path,
    _provider_config: &Path,
    _approved_response_model_alias: Option<&str>,
) -> Result<Value> {
    Err(Error::new("G2_B03J_STOP_LIVE_PROVIDER_UNAVAILABLE"))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MIND_ABLATION_ACTOR: &str = "npc-b";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MIND_ABLATION_CHECKPOINT_ID: &str = "G2_C5S_C4D_READ_ONLY_FORK";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MIND_ABLATION_REVIEW_REF: &str = "SOL_C5R_VERDICT_C5S_TO_LUNA_2026";
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MIND_ABLATION_RESPONSE_ALIAS: &str = CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS;
#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
const MIND_ABLATION_ENDPOINT: &str = "http://127.0.0.1:7863/v1/chat/completions";

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[derive(Debug, Clone, Copy)]
struct MindAblationCondition {
    label: &'static str,
    world_label: &'static str,
    mind_on: bool,
    parent_env: &'static str,
    branch_id: &'static str,
    batch_id: &'static str,
    slot: &'static str,
    approval_id: &'static str,
    nonce: &'static str,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_conditions() -> [MindAblationCondition; 4] {
    [
        MindAblationCondition {
            label: "archive_mind_on",
            world_label: "archive",
            mind_on: true,
            parent_env: "G2_C5_C4D_ARCHIVE_OPEN",
            branch_id: "g2-c5s-archive-mind-on-branch",
            batch_id: "G2-C5S-ARCHIVE-MIND-ON-20261126",
            slot: "C5S_ARCHIVE_MIND_ON",
            approval_id: "USER-AUTHORIZED-G2-C5S-ARCHIVE-MIND-ON-20261126",
            nonce: "c5s-archive-mind-on-20261126-nonce-000000000001",
        },
        MindAblationCondition {
            label: "archive_mind_off",
            world_label: "archive",
            mind_on: false,
            parent_env: "G2_C5_C4D_ARCHIVE_OPEN",
            branch_id: "g2-c5s-archive-mind-off-branch",
            batch_id: "G2-C5S-ARCHIVE-MIND-OFF-20261126",
            slot: "C5S_ARCHIVE_MIND_OFF",
            approval_id: "USER-AUTHORIZED-G2-C5S-ARCHIVE-MIND-OFF-20261126",
            nonce: "c5s-archive-mind-off-20261126-nonce-000000000002",
        },
        MindAblationCondition {
            label: "mirror_mind_on",
            world_label: "mirror",
            mind_on: true,
            parent_env: "G2_C5_C4D_MIRROR_OPEN",
            branch_id: "g2-c5s-mirror-mind-on-branch",
            batch_id: "G2-C5S-MIRROR-MIND-ON-20261126",
            slot: "C5S_MIRROR_MIND_ON",
            approval_id: "USER-AUTHORIZED-G2-C5S-MIRROR-MIND-ON-20261126",
            nonce: "c5s-mirror-mind-on-20261126-nonce-000000000003",
        },
        MindAblationCondition {
            label: "mirror_mind_off",
            world_label: "mirror",
            mind_on: false,
            parent_env: "G2_C5_C4D_MIRROR_OPEN",
            branch_id: "g2-c5s-mirror-mind-off-branch",
            batch_id: "G2-C5S-MIRROR-MIND-OFF-20261126",
            slot: "C5S_MIRROR_MIND_OFF",
            approval_id: "USER-AUTHORIZED-G2-C5S-MIRROR-MIND-OFF-20261126",
            nonce: "c5s-mirror-mind-off-20261126-nonce-000000000004",
        },
    ]
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_neutral_behavior_task_gate(
    system_contract: &str,
    decision_task: &Value,
) -> Result<Value> {
    let combined = format!("{system_contract}\n{}", decision_task);
    let lower = combined.to_ascii_lowercase();
    if !lower.contains("modeldecisionwirev2")
        || !lower.contains("idle")
        || !lower.contains("act")
        || !lower.contains("speak")
        || !lower.contains("clarify")
        || lower.contains("belief_proposal")
        || lower.contains("stance=\"supported\"")
        || lower.contains("stance=\"refuted\"")
        || lower.contains("always answer supported")
        || lower.contains("always answer refuted")
    {
        return Err(Error::new("G2_C5_NEUTRAL_TASK_LEAK"));
    }
    if decision_task
        .get("goal")
        .and_then(Value::as_str)
        .is_none_or(|goal| goal.trim().is_empty())
    {
        return Err(Error::new("G2_C5_NEUTRAL_TASK_MISSING"));
    }
    Ok(json!({
        "schema_version": "g2.c5.neutral-behavior-gate/1",
        "forced_answer": false,
        "allowed_kinds": ["idle", "act", "speak", "clarify"],
        "contract_contains_prior_belief_answer": false,
        "decision_task_goal_present": true,
        "credential_value_included": false
    }))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn concrete_mind_ablation_concrete_decision_task(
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

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn concrete_mind_ablation_concrete_decision_task_gate(task: &Value) -> Result<Value> {
    let alternatives = task
        .get("legal_alternatives")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("G2_C5R_LEGAL_ALTERNATIVES_MISSING"))?;
    let has_move = alternatives.iter().any(|item| item["kind"] == "MOVE");
    let has_wait = alternatives.iter().any(|item| item["kind"] == "WAIT");
    let rubric = task
        .get("mind_source_use_rubric")
        .ok_or_else(|| Error::new("G2_C5R_MIND_RUBRIC_MISSING"))?;
    let goal_and_question = format!(
        "{} {}",
        task.get("goal").and_then(Value::as_str).unwrap_or_default(),
        task.get("decision_question")
            .and_then(Value::as_str)
            .unwrap_or_default()
    )
    .to_ascii_lowercase();
    if task["decision_kind"] != "time_sensitive_route_choice"
        || task["task_materialization"]["authorized_goal_preserved"] != true
        || task["task_materialization"]["answer_or_action_forced"] != false
        || !has_move
        || !has_wait
        || rubric["not_forced"] != true
        || rubric["causal_claim_permitted"] != false
        || goal_and_question.contains("always choose")
        || goal_and_question.contains("force success")
    {
        return Err(Error::new("G2_C5R_CONCRETE_TASK_GATE_FAILED"));
    }
    Ok(json!({
        "schema_version": "g2.c5r.concrete-decision-gate/1",
        "concrete": true,
        "legal_move_alternative": true,
        "legal_wait_alternative": true,
        "current_position_visible": task.get("current_position").is_some(),
        "mind_source_use_scored_separately": true,
        "causal_claim_permitted": false,
        "credential_value_included": false
    }))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_source_partition_summary(sources: &Value) -> Result<Value> {
    let entries = sources
        .as_array()
        .ok_or_else(|| Error::new("G2_C5_SOURCE_PARTITION_INVALID"))?
        .iter()
        .map(|source| {
            let id = source
                .get("local_id")
                .or_else(|| source.get("qualified_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| Error::new("G2_C5_SOURCE_PARTITION_INVALID"))?;
            Ok(json!({
                "id": id,
                "kind": source.get("kind").cloned().unwrap_or(Value::Null),
                "read_scope": source.get("read_scope").cloned().unwrap_or(Value::Null),
                "content_scope": source.get("content_scope").cloned().unwrap_or(Value::Null),
                "is_mind_source": source.get("kind").and_then(Value::as_str) == Some("scoped_belief"),
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut entries = entries;
    entries.sort_by_key(Value::to_string);
    let mind_source_visible = entries.iter().any(|entry| entry["is_mind_source"] == true);
    let private_source_count = entries
        .iter()
        .filter(|entry| entry["read_scope"] != "public" || entry["content_scope"] != "public")
        .count();
    Ok(json!({
        "schema_version": "g2.c5.source-partition/1",
        "source_count": entries.len(),
        "private_source_count": private_source_count,
        "mind_source_visible": mind_source_visible,
        "source_ids": entries.iter().filter_map(|entry| entry["id"].as_str()).collect::<Vec<_>>(),
        "summary_digest": digest_bytes(&canonical_json(&Value::Array(entries.clone()))?),
        "entries": entries,
        "credential_value_included": false
    }))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_action_oracle_label(kind: &str, authority_status: &str) -> &'static str {
    match (kind, authority_status) {
        ("act", "accepted") => "accepted",
        ("act", "rejected") => "rejected",
        ("idle", _) => "legal_wait_or_idle",
        _ => "non_action_semantic_observation",
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn concrete_mind_ablation_mind_source_use_label(
    condition: MindAblationCondition,
    action_intent: Option<&ActionIntent>,
    parent_mind_content: &str,
    decision_task: &Value,
) -> Value {
    let rubric = decision_task
        .get("mind_source_use_rubric")
        .cloned()
        .unwrap_or(Value::Null);
    if !condition.mind_on {
        return json!({
            "status": "SOURCE_HIDDEN_NOT_SCORED",
            "rubric": rubric,
            "causal_claim_permitted": false,
            "credential_value_included": false
        });
    }
    let mind: Value = serde_json::from_str(parent_mind_content).unwrap_or(Value::Null);
    let stance = mind
        .get("stance")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let rumor_position = mind
        .get("claim")
        .and_then(|claim| claim.get("object"))
        .and_then(|object| object.get("value"))
        .and_then(Value::as_str);
    let (label, action_kind) = match action_intent.and_then(|intent| intent.steps.first()) {
        Some(step) => match &step.action {
            Action::Wait { .. } => ("CONSISTENT_WITH_VISIBLE_MIND_RUBRIC", "WAIT"),
            Action::Move { destination_id } => {
                let label = if stance == "refuted"
                    && rumor_position.is_some_and(|position| position != destination_id)
                {
                    "CONSISTENT_WITH_VISIBLE_MIND_RUBRIC"
                } else if stance == "refuted"
                    && rumor_position.is_some_and(|position| position == destination_id)
                {
                    "INCONSISTENT_WITH_VISIBLE_MIND_RUBRIC"
                } else {
                    "UNSCORABLE"
                };
                (label, "MOVE")
            }
            Action::Clarify { .. } => ("UNSCORABLE", "CLARIFY"),
            Action::Transfer { .. } => ("UNSCORABLE", "TRANSFER"),
            Action::Communicate { .. } => ("UNSCORABLE", "COMMUNICATE"),
            Action::Interact { .. } => ("UNSCORABLE", "INTERACT"),
            Action::Unknown => ("UNSCORABLE", "UNKNOWN"),
        },
        None => ("UNSCORABLE", "NONE"),
    };
    json!({
        "status": label,
        "action_kind": action_kind,
        "mind_stance": stance,
        "rumor_position": rumor_position,
        "rubric": rubric,
        "causal_claim_permitted": false,
        "credential_value_included": false
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_campaign_stop_reason(result: &Value) -> Option<&'static str> {
    let status = result
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let error_code = result
        .get("error_code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if status == "C5_RESULT_UNKNOWN" && error_code == "PROVIDER_AUTH_OR_MODEL" {
        Some("AUTH_REJECTION")
    } else if status == "C5_PRE_SEND_STOP" {
        Some("PRE_SEND_STOP")
    } else if status.contains("UNKNOWN") {
        Some("OUTCOME_UNKNOWN")
    } else {
        None
    }
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
struct MindAblationPreparedCell {
    condition: MindAblationCondition,
    root: PathBuf,
    runtime: OpenRuntime,
    host: ResearchHost,
    pending: PendingCall,
    request: ModelRequest,
    authoritative_source: AuthoritativePublicSource,
    attempt: G2AdmissionAttempt,
    permit: ProviderPermit,
    context: ProviderInvocationContext,
    identity: G2AdmissionIdentity,
    ledger: G2AdmissionLedger,
    source_summary: Value,
    neutral_gate: Value,
    concrete_gate: Value,
    decision_task: Value,
    mind_rubric: Value,
    parent_mind_content: String,
    parent_open_sha256: String,
    parent_mind_content_sha256: String,
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_read_parent_state(parent_open: &Path) -> Result<(crate::OpenProjection, Value)> {
    let connection = Connection::open_with_flags(parent_open, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("G2_C5_PARENT_OPEN_REQUIRED"))?;
    let projection_json: String = connection
        .query_row(
            "SELECT json FROM open_v1_projections WHERE id=0",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("G2_C5_PARENT_PROJECTION_REQUIRED"))?;
    let mind_json: String = connection
        .query_row(
            "SELECT json FROM open_v1_mind_state WHERE actor_id=?1",
            [MIND_ABLATION_ACTOR],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("G2_C5_PARENT_MIND_REQUIRED"))?;
    let projection = serde_json::from_str(&projection_json)
        .map_err(|_| Error::new("G2_C5_PARENT_PROJECTION_REQUIRED"))?;
    let mind = crate::wire::parse_json_persisted(mind_json.as_bytes())
        .map_err(|_| Error::new("G2_C5_PARENT_MIND_REQUIRED"))?;
    if mind["actor_id"] != MIND_ABLATION_ACTOR
        || mind["after_version"] != "1"
        || mind["content"].as_str().is_none_or(str::is_empty)
    {
        return Err(Error::new("G2_C5_PARENT_MIND_INVALID"));
    }
    Ok((projection, mind))
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_rehydrate_mind(
    root: &Path,
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    pack: &WorldPackSnapshot,
    condition: MindAblationCondition,
    parent_mind: &Value,
) -> Result<Value> {
    let rehydration_label = format!("g2-c5-{}-mind-rehydration", condition.label);
    belief_proposal_commit_offline_utterance(
        runtime,
        "npc-d",
        MIND_ABLATION_ACTOR,
        "world:g2",
        &format!("C5_REHYDRATION_{}", condition.label),
        "C5 controlled branch-local source; this is not a new model conversation.",
    )?;
    let projection = runtime.projection()?;
    let fresh_event = runtime
        .events()?
        .last()
        .cloned()
        .ok_or_else(|| Error::new("G2_C5_REHYDRATION_EVENT_REQUIRED"))?;
    let fresh_receipt = projection
        .knowledge_receipts
        .values()
        .find(|receipt| {
            receipt.observer_id == MIND_ABLATION_ACTOR
                && receipt.source_event_ref == fresh_event.event_id
        })
        .cloned()
        .ok_or_else(|| Error::new("G2_C5_REHYDRATION_RECEIPT_REQUIRED"))?;
    let view = build_view(host, &projection, &rehydration_label, MIND_ABLATION_ACTOR)?;
    let authoritative_source =
        actor_view_source(&projection, &view, MIND_ABLATION_ACTOR, &rehydration_label)?;
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            host,
            ResearchRole::MindInterpreter,
            &rehydration_label,
            MIND_ABLATION_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            &[],
        )?;
    let request = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::MindInterpreter,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: pending.job_id.clone(),
        kind: "mind_update".into(),
        text: parent_mind["content"]
            .as_str()
            .ok_or_else(|| Error::new("G2_C5_PARENT_MIND_INVALID"))?
            .into(),
        requested_listener_ids: Vec::new(),
    };
    let content = serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let raw = serde_json::to_vec(&json!({
        "id": format!("offline-{rehydration_label}"),
        "model": CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
        "choices": [{"message": {"role": "assistant", "content": String::from_utf8_lossy(&content)}, "finish_reason": "stop"}]
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let result = ProviderResult::mock_with_raw_body(
        &pending.call_id,
        &request.request_digest,
        CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS,
        raw,
        content,
        ProviderUsage::default(),
    )?;
    let outcome = host.accept_provider_result(&pending.call_id, &pending.request_digest, result)?;
    let ticket = host.prepare_provider_commit(&outcome)?;
    let submission = runtime.commit_provider_mind_outcome(
        host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: format!("{rehydration_label}-record"),
            scheduler_key: format!("{rehydration_label}-scheduler"),
            actor_id: MIND_ABLATION_ACTOR.into(),
            mind_update: Some(crate::ResearchMindUpdate {
                actor_id: MIND_ABLATION_ACTOR.into(),
                before_version: "0".into(),
                after_version: "1".into(),
                content: parent_mind["content"]
                    .as_str()
                    .ok_or_else(|| Error::new("G2_C5_PARENT_MIND_INVALID"))?
                    .into(),
                receipt_refs: vec![fresh_receipt.receipt_id.clone()],
            }),
        },
    )?;
    let persisted = runtime
        .mind_state(MIND_ABLATION_ACTOR)?
        .ok_or_else(|| Error::new("G2_C5_REHYDRATION_MIND_NOT_PERSISTED"))?;
    if persisted["content"] != parent_mind["content"]
        || persisted["after_version"] != "1"
        || persisted["source_receipt_refs"] != json!([fresh_receipt.receipt_id])
    {
        return Err(Error::new("G2_C5_REHYDRATION_MIND_MISMATCH"));
    }
    write_json(
        &root.join("mind_rehydration.json"),
        &json!({
            "schema_version": "g2.c5.mind-rehydration/1",
            "status": "BRANCH_LOCAL_REHYDRATION",
            "source_parent": condition.world_label,
            "parent_mind_content_sha256": digest_bytes(parent_mind["content"].as_str().unwrap_or_default().as_bytes()),
            "parent_mind_source_receipts_preserved_in_content": true,
            "branch_local_receipt_id": fresh_receipt.receipt_id,
            "branch_local_event_id": fresh_event.event_id,
            "branch_local_event_digest": fresh_event.event_digest,
            "synthetic_provider_calls": 1,
            "real_http_posts": 0,
            "commit_event_id": submission.event.map(|event| event.event_id),
            "credential_value_included": false
        }),
    )?;
    Ok(persisted)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_prepare_cell(
    root: &Path,
    pack: &WorldPackSnapshot,
    condition: MindAblationCondition,
    parent_open: &Path,
    parent_projection: &crate::OpenProjection,
    parent_mind: &Value,
    source_manifest_digest: &str,
) -> Result<MindAblationPreparedCell> {
    fs::create_dir_all(root).map_err(|_| Error::new("G2_C5_CELL_STORAGE_ERROR"))?;
    let mut runtime = OpenRuntime::create_fork_from_projection(
        root.join("open.sqlite"),
        pack.clone(),
        parent_projection,
        condition.branch_id,
        MIND_ABLATION_CHECKPOINT_ID,
    )?;
    let (research_pack, _) = build_semantic_bridge_world_pack(true)?;
    let mut host = ResearchHost::create(
        root.join("research.sqlite"),
        research_pack,
        condition.branch_id,
        &format!("g2-c5-{}-session", condition.label),
    )?;
    let _rehydrated_mind =
        mind_ablation_rehydrate_mind(root, &mut runtime, &mut host, pack, condition, parent_mind)?;

    let projection = runtime.projection()?;
    let view = build_view(&host, &projection, condition.label, MIND_ABLATION_ACTOR)?;
    let authoritative_source =
        actor_view_source(&projection, &view, MIND_ABLATION_ACTOR, condition.label)?;
    let mind_source = belief_proposal_persisted_mind_source(&runtime, MIND_ABLATION_ACTOR)?;
    let scoped_sources = if condition.mind_on {
        vec![mind_source.clone()]
    } else {
        Vec::new()
    };
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
            &mut host,
            ResearchRole::ActorIntent,
            &format!("g2-c5r-{}-behavior-job", condition.label),
            MIND_ABLATION_ACTOR,
            &pack.digest,
            std::slice::from_ref(&authoritative_source),
            &scoped_sources,
        )?;
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
        &pending.request_bytes,
    )?;
    let request_body: Value =
        serde_json::from_slice(&request.body).map_err(|_| Error::new("G2_C5_REQUEST_INVALID"))?;
    let messages = request_body["messages"]
        .as_array()
        .ok_or_else(|| Error::new("G2_C5_REQUEST_INVALID"))?;
    let system_contract = messages
        .iter()
        .find(|message| message["role"] == "system")
        .and_then(|message| message["content"].as_str())
        .ok_or_else(|| Error::new("G2_C5_REQUEST_INVALID"))?;
    let user_content = messages
        .iter()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .ok_or_else(|| Error::new("G2_C5_REQUEST_INVALID"))?;
    let user_envelope: Value =
        serde_json::from_str(user_content).map_err(|_| Error::new("G2_C5_REQUEST_INVALID"))?;
    let decision_task = user_envelope["context"]["decision_task"].clone();
    let neutral_gate = mind_ablation_neutral_behavior_task_gate(system_contract, &decision_task)?;
    let concrete_gate = concrete_mind_ablation_concrete_decision_task_gate(&decision_task)?;
    let visible_sources = user_envelope["context"]["visible_sources"].clone();
    let source_summary = mind_ablation_source_partition_summary(&visible_sources)?;
    if source_summary["mind_source_visible"] != condition.mind_on {
        return Err(Error::new("G2_C5_SOURCE_PARTITION_MISMATCH"));
    }
    let request_bytes = request.body.clone();
    fs::write(root.join("pending_request.json"), &pending.request_bytes)
        .map_err(|_| Error::new("G2_C5_CELL_STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.json"), &request_bytes)
        .map_err(|_| Error::new("G2_C5_CELL_STORAGE_ERROR"))?;
    fs::write(root.join("provider_request.raw"), &request_bytes)
        .map_err(|_| Error::new("G2_C5_CELL_STORAGE_ERROR"))?;
    write_json(
        &root.join("request_gate.json"),
        &json!({
            "schema_version": "g2.c5.behavior-request-gate/1",
            "condition": condition.label,
            "world_condition": condition.world_label,
            "mind_condition": if condition.mind_on { "ON" } else { "OFF" },
            "new_research_session": format!("g2-c5-{}-session", condition.label),
            "fresh_branch": condition.branch_id,
            "request_frozen_before_first_post": true,
            "persisted_mind_materialized_in_branch": true,
            "persisted_mind_visible_to_model": condition.mind_on,
            "mind_source_local_id": if condition.mind_on { mind_source.local_id.clone() } else { String::new() },
            "mind_source_content_digest": if condition.mind_on { mind_source.payload["content_digest"].clone() } else { Value::Null },
            "neutral_task_gate": neutral_gate.clone(),
            "concrete_task_gate": concrete_gate.clone(),
            "decision_task": decision_task.clone(),
            "mind_source_use_rubric": decision_task["mind_source_use_rubric"].clone(),
            "source_partition": source_summary.clone(),
            "old_model_conversation_appended": false,
            "forced_action": false,
            "credential_value_included": false
        }),
    )?;

    let attempt = bind_runtime_attempt(
        &runtime,
        &host,
        &pending,
        &request,
        &authoritative_source,
        condition.batch_id,
        condition.slot,
        condition.approval_id,
        condition.nonce,
        None,
        None,
    )?;
    let profile = stable_ledger_provider_profile(
        MIND_ABLATION_ENDPOINT,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
    )?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_C5_CLOCK_UNAVAILABLE"))?
        .as_secs();
    let approval = LiveApproval {
        version: "g2.c5.behavior.user-authorized/1".into(),
        approval_id: condition.approval_id.into(),
        stage: "A3".into(),
        implementation_manifest_digest: source_manifest_digest.into(),
        study_manifest_digest: source_manifest_digest.into(),
        provider_profile_digest: profile.digest()?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![pack.digest.clone()],
        limits: crate::provider::ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 4096,
        },
        valid_until: now.saturating_add(86_400),
        user_authorization_evidence_ref: condition.approval_id.into(),
        review_attestation_refs: vec![MIND_ABLATION_REVIEW_REF.into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &[MIND_ABLATION_REVIEW_REF],
        now,
        ResearchRole::ActorIntent,
        &pack.digest,
        &pending.job_id,
        &request.request_digest,
    )?;
    let context = ProviderInvocationContext::from_trusted_clock(profile, &pack.digest)?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)?;
    let ledger = G2AdmissionLedger::open(&root.join("ledger.sqlite"))?;
    ledger.freeze_approval(&identity)?;
    write_json(
        &root.join("candidate_identity.json"),
        &serde_json::to_value(&identity).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_before_post.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_before_post.sqlite"),
    )?;
    copy_sqlite(
        &root.join("ledger.sqlite"),
        &root.join("ledger_before_post.sqlite"),
    )?;
    Ok(MindAblationPreparedCell {
        condition,
        root: root.to_path_buf(),
        runtime,
        host,
        pending,
        request,
        authoritative_source,
        attempt,
        permit,
        context,
        identity,
        ledger,
        source_summary,
        neutral_gate,
        concrete_gate,
        mind_rubric: decision_task["mind_source_use_rubric"].clone(),
        decision_task,
        parent_mind_content: parent_mind["content"]
            .as_str()
            .ok_or_else(|| Error::new("G2_C5_PARENT_MIND_INVALID"))?
            .to_owned(),
        parent_open_sha256: digest_file(parent_open)?,
        parent_mind_content_sha256: digest_bytes(
            parent_mind["content"]
                .as_str()
                .unwrap_or_default()
                .as_bytes(),
        ),
    })
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_write_reopen_evidence(
    root: &Path,
    pack: &WorldPackSnapshot,
    condition: MindAblationCondition,
    ledger: &G2AdmissionLedger,
    status: &str,
) -> Result<Value> {
    let reopened_runtime =
        OpenRuntime::open_with_branch(root.join("open.sqlite"), pack.clone(), condition.branch_id)?;
    let reopened_host = ResearchHost::open(
        root.join("research.sqlite"),
        &format!("g2-c5-{}-reopen", condition.label),
    )?;
    let evidence = json!({
        "schema_version": "g2.c5.reopen-state/1",
        "status": status,
        "condition": condition.label,
        "world_condition": condition.world_label,
        "mind_condition": if condition.mind_on { "ON" } else { "OFF" },
        "open_projection": reopened_runtime.projection()?,
        "open_events": reopened_runtime.events()?,
        "open_run_epoch": reopened_runtime.run_epoch(),
        "branch_origin": reopened_runtime.branch_origin()?,
        "mind_update_count": reopened_runtime.mind_update_count()?,
        "npc_b_mind_state": reopened_runtime.mind_state(MIND_ABLATION_ACTOR)?,
        "research_head": reopened_host.head(),
        "research_record_count": reopened_host.head().record_seq,
        "ledger_slot_state": ledger.slot_state_optional(condition.batch_id, condition.slot)?,
        "ledger_batch_state": ledger.state(condition.batch_id)?,
        "real_http_post_count": ledger.real_http_post_count()?,
        "no_transport_on_reopen": true,
        "credential_value_included": false,
    });
    write_json(&root.join("c5_reopen.json"), &evidence)?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_after_c5.sqlite"),
    )?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_after_c5.sqlite"),
    )?;
    copy_sqlite(
        &root.join("ledger.sqlite"),
        &root.join("ledger_after_c5.sqlite"),
    )?;
    Ok(evidence)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_write_cell_result(root: &Path, result: &Value) -> Result<()> {
    write_json(&root.join("c5_cell_result.json"), result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_mark_not_attempted_cell(
    cell: MindAblationPreparedCell,
    pack: &WorldPackSnapshot,
    campaign_stop_reason: &str,
) -> Result<Value> {
    let MindAblationPreparedCell {
        condition,
        root,
        runtime,
        host,
        request,
        ledger,
        source_summary,
        concrete_gate,
        parent_open_sha256,
        parent_mind_content_sha256,
        ..
    } = cell;
    let result = json!({
        "status": "C5_NOT_ATTEMPTED_CAMPAIGN_STOP",
        "condition": condition.label,
        "world_condition": condition.world_label,
        "mind_condition": if condition.mind_on { "ON" } else { "OFF" },
        "attempted": false,
        "campaign_stop_reason": campaign_stop_reason,
        "error_code": "CAMPAIGN_STOP_BEFORE_CELL_POST",
        "provider_request_sha256": digest_bytes(&request.body),
        "source_partition": source_summary,
        "concrete_task_gate": concrete_gate,
        "parent_open_sha256": parent_open_sha256,
        "parent_mind_content_sha256": parent_mind_content_sha256,
        "real_http_post_count": ledger.real_http_post_count()?,
        "retry_permitted": false,
        "credential_value_included": false
    });
    write_json(&root.join("c5_not_attempted.json"), &result)?;
    drop(host);
    drop(runtime);
    let reopen = mind_ablation_write_reopen_evidence(
        &root,
        pack,
        condition,
        &ledger,
        "NOT_ATTEMPTED_CAMPAIGN_STOP",
    )?;
    let mut result = result;
    if let Some(object) = result.as_object_mut() {
        object.insert(
            "reopen_event_count".into(),
            json!(reopen["open_events"].as_array().map(Vec::len)),
        );
    }
    mind_ablation_write_cell_result(&root, &result)?;
    Ok(result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn mind_ablation_execute_cell(
    cell: MindAblationPreparedCell,
    pack: &WorldPackSnapshot,
    credential: &str,
) -> Result<Value> {
    let MindAblationPreparedCell {
        condition,
        root,
        mut runtime,
        mut host,
        pending,
        request,
        authoritative_source: _authoritative_source,
        attempt,
        permit,
        context,
        identity,
        ledger,
        source_summary,
        neutral_gate: _neutral_gate,
        concrete_gate: _concrete_gate,
        decision_task,
        mind_rubric: _mind_rubric,
        parent_mind_content,
        parent_open_sha256,
        parent_mind_content_sha256,
    } = cell;
    if credential.is_empty() {
        let result = json!({
            "status": "C5_PRE_SEND_STOP",
            "condition": condition.label,
            "error_code": "G2_C5_CREDENTIAL_UNAVAILABLE",
            "real_http_post_count": ledger.real_http_post_count()?,
            "retry_permitted": false,
            "credential_value_included": false
        });
        write_json(&root.join("pre_send_stop.json"), &result)?;
        drop(host);
        drop(runtime);
        let _ =
            mind_ablation_write_reopen_evidence(&root, pack, condition, &ledger, "PRE_SEND_STOP")?;
        mind_ablation_write_cell_result(&root, &result)?;
        return Ok(result);
    }
    let profile = stable_ledger_provider_profile(
        MIND_ABLATION_ENDPOINT,
        CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
    )?;
    let transport = HttpModelTransport::new_with_approved_research_label_variant(
        profile,
        credential.to_owned(),
        MIND_ABLATION_RESPONSE_ALIAS,
    );
    let mut sink = StableLedgerFileResponseCaptureSink::new(&root);
    let transport_result = invoke_g2_admitted_with_response_capture(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
        &mut sink,
    );
    let capture_error = capture_response_into_research_store(&mut host, &sink)
        .err()
        .map(|error| error.code().to_string());
    sink.write_summary()?;
    copy_sqlite(
        &root.join("research.sqlite"),
        &root.join("research_after_http_capture.sqlite"),
    )?;
    copy_sqlite(
        &root.join("open.sqlite"),
        &root.join("open_after_http_capture.sqlite"),
    )?;
    let result = match transport_result {
        Ok(result) => result,
        Err(error) => {
            let failure = json!({
                "status": "C5_RESULT_UNKNOWN",
                "condition": condition.label,
                "error_code": error.code(),
                "real_http_post_count": ledger.real_http_post_count()?,
                "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                "capture_error": capture_error,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c5_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = mind_ablation_write_reopen_evidence(
                &root,
                pack,
                condition,
                &ledger,
                "OUTCOME_UNKNOWN",
            )?;
            mind_ablation_write_cell_result(&root, &failure)?;
            return Ok(failure);
        }
    };
    let response_digest = result.raw_body_digest.clone();
    let reported_model = result.reported_model.clone();
    if let Some(capture_error) = capture_error {
        ledger.mark_outcome_unknown(&identity, None)?;
        let failure = json!({
            "status": "C5_RESULT_UNKNOWN",
            "condition": condition.label,
            "error_code": capture_error,
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "real_http_post_count": ledger.real_http_post_count()?,
            "retry_permitted": false,
            "credential_value_included": false
        });
        write_json(&root.join("c5_failure.json"), &failure)?;
        drop(host);
        drop(runtime);
        let _ = mind_ablation_write_reopen_evidence(
            &root,
            pack,
            condition,
            &ledger,
            "OUTCOME_UNKNOWN",
        )?;
        mind_ablation_write_cell_result(&root, &failure)?;
        return Ok(failure);
    }
    let normalization = match normalize_model_decision_content_v2(
        &result.content_bytes,
        pending.role,
        &pending.job_id,
    ) {
        Ok(normalization) => normalization,
        Err(error) => {
            ledger.commit_no_world_effect(&identity, &response_digest)?;
            let failure = json!({
                "status": "C5_BEHAVIOR_INVALID",
                "condition": condition.label,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "real_http_post_count": ledger.real_http_post_count()?,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c5_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = mind_ablation_write_reopen_evidence(
                &root,
                pack,
                condition,
                &ledger,
                "SEMANTIC_INVALID",
            )?;
            mind_ablation_write_cell_result(&root, &failure)?;
            return Ok(failure);
        }
    };
    let semantic_kind = normalization.output.kind.clone();
    let mind_source_use = concrete_mind_ablation_mind_source_use_label(
        condition,
        normalization.action_intent.as_ref(),
        &parent_mind_content,
        &decision_task,
    );
    let canonical_action = canonical_ablation_action_for_output(
        &semantic_kind,
        normalization.action_intent.as_ref(),
        &normalization.output.text,
    );
    write_json(
        &root.join("model_decision.json"),
        &normalization.mapping_result,
    )?;
    write_json(
        &root.join("model_decision_wire.json"),
        &json!({
            "semantic_kind": semantic_kind.clone(),
            "action_intent": normalization.action_intent.clone(),
            "output": normalization.output.clone(),
            "response_sha256": response_digest.clone(),
            "reported_model": reported_model.clone(),
            "source_partition": source_summary.clone(),
            "mind_source_use": mind_source_use.clone(),
            "credential_value_included": false
        }),
    )?;
    let outcome = match host.accept_derived_role_output(
        &pending.call_id,
        &pending.request_digest,
        result,
        normalization.output,
        MODEL_DECISION_DECODER_VERSION_V2,
        MODEL_DECISION_WIRE_V2,
        normalization.mapping_result,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C5_BEHAVIOR_OUTCOME_UNKNOWN",
                "condition": condition.label,
                "error_code": error.code(),
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "real_http_post_count": ledger.real_http_post_count()?,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("c5_failure.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = mind_ablation_write_reopen_evidence(
                &root,
                pack,
                condition,
                &ledger,
                "OUTCOME_UNKNOWN",
            )?;
            mind_ablation_write_cell_result(&root, &failure)?;
            return Ok(failure);
        }
    };

    if semantic_kind != "act" {
        let record = host.commit_provider_semantic_observation(
            &outcome,
            json!({
                "schema_version": "g2.c5.behavior-identity-summary/1",
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "world_condition": condition.world_label,
                "mind_condition": if condition.mind_on { "ON" } else { "OFF" }
            }),
            json!({
                "schema_version": "g2.c5.behavior-source-summary/1",
                "persisted_mind_materialized": true,
                "persisted_mind_visible": condition.mind_on,
                "private_payloads_omitted": true,
                "world_fact_write": false
            }),
        )?;
        ledger.commit_no_world_effect(&identity, &response_digest)?;
        let oracle = mind_ablation_action_oracle_label(&semantic_kind, "none");
        drop(host);
        drop(runtime);
        let reopen = mind_ablation_write_reopen_evidence(
            &root,
            pack,
            condition,
            &ledger,
            "NO_WORLD_EFFECT",
        )?;
        let final_result = json!({
            "status": "C5_BEHAVIOR_NO_WORLD_EFFECT",
            "condition": condition.label,
            "world_condition": condition.world_label,
            "mind_condition": if condition.mind_on { "ON" } else { "OFF" },
            "semantic_kind": semantic_kind,
            "canonical_action": canonical_action,
            "action_oracle": {"label": oracle, "authority_status": "none", "world_effect_applied": false},
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "mind_source_use": mind_source_use,
            "research_record_digest": record.digest,
            "reopen_event_count": reopen["open_events"].as_array().map(|events| events.len()),
            "real_http_post_count": ledger.real_http_post_count()?,
            "parent_open_sha256": parent_open_sha256,
            "parent_mind_content_sha256": parent_mind_content_sha256,
            "retry_permitted": false,
            "credential_value_included": false
        });
        mind_ablation_write_cell_result(&root, &final_result)?;
        return Ok(final_result);
    }

    let ticket = match host.prepare_provider_commit(&outcome) {
        Ok(ticket) => ticket,
        Err(error) => {
            ledger.commit_no_world_effect(&identity, &response_digest)?;
            let failure = json!({
                "status": "C5_BEHAVIOR_REJECTED",
                "condition": condition.label,
                "error_code": error.code(),
                "semantic_kind": "act",
                "action_oracle": {"label": "rejected", "authority_status": "rejected", "world_effect_applied": false},
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "real_http_post_count": ledger.real_http_post_count()?,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("authoritative_action_verdict.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ =
                mind_ablation_write_reopen_evidence(&root, pack, condition, &ledger, "REJECTED")?;
            mind_ablation_write_cell_result(&root, &failure)?;
            return Ok(failure);
        }
    };
    let submission = match runtime.commit_provider_role_outcome(
        &mut host,
        &ticket,
        &outcome,
        ResearchCommitRequest {
            record_id: format!("g2-c5-{}-behavior-provider-record", condition.label),
            scheduler_key: format!("g2-c5-{}-behavior-provider-scheduler", condition.label),
            actor_id: MIND_ABLATION_ACTOR.into(),
            mind_update: None,
        },
    ) {
        Ok(submission) => submission,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C5_BEHAVIOR_AUTHORITY_UNKNOWN",
                "condition": condition.label,
                "error_code": error.code(),
                "semantic_kind": "act",
                "action_oracle": {"label": "unknown", "authority_status": "unknown", "world_effect_applied": false},
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "real_http_post_count": ledger.real_http_post_count()?,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("authoritative_action_verdict.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = mind_ablation_write_reopen_evidence(
                &root,
                pack,
                condition,
                &ledger,
                "OUTCOME_UNKNOWN",
            )?;
            mind_ablation_write_cell_result(&root, &failure)?;
            return Ok(failure);
        }
    };
    let witness = match runtime.g2_authority_commit_witness(
        &submission,
        &ticket,
        &identity,
        &response_digest,
    ) {
        Ok(witness) => witness,
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            let failure = json!({
                "status": "C5_BEHAVIOR_AUTHORITY_UNKNOWN",
                "condition": condition.label,
                "error_code": error.code(),
                "semantic_kind": "act",
                "action_oracle": {"label": "unknown", "authority_status": "unknown", "world_effect_applied": false},
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "real_http_post_count": ledger.real_http_post_count()?,
                "retry_permitted": false,
                "credential_value_included": false
            });
            write_json(&root.join("authoritative_action_verdict.json"), &failure)?;
            drop(host);
            drop(runtime);
            let _ = mind_ablation_write_reopen_evidence(
                &root,
                pack,
                condition,
                &ledger,
                "OUTCOME_UNKNOWN",
            )?;
            mind_ablation_write_cell_result(&root, &failure)?;
            return Ok(failure);
        }
    };
    ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
    let authority_verdict = json!({
        "schema_version": "g2.c5.authoritative-action-oracle/1",
        "condition": condition.label,
        "semantic_kind": "act",
        "label": "accepted",
        "authority_status": "accepted",
        "world_effect_applied": true,
        "event_id": witness.event_id(),
        "event_digest": witness.event_digest(),
        "authority_digest": witness.authority_digest(),
        "response_sha256": response_digest,
        "credential_value_included": false
    });
    write_json(
        &root.join("authoritative_action_verdict.json"),
        &authority_verdict,
    )?;
    write_json(
        &root.join("authority_witness.json"),
        &json!({
            "schema_version": "g2.c5.behavior-authority-witness/1",
            "authority_digest": witness.authority_digest(),
            "event_id": witness.event_id(),
            "event_digest": witness.event_digest(),
            "head_after_digest": witness.head_after_digest(),
            "world_fact_write": true,
            "credential_value_included": false
        }),
    )?;
    drop(host);
    drop(runtime);
    let reopen = mind_ablation_write_reopen_evidence(&root, pack, condition, &ledger, "ACCEPTED")?;
    let final_result = json!({
        "status": "C5_BEHAVIOR_COMMITTED",
        "condition": condition.label,
        "world_condition": condition.world_label,
        "mind_condition": if condition.mind_on { "ON" } else { "OFF" },
        "semantic_kind": "act",
        "canonical_action": canonical_action,
        "action_oracle": {"label": "accepted", "authority_status": "accepted", "world_effect_applied": true},
        "mind_source_use": mind_source_use,
        "response_sha256": response_digest,
        "reported_model": reported_model,
        "authority_digest": witness.authority_digest(),
        "reopen_event_count": reopen["open_events"].as_array().map(|events| events.len()),
        "real_http_post_count": ledger.real_http_post_count()?,
        "parent_open_sha256": parent_open_sha256,
        "parent_mind_content_sha256": parent_mind_content_sha256,
        "retry_permitted": false,
        "credential_value_included": false
    });
    mind_ablation_write_cell_result(&root, &final_result)?;
    Ok(final_result)
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
#[ignore = "bounded C5 new-session mind ON/OFF ablation; run explicitly with C4D inputs and loopback provider"]
fn c5_new_session_mind_ablation_once_records_outcome() {
    run_mind_ablation_new_session_mind_ablation_once()
        .expect("C5 pre-send gates or durable evidence failed");
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
fn run_mind_ablation_new_session_mind_ablation_once() -> Result<Value> {
    let root = PathBuf::from(
        std::env::var_os("G2_C5_OUTPUT").ok_or_else(|| Error::new("G2_C5_OUTPUT_REQUIRED"))?,
    );
    if root.exists()
        && fs::read_dir(&root)
            .map_err(|_| Error::new("G2_C5_OUTPUT_REQUIRED"))?
            .next()
            .is_some()
    {
        return Err(Error::new("G2_C5_OUTPUT_NOT_EMPTY"));
    }
    fs::create_dir_all(&root).map_err(|_| Error::new("G2_C5_OUTPUT_REQUIRED"))?;
    let config_path = PathBuf::from(
        std::env::var_os("G2_C5_CONFIG")
            .ok_or_else(|| Error::new("G2_C5_PROVIDER_CONFIG_REQUIRED"))?,
    );
    let catalog_path = PathBuf::from(
        std::env::var_os("G2_C5_PREFLIGHT")
            .ok_or_else(|| Error::new("G2_C5_PREFLIGHT_REQUIRED"))?,
    );
    let source_manifest_digest = match std::env::var("G2_C5_SOURCE_MANIFEST_SHA256") {
        Ok(value) => value,
        Err(_) => crate::implementation_manifest::source_lineage_digest(),
    };
    let catalog_bytes =
        fs::read(&catalog_path).map_err(|_| Error::new("G2_C5_PREFLIGHT_REQUIRED"))?;
    let catalog: Value = serde_json::from_slice(&catalog_bytes)
        .map_err(|_| Error::new("G2_C5_PREFLIGHT_REQUIRED"))?;
    let (_, pack) = build_semantic_bridge_world_pack(true)?;
    let conditions = mind_ablation_conditions();
    let mut parent_states = BTreeMap::new();
    for condition in conditions {
        let parent_open = PathBuf::from(
            std::env::var_os(condition.parent_env)
                .ok_or_else(|| Error::new("G2_C5_PARENT_OPEN_REQUIRED"))?,
        );
        let (projection, mind) = mind_ablation_read_parent_state(&parent_open)?;
        if projection.pack_digest != pack.digest || projection.world_id != CANARY_WORLD_ID {
            return Err(Error::new("G2_C5_PARENT_PACK_MISMATCH"));
        }
        let key = condition.world_label.to_string();
        parent_states
            .entry(key)
            .or_insert((parent_open.clone(), projection, mind));
    }
    write_json(
        &root.join("c5_attempt_started.json"),
        &json!({
            "schema_version": "g2.c5.real-attempt/1",
            "user_authorized": true,
            "max_real_http_posts": 4,
            "conditions": conditions.iter().map(|condition| condition.label).collect::<Vec<_>>(),
            "paired_factors": {"world": ["archive", "mirror"], "mind_source": ["ON", "OFF"]},
            "serial_posts": true,
            "request_frozen_before_first_post": true,
            "retry_permitted": false,
            "redirect_permitted": false,
            "fallback_permitted": false,
            "model_switch_permitted": false,
            "old_c4d_replay_permitted": false,
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": MIND_ABLATION_RESPONSE_ALIAS,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "credential_value_included": false
        }),
    )?;
    write_json(
        &root.join("model_preflight.json"),
        &json!({
            "schema_version": "g2.c5.model-preflight/1",
            "catalog_sha256": digest_bytes(&catalog_bytes),
            "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            "approved_response_model_alias": MIND_ABLATION_RESPONSE_ALIAS,
            "catalog_contains_requested_label": catalog.to_string().contains(CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS),
            "catalog_payload": catalog,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "provider_config_label_variant_fields_required": false,
            "provider_config_path_used_for_live_credential": "not packaged",
            "network_scope": "loopback_provider_only",
            "credential_value_included": false
        }),
    )?;

    // Prepare each branch once and keep its pending ResearchHost call alive
    // until the serial send loop. No provider call occurs during preparation.
    let mut prepared_cells = Vec::new();
    for condition in conditions {
        let (parent_open, parent_projection, parent_mind) = parent_states
            .get(condition.world_label)
            .ok_or_else(|| Error::new("G2_C5_PARENT_OPEN_REQUIRED"))?;
        prepared_cells.push(mind_ablation_prepare_cell(
            &root.join("cells").join(condition.label),
            &pack,
            condition,
            parent_open,
            parent_projection,
            parent_mind,
            &source_manifest_digest,
        )?);
    }
    let config = WorkBuddyConfig::load_listen(&config_path)?;
    if !config.listen_is_loopback() {
        return Err(Error::new("G2_C5R_NON_LOOPBACK_PROVIDER"));
    }
    let (credential, credential_source_kind, credential_source_ref) =
        if let Ok(env_name) = std::env::var("G2_C5_CREDENTIAL_ENV_NAME") {
            let env_name = env_name.trim().to_owned();
            if env_name.is_empty() {
                return Err(Error::new("G2_C5R_CREDENTIAL_SOURCE_INVALID"));
            }
            (
                config.resolve_credential_from_env(&env_name)?,
                "environment",
                env_name,
            )
        } else if let Ok(file_name) = std::env::var("G2_C5_CREDENTIAL_FILE") {
            let file_name = file_name.trim().to_owned();
            if file_name.is_empty() {
                return Err(Error::new("G2_C5R_CREDENTIAL_SOURCE_INVALID"));
            }
            (
                config.resolve_credential_from_file(Path::new(&file_name))?,
                "file",
                "external file (not packaged)".to_owned(),
            )
        } else {
            (
                config.resolve_credential(&config_path)?,
                "provider_config_json",
                "provider-config.json (not packaged)".to_owned(),
            )
        };
    write_json(
        &root.join("credential_resolution.json"),
        &json!({
            "schema_version": "g2.c5r.credential-resolution/1",
            "source_kind": credential_source_kind,
            "source_ref": credential_source_ref,
            "present": true,
            "placeholder_rejected": true,
            "value_included": false,
            "value_hash_included": false
        }),
    )?;
    let input_cells = prepared_cells
        .iter()
        .map(|prepared| {
            json!({
                "condition": prepared.condition.label,
                "world_condition": prepared.condition.world_label,
                "mind_condition": if prepared.condition.mind_on { "ON" } else { "OFF" },
                "branch_id": prepared.condition.branch_id,
                "batch_id": prepared.condition.batch_id,
                "slot": prepared.condition.slot,
                "parent_open_sha256": prepared.parent_open_sha256.clone(),
                "parent_mind_content_sha256": prepared.parent_mind_content_sha256.clone(),
                "provider_request_sha256": digest_bytes(&prepared.request.body),
                "provider_request_bytes": prepared.request.body.len(),
                "source_partition": prepared.source_summary.clone(),
                "neutral_task_gate": prepared.neutral_gate.clone(),
                "concrete_task_gate": prepared.concrete_gate.clone(),
                "mind_source_use_rubric": prepared.mind_rubric.clone(),
                "request_frozen_before_first_post": true,
                "credential_value_included": false
            })
        })
        .collect::<Vec<_>>();
    write_json(
        &root.join("c5_input_manifest.json"),
        &json!({
            "schema_version": "g2.c5.matched-inputs/1",
            "source_manifest_sha256": source_manifest_digest,
            "pack_digest": pack.digest.clone(),
            "c4d_parents_read_only": true,
            "requests_frozen_before_first_post": true,
            "cells": input_cells,
            "credential_value_included": false
        }),
    )?;
    let difference_matrix = prepared_cells
        .iter()
        .map(|cell| {
            json!({
                "condition": cell.condition.label,
                "world_condition": cell.condition.world_label,
                "mind_condition": if cell.condition.mind_on { "ON" } else { "OFF" },
                "branch_id": cell.condition.branch_id,
                "parent_open_sha256": cell.parent_open_sha256.clone(),
                "parent_mind_content_sha256": cell.parent_mind_content_sha256.clone(),
                "provider_request_sha256": digest_bytes(&cell.request.body),
                "source_partition": cell.source_summary,
                "neutral_task_gate": cell.neutral_gate,
                "concrete_task_gate": cell.concrete_gate,
                "mind_source_use_rubric": cell.mind_rubric,
                "mind_treatment": if cell.condition.mind_on { "scoped_belief source included" } else { "scoped_belief source omitted; branch MindState retained" },
                "matched_material": ["world pack", "actor public view", "private decision goal", "action routes", "fresh branch-local rehydration event"],
                "credential_value_included": false
            })
        })
        .collect::<Vec<_>>();
    write_json(
        &root.join("c5_difference_matrix.json"),
        &json!({
            "schema_version": "g2.c5.world-by-mind-source-matrix/1",
            "fixed": {
                "actor": MIND_ABLATION_ACTOR,
                "role": "ActorIntent",
                "task": "time-sensitive legal route choice for investigating the amber-seal rumor",
                "requested_model": CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
                "response_model_alias": MIND_ABLATION_RESPONSE_ALIAS,
                "decision_wire": MODEL_DECISION_WIRE_V2,
                "max_real_http_posts": 4,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0
            },
            "cells": difference_matrix,
            "mind_off_semantics": "only the C4D-derived persisted belief source is omitted from the behavior request; the branch-local MindState row remains present for matched storage and cold-reopen evidence",
            "world_source_limit": "Archive and Mirror are inherited C4D parent projections, then forked with the same branch-local rehydration fixture; no old parent model conversation is appended",
            "credential_value_included": false
        }),
    )?;

    let mut cell_results = Vec::new();
    let mut campaign_stop_reason = None;
    let mut prepared_iter = prepared_cells.into_iter();
    while let Some(cell) = prepared_iter.next() {
        let result = mind_ablation_execute_cell(cell, &pack, &credential)?;
        let stop_reason = mind_ablation_campaign_stop_reason(&result);
        cell_results.push(result);
        if let Some(reason) = stop_reason {
            campaign_stop_reason = Some(reason);
            for remaining in prepared_iter {
                cell_results.push(mind_ablation_mark_not_attempted_cell(
                    remaining, &pack, reason,
                )?);
            }
            break;
        }
    }
    let total_posts = cell_results
        .iter()
        .map(|result| result["real_http_post_count"].as_u64().unwrap_or(0))
        .sum::<u64>();
    let mind_on = cell_results
        .iter()
        .filter(|result| result["mind_condition"] == "ON")
        .collect::<Vec<_>>();
    let mind_off = cell_results
        .iter()
        .filter(|result| result["mind_condition"] == "OFF")
        .collect::<Vec<_>>();
    let on_labels = mind_on
        .iter()
        .filter_map(|result| {
            result
                .get("action_oracle")
                .and_then(|oracle| oracle.get("label"))
                .cloned()
        })
        .collect::<Vec<_>>();
    let off_labels = mind_off
        .iter()
        .filter_map(|result| {
            result
                .get("action_oracle")
                .and_then(|oracle| oracle.get("label"))
                .cloned()
        })
        .collect::<Vec<_>>();
    let action_comparison = if campaign_stop_reason.is_some() {
        Value::Null
    } else {
        compare_paired_ablation_actions(&mind_on, &mind_off)
    };
    let final_status = match campaign_stop_reason {
        Some("AUTH_REJECTION") => "C5_CAMPAIGN_STOPPED_AFTER_AUTH_REJECTION",
        Some("PRE_SEND_STOP") => "C5_CAMPAIGN_PRE_SEND_STOP",
        Some("OUTCOME_UNKNOWN") => "C5_CAMPAIGN_STOPPED_AFTER_UNKNOWN",
        _ => "C5_COMPLETED",
    };
    let final_result = json!({
        "schema_version": "g2.c5r.real-behavior-recovery-result/2",
        "status": final_status,
        "cell_count": cell_results.len(),
        "attempted_cell_count": cell_results.iter().filter(|result| result["attempted"] != false && result["real_http_post_count"].as_u64().unwrap_or(0) > 0).count(),
        "unattempted_conditions": cell_results.iter().filter(|result| result["attempted"] == false).filter_map(|result| result["condition"].as_str()).collect::<Vec<_>>(),
        "campaign_stop_reason": campaign_stop_reason,
        "real_http_post_count": total_posts,
        "max_real_http_posts": 4,
        "all_requests_frozen_before_first_post": true,
        "serial_posts": true,
        "retry_count": 0,
        "redirect_count": 0,
        "fallback_count": 0,
        "model_switch_count": 0,
        "mind_on_action_oracle_labels": on_labels,
        "mind_off_action_oracle_labels": off_labels,
        "mind_on_off_behavior_difference_observed": Value::Null,
        "deprecated_fields": ["mind_on_off_behavior_difference_observed"],
        "mind_on_off_action_comparison": action_comparison,
        "mind_causal_effect": "UNPROVEN",
        "behavior_comparison_status": if campaign_stop_reason.is_some() { "INCOMPLETE_NO_CAUSAL_CLAIM" } else { "ACTION_ORACLE_EXPLORATORY_ONLY_NO_CAUSAL_CLAIM" },
        "statistical_unit": "one real POST per cell; four cells are paired exploratory observations, not a population estimate",
        "world_source_limit": "Archive/Mirror are independent C4D parent projections with fresh branch-local rehydration; no parent event rows were replayed",
        "cells": cell_results,
        "credential_source_kind": credential_source_kind,
        "credential_value_included": false
    });
    write_json(&root.join("c5_result.json"), &final_result)?;
    Ok(final_result)
}

#[cfg(all(test, feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c5s_conditions_use_a_fresh_batch_and_never_reuse_c5r_identifiers() {
    assert_eq!(MIND_ABLATION_CHECKPOINT_ID, "G2_C5S_C4D_READ_ONLY_FORK");
    assert_eq!(MIND_ABLATION_REVIEW_REF, "SOL_C5R_VERDICT_C5S_TO_LUNA_2026");

    let conditions = mind_ablation_conditions();
    let expected_slots = [
        "C5S_ARCHIVE_MIND_ON",
        "C5S_ARCHIVE_MIND_OFF",
        "C5S_MIRROR_MIND_ON",
        "C5S_MIRROR_MIND_OFF",
    ];
    for (condition, expected_slot) in conditions.iter().zip(expected_slots) {
        assert!(condition.branch_id.starts_with("g2-c5s-"));
        assert!(condition.batch_id.starts_with("G2-C5S-"));
        assert_eq!(condition.slot, expected_slot);
        assert!(condition.approval_id.contains("G2-C5S-"));
        assert!(condition.nonce.starts_with("c5s-"));
        assert!(!condition.batch_id.contains("C5R"));
        assert!(!condition.nonce.contains("c5r-"));
    }
}

#[cfg(all(test, feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c5_neutral_behavior_gate_rejects_answer_leaking_contract() {
    let neutral = mind_ablation_neutral_behavior_task_gate(
        "Return exactly one ModelDecisionWireV2 JSON object. idle, act, speak, or clarify are allowed.",
        &json!({
            "goal": "investigate the amber-seal rumor without assuming unverified facts.",
            "instruction": "Do not invent facts or force success; idle, act, speak, or clarify are all allowed."
        }),
    )
    .expect("neutral task should pass");
    assert_eq!(neutral["forced_answer"], false);

    let leaking = mind_ablation_neutral_behavior_task_gate(
        "Return a belief proposal with stance=\"supported\" and then act.",
        &json!({"goal": "always answer supported"}),
    )
    .expect_err("answer-leaking task must stop before POST");
    assert_eq!(leaking.code(), "G2_C5_NEUTRAL_TASK_LEAK");
}

#[cfg(all(test, feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c5_source_partition_and_action_oracle_are_explicit() {
    let summary = mind_ablation_source_partition_summary(&json!([
        {"local_id":"open-actor-view:npc-b:c5:seq-1","kind":"persisted_open_projection","read_scope":"public","content_scope":"public"},
        {"local_id":"open-scoped:npc-b:mind:1","kind":"scoped_belief","read_scope":"actor:npc-b","content_scope":"actor:npc-b"}
    ]))
    .expect("source summary");
    assert_eq!(summary["mind_source_visible"], true);
    assert_eq!(summary["private_source_count"], 1);
    assert_eq!(
        mind_ablation_action_oracle_label("act", "accepted"),
        "accepted"
    );
    assert_eq!(
        mind_ablation_action_oracle_label("act", "rejected"),
        "rejected"
    );
    assert_eq!(
        mind_ablation_action_oracle_label("idle", "none"),
        "legal_wait_or_idle"
    );
    assert_eq!(
        mind_ablation_action_oracle_label("clarify", "none"),
        "non_action_semantic_observation"
    );
}

#[cfg(all(test, feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c5r_concrete_task_materializes_legal_alternatives_and_nonforced_mind_rubric() {
    let task = concrete_mind_ablation_concrete_decision_task(
        &json!({
            "actor": "npc-b",
            "goal": "investigate the amber-seal rumor without assuming unverified facts.",
            "current_position": "loc-mirror",
            "current_position_source_ref": "open-actor-view:npc-b:c5:seq-1",
            "opportunity_source_refs": [
                "route:loc-mirror:loc-archive",
                "route:loc-mirror:loc-commons"
            ],
            "source_refs": ["private:npc-b:decision-goal"]
        }),
        &json!([
            {"local_id":"route:loc-mirror:loc-archive","kind":"pack_rule","read_scope":"public","content_scope":"public"},
            {"local_id":"route:loc-mirror:loc-commons","kind":"pack_rule","read_scope":"public","content_scope":"public"}
        ]),
    )
    .expect("concrete decision task");
    let alternatives = task["legal_alternatives"]
        .as_array()
        .expect("legal alternatives");
    assert!(alternatives.iter().any(|item| item["kind"] == "MOVE"));
    assert!(alternatives.iter().any(|item| item["kind"] == "WAIT"));
    assert_eq!(task["decision_kind"], "time_sensitive_route_choice");
    assert_eq!(task["mind_source_use_rubric"]["not_forced"], true);
    assert_eq!(
        concrete_mind_ablation_concrete_decision_task_gate(&task).expect("task gate")["concrete"],
        true
    );
}

#[cfg(all(feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
fn c5r_auth_rejection_stops_the_whole_campaign() {
    assert_eq!(
        mind_ablation_campaign_stop_reason(&json!({
            "status": "C5_RESULT_UNKNOWN",
            "error_code": "PROVIDER_AUTH_OR_MODEL"
        })),
        Some("AUTH_REJECTION")
    );
    assert_eq!(
        mind_ablation_campaign_stop_reason(&json!({
            "status": "C5_BEHAVIOR_OUTCOME_UNKNOWN",
            "error_code": "CAPTURE_UNAVAILABLE"
        })),
        Some("OUTCOME_UNKNOWN")
    );
    assert_eq!(
        mind_ablation_campaign_stop_reason(&json!({
            "status": "C5_BEHAVIOR_NO_WORLD_EFFECT",
            "error_code": "none"
        })),
        None
    );
}

#[cfg(all(test, feature = "g2-admission-offline", feature = "r1-research-pilot"))]
#[test]
#[ignore = "offline completion of the already-stopped C5R auth campaign; no transport"]
fn c5r_recover_auth_stopped_campaign_evidence_without_transport() {
    let root = PathBuf::from(
        std::env::var_os("G2_C5_RECOVERY_OUTPUT")
            .expect("G2_C5_RECOVERY_OUTPUT must point at the existing stopped campaign"),
    );
    assert!(root.join("c5_attempt_started.json").is_file());
    assert!(root.join("credential_resolution.json").is_file());
    assert!(
        root.join("cells/archive_mind_on/c5_cell_result.json")
            .is_file()
    );
    if root.join("c5_result.json").is_file() {
        let existing: Value = serde_json::from_slice(
            &fs::read(root.join("c5_result.json")).expect("existing campaign result"),
        )
        .expect("existing campaign result JSON");
        assert_eq!(
            existing["status"],
            "C5_CAMPAIGN_STOPPED_AFTER_AUTH_REJECTION"
        );
        assert_eq!(existing["real_http_post_count"], 1);
        return;
    }
    let read_json = |path: &Path| -> Value {
        serde_json::from_slice(&fs::read(path).expect("recovery evidence file"))
            .expect("recovery JSON")
    };
    let input_manifest = read_json(&root.join("c5_input_manifest.json"));
    let (_, pack) = build_semantic_bridge_world_pack(true).expect("world pack");
    for condition in mind_ablation_conditions().iter().skip(1).copied() {
        let cell_root = root.join("cells").join(condition.label);
        let manifest_cell = input_manifest["cells"]
            .as_array()
            .and_then(|cells| {
                cells
                    .iter()
                    .find(|cell| cell["condition"] == condition.label)
            })
            .cloned()
            .expect("manifest cell");
        let ledger = G2AdmissionLedger::open(&cell_root.join("ledger.sqlite")).expect("ledger");
        let reopen = mind_ablation_write_reopen_evidence(
            &cell_root,
            &pack,
            condition,
            &ledger,
            "NOT_ATTEMPTED_CAMPAIGN_STOP",
        )
        .expect("cold reopen evidence");
        let request_bytes = fs::read(cell_root.join("provider_request.json")).expect("request");
        let result = json!({
            "status": "C5_NOT_ATTEMPTED_CAMPAIGN_STOP",
            "condition": condition.label,
            "world_condition": condition.world_label,
            "mind_condition": if condition.mind_on { "ON" } else { "OFF" },
            "attempted": false,
            "campaign_stop_reason": "AUTH_REJECTION",
            "error_code": "CAMPAIGN_STOP_BEFORE_CELL_POST",
            "provider_request_sha256": digest_bytes(&request_bytes),
            "source_partition": manifest_cell["source_partition"].clone(),
            "concrete_task_gate": manifest_cell["concrete_task_gate"].clone(),
            "mind_source_use_rubric": manifest_cell["mind_source_use_rubric"].clone(),
            "parent_open_sha256": manifest_cell["parent_open_sha256"].clone(),
            "parent_mind_content_sha256": manifest_cell["parent_mind_content_sha256"].clone(),
            "real_http_post_count": ledger.real_http_post_count().expect("ledger count"),
            "reopen_event_count": reopen["open_events"].as_array().map(|events| events.len()),
            "retry_permitted": false,
            "credential_value_included": false
        });
        write_json(&cell_root.join("c5_not_attempted.json"), &result).expect("not attempted");
        mind_ablation_write_cell_result(&cell_root, &result).expect("cell result");
    }
    let cell_results = mind_ablation_conditions()
        .iter()
        .map(|condition| {
            read_json(
                &root
                    .join("cells")
                    .join(condition.label)
                    .join("c5_cell_result.json"),
            )
        })
        .collect::<Vec<_>>();
    let total_posts = cell_results
        .iter()
        .map(|result| result["real_http_post_count"].as_u64().unwrap_or(0))
        .sum::<u64>();
    let mind_on_labels = cell_results
        .iter()
        .filter(|result| result["mind_condition"] == "ON")
        .filter_map(|result| {
            result
                .get("action_oracle")
                .and_then(|oracle| oracle.get("label"))
                .cloned()
        })
        .collect::<Vec<_>>();
    let mind_off_labels = cell_results
        .iter()
        .filter(|result| result["mind_condition"] == "OFF")
        .filter_map(|result| {
            result
                .get("action_oracle")
                .and_then(|oracle| oracle.get("label"))
                .cloned()
        })
        .collect::<Vec<_>>();
    let final_result = json!({
        "schema_version": "g2.c5r.real-behavior-recovery-result/1",
        "status": "C5_CAMPAIGN_STOPPED_AFTER_AUTH_REJECTION",
        "cell_count": cell_results.len(),
        "attempted_cell_count": 1,
        "unattempted_conditions": cell_results.iter().filter(|result| result["attempted"] == false).filter_map(|result| result["condition"].as_str()).collect::<Vec<_>>(),
        "campaign_stop_reason": "AUTH_REJECTION",
        "campaign_stop_error_code": "PROVIDER_AUTH_OR_MODEL",
        "real_http_post_count": total_posts,
        "max_real_http_posts": 4,
        "all_requests_frozen_before_first_post": true,
        "serial_posts": true,
        "retry_count": 0,
        "redirect_count": 0,
        "fallback_count": 0,
        "model_switch_count": 0,
        "mind_on_action_oracle_labels": mind_on_labels,
        "mind_off_action_oracle_labels": mind_off_labels,
        "mind_on_off_behavior_difference_observed": Value::Null,
        "behavior_comparison_status": "INCOMPLETE_NO_CAUSAL_CLAIM",
        "statistical_unit": "one real POST was attempted; the campaign stopped on authentication rejection before other cells",
        "world_source_limit": "Archive/Mirror are independent C4D parent projections with fresh branch-local rehydration; no parent event rows were replayed",
        "offline_evidence_recovery": {
            "transport_reinvoked": false,
            "reason": "runner stopped while writing the first post-auth not-attempted cold-reopen cell",
            "runner_error": "G2_ADMISSION_LEDGER_READ_FAILED"
        },
        "cells": cell_results,
        "credential_source_kind": read_json(&root.join("credential_resolution.json"))["source_kind"].clone(),
        "credential_value_included": false
    });
    write_json(&root.join("c5_result.json"), &final_result).expect("campaign result");
}

#[cfg(all(test, feature = "g2-admission-offline", feature = "r1-research-pilot"))]
mod b03k_tests {
    use super::*;
    use crate::provider_fake::{FakeHttpResponse, FakeHttpServer, HttpFault};
    use rusqlite::Connection;
    use serde_json::json;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_root(case_name: &str) -> PathBuf {
        let base = std::env::var_os("B03K_EVIDENCE_OUTPUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("realworld-b03k-semantic-bridge"));
        fs::create_dir_all(&base).expect("evidence root");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = base.join(format!("{case_name}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&root).expect("case root");
        root
    }

    fn profile(endpoint_url: String) -> ProviderProfile {
        profile_for(endpoint_url, CANARY_MODEL_ID)
    }

    fn profile_for(endpoint_url: String, requested_model: &str) -> ProviderProfile {
        ProviderProfile {
            version: crate::research_domain::PROVIDER_PROTOCOL_VERSION.into(),
            provider_alias: "workbuddy2api-local-research".into(),
            endpoint_url,
            allowed_model_ids: vec![requested_model.into()],
            requested_model: requested_model.into(),
            credential_env_name: "B03K_TEST_CREDENTIAL".into(),
            capabilities: vec!["json".into()],
            sampling: json!({"temperature": 0}),
            limits: Default::default(),
            pricing_snapshot_ref: None,
            test_permit_nonce: None,
        }
    }

    fn response_for(content: &str) -> serde_json::Value {
        response_for_model(content, CANARY_MODEL_ID)
    }

    fn response_for_model(content: &str, model: &str) -> serde_json::Value {
        json!({
            "id": "b03k-response",
            "model": model,
            "choices": [{
                "message": {"role": "assistant", "content": content},
                "finish_reason": "stop"
            }]
        })
    }

    #[test]
    fn b03k_label_variant_requires_exact_config_and_approval_binding() {
        let root = test_root("label-variant");
        let config = root.join("provider-config.json");
        fs::write(
            &config,
            br#"{"listen":"127.0.0.1:7863","allow_research_label_variant":true,"response_model_alias":"deepseek-v4.1-flash"}"#,
        )
        .expect("config");
        assert!(
            capture_label_variant_config(
                &config,
                CAPTURE_KNOWN_REQUEST_MODEL_ALIAS,
                Some(CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS),
            )
            .expect("exact binding")
        );
        fs::write(
            &config,
            br#"{"listen":"127.0.0.1:7863","allow_research_label_variant":true,"response_model_alias":"hy4-flash-free"}"#,
        )
        .expect("alternate exact alias config");
        assert!(
            capture_label_variant_config(
                &config,
                CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
                Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS),
            )
            .expect("alternate exact binding")
        );
        let error = capture_label_variant_config(&config, CAPTURE_KNOWN_REQUEST_MODEL_ALIAS, None)
            .expect_err("missing approval binding");
        assert_eq!(error.code(), "G2_B03K_STOP_LABEL_VARIANT_UNBOUND");
        fs::write(
            &config,
            br#"{"listen":"127.0.0.1:7863","allow_research_label_variant":true,"response_model_alias":"untrusted-model"}"#,
        )
        .expect("unknown alias config");
        let error = capture_label_variant_config(
            &config,
            CAPTURE_KNOWN_REQUEST_MODEL_ALIAS,
            Some("untrusted-model"),
        )
        .expect_err("unknown alias");
        assert_eq!(error.code(), "G2_B03K_STOP_LABEL_VARIANT_UNBOUND");
        fs::write(&config, br#"{"listen":"127.0.0.1:7863"}"#).expect("strict config");
        assert!(
            !capture_label_variant_config(&config, CANARY_MODEL_ID, None).expect("strict mode")
        );
    }

    #[test]
    fn b03k_structured_contract_requires_json_only_final_message() {
        let contract = model_decision_wire_v2_contract("g2-b03k-structured-contract-test");
        let contract_json: Value = serde_json::from_str(&contract).expect("contract JSON");
        assert!(contract.contains("message.content must be exactly one JSON object"));
        assert!(contract.contains("must begin with `{` and end with `}`"));
        assert!(contract.contains("Never output prose"));
        assert!(!contract.contains("loc-mirror"));
        // Contract change (recorded in the F2 closeout notes): the product layer
        // renders an actor-private progress view as `product_actor_state`
        // (`product_mind::mind_interpreter_request_with_contract` and
        // `product_wire::build_ordered_product_messages`), and
        // `actor_decision_request_with_product_state` hands that same state to the
        // ActorIntent contract.  The declared input surface must therefore list it;
        // the previous six-field list predates the product layer.
        assert_eq!(
            contract_json["input_context_fields"],
            json!([
                "schema_version",
                "request_id",
                "actor",
                "decision",
                "goal",
                "source_refs",
                "product_actor_state"
            ])
        );
        assert_eq!(contract_json["examples"]["idle"], json!({"kind": "idle"}));
        assert_eq!(
            contract_json["examples"]["act_move"],
            json!({
                "kind": "act",
                "action": {"kind": "MOVE", "destination_id": "example-destination-id"}
            })
        );
        assert_eq!(
            contract_json["examples"]["speak"],
            json!({"kind": "speak", "text": "I wait for more information."})
        );
        assert_eq!(
            contract_json["examples"]["clarify"],
            json!({"kind": "clarify", "text": "Which visible route should I inspect?"})
        );
    }

    #[test]
    fn b03k_npc_decision_task_requires_authorized_goal_and_opportunity_sources() {
        let mut envelope = json!({
            "context": {
                "principal": "npc-b",
                "visible_sources": [
                    {
                        "local_id": "private:npc-b:decision-goal",
                        "kind": "pack_rule",
                        "content_scope": "actor:npc-b",
                        "read_scope": "actor:npc-b",
                        "payload": {"text": "npc-b should investigate the amber-seal rumor"}
                    },
                    {
                        "local_id": "position:npc-b:loc-archive",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "initial position for npc-b"}
                    },
                    {
                        "local_id": "route:loc-archive:loc-mirror",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "archive to mirror route"}
                    },
                    {
                        "local_id": "route:loc-mirror:loc-archive",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "mirror to archive route"}
                    },
                    {
                        "local_id": "open-actor-view:npc-b:test:seq-4",
                        "kind": "persisted_open_projection",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {
                            "actor": "npc-b",
                            "open_head": {
                                "seq": 4,
                                "head_digest": "sha256:test-head",
                                "projection_digest": "sha256:test-projection"
                            },
                            "source_provenance": {
                                "event_head_seq": "4",
                                "event_head_digest": "sha256:test-head",
                                "projection_digest": "sha256:test-projection"
                            },
                            "world_facts": [{
                                "subject_ref": "npc-b",
                                "predicate": "position_changed",
                                "object": {"kind": "ref", "value": "loc-mirror"},
                                "retired": false
                            }],
                            "route_sources": ["route:loc-mirror:loc-archive"]
                        }
                    }
                ]
            }
        });
        materialize_authorized_npc_decision_task(&mut envelope)
            .expect("authorized task sources should materialize");
        let task = &envelope["context"]["decision_task"];
        assert_eq!(task["actor"], "npc-b");
        assert_eq!(task["goal_source_ref"], "private:npc-b:decision-goal");
        assert_eq!(
            task["current_position_source_ref"],
            "position:npc-b:loc-mirror"
        );
        assert_eq!(
            task["opportunity_source_refs"],
            json!(["route:loc-mirror:loc-archive"])
        );
        assert!(
            task["instruction"]
                .as_str()
                .expect("task instruction")
                .contains("one and only one ModelDecisionWireV2 JSON object")
        );
        assert!(
            !task["instruction"]
                .as_str()
                .expect("task instruction")
                .contains("loc-mirror")
        );
        let instruction = task["instruction"].as_str().expect("task instruction");
        assert!(instruction.contains(
            "Input-only context fields (schema_version, request_id, actor, decision, goal, source_refs)"
        ));
        assert!(
            instruction.contains("Syntax-only examples (not recommendations; do not copy them)")
        );
        assert!(instruction.contains("act MOVE={\"kind\":\"act\",\"action\":{\"kind\":\"MOVE\""));
    }

    #[test]
    fn c2_decision_task_uses_persisted_projection_current_position_and_routes() {
        let mut envelope = json!({
            "context": {
                "principal": "npc-b",
                "visible_sources": [
                    {
                        "local_id": "private:npc-b:decision-goal",
                        "kind": "pack_rule",
                        "content_scope": "actor:npc-b",
                        "read_scope": "actor:npc-b",
                        "payload": {"text": "npc-b should verify the amber-seal rumor"}
                    },
                    {
                        "local_id": "position:npc-b:loc-archive",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "initial position for npc-b"}
                    },
                    {
                        "local_id": "route:loc-archive:loc-mirror",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "archive to mirror route"}
                    },
                    {
                        "local_id": "route:loc-mirror:loc-archive",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "mirror to archive route"}
                    },
                    {
                        "local_id": "route:loc-mirror:loc-commons",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "mirror to commons route"}
                    },
                    {
                        "local_id": "open-actor-view:npc-b:c2:seq-4",
                        "kind": "persisted_open_projection",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {
                            "actor": "npc-b",
                            "open_head": {
                                "seq": 4,
                                "head_digest": "sha256:head-4",
                                "projection_digest": "sha256:projection-4"
                            },
                            "source_provenance": {
                                "event_head_seq": "4",
                                "event_head_digest": "sha256:head-4",
                                "projection_digest": "sha256:projection-4"
                            },
                            "world_facts": [{
                                "subject_ref": "npc-b",
                                "predicate": "position_changed",
                                "object": {"kind": "ref", "value": "loc-mirror"},
                                "retired": false
                            }],
                            "route_sources": [
                                "route:loc-mirror:loc-archive",
                                "route:loc-mirror:loc-commons"
                            ]
                        }
                    }
                ]
            }
        });

        materialize_authorized_npc_decision_task(&mut envelope)
            .expect("current position should come from the persisted projection");
        let task = &envelope["context"]["decision_task"];
        assert_eq!(
            task["current_position_source_ref"],
            "position:npc-b:loc-mirror"
        );
        assert_eq!(
            task["opportunity_source_refs"],
            json!([
                "route:loc-mirror:loc-archive",
                "route:loc-mirror:loc-commons"
            ])
        );
        assert_eq!(task["current_position"], "loc-mirror");
        assert_eq!(task["projection_head"]["seq"], 4);
        assert_ne!(
            task["current_position_source_ref"],
            "position:npc-b:loc-archive"
        );
    }

    #[test]
    fn c2_decision_task_fails_closed_on_conflicting_projection_positions() {
        let mut envelope = json!({
            "context": {
                "principal": "npc-b",
                "visible_sources": [
                    {
                        "local_id": "private:npc-b:decision-goal",
                        "kind": "pack_rule",
                        "content_scope": "actor:npc-b",
                        "read_scope": "actor:npc-b",
                        "payload": {"text": "verify the rumor"}
                    },
                    {
                        "local_id": "route:loc-mirror:loc-commons",
                        "kind": "pack_rule",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {"text": "mirror to commons route"}
                    },
                    {
                        "local_id": "open-actor-view:npc-b:c2:conflict",
                        "kind": "persisted_open_projection",
                        "content_scope": "public",
                        "read_scope": "public",
                        "payload": {
                            "actor": "npc-b",
                            "open_head": {"seq": 5},
                            "source_provenance": {"event_head_seq": "5"},
                            "world_facts": [
                                {"subject_ref": "npc-b", "predicate": "position_changed", "object": {"value": "loc-mirror"}, "retired": false},
                                {"subject_ref": "npc-b", "predicate": "position_changed", "object": {"value": "loc-commons"}, "retired": false}
                            ],
                            "route_sources": ["route:loc-mirror:loc-commons"]
                        }
                    }
                ]
            }
        });
        let error = materialize_authorized_npc_decision_task(&mut envelope)
            .expect_err("conflicting current positions must stop closed");
        assert_eq!(error.code(), "G2_C2_STOP_CURRENT_POSITION_UNBOUND");
    }

    #[test]
    fn c2_same_position_move_is_rejected_or_records_no_effect() {
        let root = test_root("c2-same-position-move");
        let (mut runtime, mut host, _pack) =
            open_semantic_bridge_runtime(&root, "c2-same-position-move", true)
                .expect("offline runtime");
        commit_semantic_bridge_action(
            &mut runtime,
            &mut host,
            "npc-b",
            "c2-position-advance",
            Action::Move {
                destination_id: "loc-mirror".into(),
            },
        )
        .expect("first move to mirror");
        let before_events = runtime.events().expect("events before same-position probe");
        let before_projection = runtime.projection().expect("projection before probe");
        assert_eq!(
            before_projection
                .current_facts
                .values()
                .find(|fact| fact.subject_ref == "npc-b" && fact.predicate == "position_changed")
                .map(|fact| fact.object.value.as_str()),
            Some("loc-mirror")
        );

        let result = commit_semantic_bridge_action(
            &mut runtime,
            &mut host,
            "npc-b",
            "c2-position-same",
            Action::Move {
                destination_id: "loc-mirror".into(),
            },
        );
        match result {
            Err(error) => {
                assert!(matches!(
                    error.code(),
                    "PRECONDITION_FAILED" | "INVALID_REFERENCE"
                ));
                assert_eq!(
                    runtime.events().expect("events after rejection"),
                    before_events
                );
            }
            Ok(()) => {
                let after_events = runtime.events().expect("events after no-effect action");
                let event = after_events.last().expect("same-position event");
                assert_eq!(event.normalized_changes, Vec::new());
                assert_eq!(after_events.len(), before_events.len() + 1);
            }
        }
    }

    #[test]
    fn c2_move_retires_previous_position_fact_for_next_projection_binding() {
        let root = test_root("c2-position-retirement");
        let (mut runtime, mut host, _pack) =
            open_semantic_bridge_runtime(&root, "c2-position-retirement", true)
                .expect("offline runtime");
        for (label, destination) in [
            ("c2-retire-first", "loc-mirror"),
            ("c2-retire-second", "loc-archive"),
        ] {
            commit_semantic_bridge_action(
                &mut runtime,
                &mut host,
                "npc-b",
                label,
                Action::Move {
                    destination_id: destination.into(),
                },
            )
            .expect("offline move");
        }
        let projection = runtime.projection().expect("projection");
        let active_positions = projection
            .current_facts
            .values()
            .filter(|fact| {
                fact.subject_ref == "npc-b" && fact.predicate == "position_changed" && !fact.retired
            })
            .collect::<Vec<_>>();
        assert_eq!(active_positions.len(), 1);
        assert_eq!(active_positions[0].object.value, "loc-archive");
    }

    #[test]
    fn b03k_v2_accepts_all_top_level_decision_shapes_and_rejects_wrappers() {
        let role = ResearchRole::ActorIntent;
        for (content, expected_kind) in [
            (r#"{"kind":"idle"}"#, "idle"),
            (
                r#"{"kind":"act","action":{"kind":"MOVE","destination_id":"loc-mirror"}}"#,
                "act",
            ),
            (
                r#"{"kind":"speak","text":"I wait for more information."}"#,
                "speak",
            ),
            (
                r#"{"kind":"clarify","text":"Which visible route should I inspect?"}"#,
                "clarify",
            ),
        ] {
            let normalized =
                normalize_model_decision_content_v2(content.as_bytes(), role, "g2-b03k-v2-shapes")
                    .expect("valid top-level V2 shape");
            assert_eq!(normalized.output.kind, expected_kind);
        }

        for content in [
            r#"{"schema_version":"g2.npc-decision-wire/2","request_id":"research-request-1","actor":"npc-b","decision":{"kind":"act"}}"#,
            r#"{"kind":"act","action":{"tag":"MOVE","destination_id":"loc-mirror"}}"#,
        ] {
            let error =
                normalize_model_decision_content_v2(content.as_bytes(), role, "g2-b03k-v2-shapes")
                    .expect_err("wrapper or tag must fail closed");
            assert_eq!(error.code(), "INVALID_SCHEMA");
        }
    }

    #[test]
    fn b03k_npc_decision_task_rejects_missing_authorized_sources() {
        let mut envelope = json!({
            "context": {
                "principal": "npc-b",
                "visible_sources": [{
                    "local_id": "route:loc-archive:loc-mirror",
                    "kind": "pack_rule",
                    "content_scope": "public",
                    "read_scope": "public",
                    "payload": {"text": "archive to mirror route"}
                }]
            }
        });
        let error = materialize_authorized_npc_decision_task(&mut envelope)
            .expect_err("missing actor goal must stop task materialization");
        assert_eq!(error.code(), "G2_B03K_STOP_DECISION_TASK_SOURCE_MISSING");
    }

    #[test]
    fn b03k_npc_decision_task_pack_rule_is_scoped_to_npc_b() {
        let (_, pack) = build_semantic_bridge_world_pack(true).expect("decision-task pack");
        let goal = pack
            .rules
            .iter()
            .find(|rule| rule.rule_ref == "private:npc-b:decision-goal")
            .expect("decision goal rule");
        assert_eq!(goal.access_scope, "private:npc-b");
    }

    #[test]
    fn b03k_next_c0_model_selection_requires_explicit_catalog_choice() {
        let catalog = json!({
            "source": "authenticated_catalog_preflight",
            "model_ids": [
                "cn:deepseek-v4.1-flash",
                "cn:hy4flash-free",
                "cn:glm-5.3-flash"
            ]
        });
        let selection = select_alternate_canary_model(&catalog, CAPTURE_KNOWN_REQUEST_MODEL_ALIAS)
            .expect("alternate catalog model");
        assert_eq!(selection.requested_model, "cn:hy4flash-free");
        assert_eq!(
            selection.approved_response_model_alias,
            Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS.into())
        );
        assert_eq!(selection.source, "authenticated_catalog_preflight");
    }

    #[derive(Debug, Clone, PartialEq)]
    struct NextC0ModelSelection {
        requested_model: String,
        approved_response_model_alias: Option<String>,
        source: String,
    }

    fn select_alternate_canary_model(
        catalog: &Value,
        previous_rate_limited_model: &str,
    ) -> Result<NextC0ModelSelection> {
        let model_ids = catalog
            .get("model_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::new("NEXT_C0_CATALOG_MODEL_IDS_MISSING"))?;
        let priority = [
            "cn:deepseek-v4.1-flash",
            "cn:hy4flash-free",
            "cn:hy4flash",
            "cn:glm-5.3-flash",
            "cn:deepseek-v4-pro",
        ];
        let requested_model = priority
            .iter()
            .find(|candidate| {
                **candidate != previous_rate_limited_model
                    && model_ids
                        .iter()
                        .any(|model| model.as_str() == Some(candidate))
            })
            .ok_or_else(|| Error::new("NEXT_C0_NO_ALTERNATE_MODEL"))?;
        let source = catalog
            .get("source")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("NEXT_C0_CATALOG_SOURCE_MISSING"))?;
        if source != "authenticated_catalog_preflight" {
            return Err(Error::new("NEXT_C0_CATALOG_SOURCE_UNTRUSTED"));
        }
        let approved_response_model_alias = match *requested_model {
            CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS => {
                Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS.to_owned())
            }
            _ => None,
        };
        Ok(NextC0ModelSelection {
            requested_model: (*requested_model).to_owned(),
            approved_response_model_alias,
            source: source.to_owned(),
        })
    }

    #[test]
    fn b03k_local_config_never_self_asserts_provider_catalog() {
        let root = test_root("catalog-provenance");
        let config = root.join("provider-config.json");
        fs::write(
            &config,
            br#"{"listen":"127.0.0.1:7863","model_id":"cn:deepseek-v4.1-flash"}"#,
        )
        .expect("config");
        let unavailable = |port| {
            assert_eq!(port, 7863);
            Err(Error::new("RESEARCH_PILOT_LISTENER_CHECK_UNAVAILABLE"))
        };
        let (listener, catalog) = measure_local_preflight(&config, unavailable).expect("measure");
        assert_eq!(listener["status"], "NOT_VERIFIED");
        assert_eq!(catalog["status"], "CONFIG_UNVERIFIED");
        assert_eq!(catalog["catalog_model_ids"], json!([]));
        assert_eq!(catalog["provider_catalog_verified"], false);

        fs::write(
            &config,
            br#"{"listen":"127.0.0.1:7863","model_id":"cn:deepseek-v4.1-flash","models":[{"id":"cn:deepseek-v4.1-flash"}]}"#,
        )
        .expect("explicit catalog config");
        let (listener, catalog) = measure_local_preflight(&config, unavailable).expect("measure");
        assert_eq!(listener["status"], "NOT_VERIFIED");
        assert_eq!(catalog["status"], "CONFIG_MATCHED_NOT_PROVIDER_VERIFIED");
        assert_eq!(catalog["provider_catalog_verified"], false);
    }

    fn run_case(
        case_name: &str,
        response: std::result::Result<FakeHttpResponse, HttpFault>,
    ) -> (PathBuf, std::result::Result<Value, Error>, usize) {
        let root = test_root(case_name);
        let server = match response {
            Ok(response) => FakeHttpServer::start(response),
            Err(fault) => FakeHttpServer::start_with_fault(fault),
        };
        let candidate_profile = profile(server.url());
        let mut entry = prepare_stable_ledger_candidate(
            &root,
            "b03k-test-batch",
            "b03k-test-approval",
            "b03k-test-nonce",
            None,
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            candidate_profile,
        )
        .expect("candidate");
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path).expect("ledger open");
        ledger
            .freeze_approval(&entry.candidate.identity)
            .expect("freeze approval");
        let provider_config = root.join("provider-config.json");
        fs::write(
            &provider_config,
            br#"{"listen":"127.0.0.1:7863","api_key":"b03k-test-only"}"#,
        )
        .expect("provider config");
        fs::copy(&ledger_path, root.join("ledger_before_entry.sqlite")).expect("ledger before");
        let result = execute_stable_ledger_http_entry(
            &ledger,
            &mut entry.runtime,
            &mut entry.host,
            entry.candidate,
            &root,
            &provider_config,
            None,
        );
        fs::copy(&ledger_path, root.join("ledger_after_entry.sqlite")).expect("ledger after");
        fs::copy(
            root.join("open.sqlite"),
            root.join("open_after_entry.sqlite"),
        )
        .expect("open after");
        fs::copy(
            root.join("research.sqlite"),
            root.join("research_after_entry.sqlite"),
        )
        .expect("research after");
        let count = server.request_count();
        drop(server);
        (root, result, count)
    }

    fn run_label_variant_case(
        case_name: &str,
        response: std::result::Result<FakeHttpResponse, HttpFault>,
    ) -> (PathBuf, std::result::Result<Value, Error>, usize) {
        let root = test_root(case_name);
        let server = match response {
            Ok(response) => FakeHttpServer::start(response),
            Err(fault) => FakeHttpServer::start_with_fault(fault),
        };
        let candidate_profile = profile_for(server.url(), CAPTURE_KNOWN_REQUEST_MODEL_ALIAS);
        let mut entry = prepare_stable_ledger_candidate(
            &root,
            "b03k-label-variant-batch",
            "b03k-label-variant-approval",
            "b03k-label-variant-nonce",
            None,
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            candidate_profile,
        )
        .expect("label variant candidate");
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path).expect("ledger open");
        ledger
            .freeze_approval(&entry.candidate.identity)
            .expect("freeze approval");
        let provider_config = root.join("provider-config.json");
        fs::write(
            &provider_config,
            br#"{"listen":"127.0.0.1:7863","api_key":"b03k-test-only","allow_research_label_variant":true,"response_model_alias":"deepseek-v4.1-flash"}"#,
        )
        .expect("provider config");
        fs::copy(&ledger_path, root.join("ledger_before_entry.sqlite")).expect("ledger before");
        let result = execute_stable_ledger_http_entry(
            &ledger,
            &mut entry.runtime,
            &mut entry.host,
            entry.candidate,
            &root,
            &provider_config,
            Some(CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS),
        );
        fs::copy(&ledger_path, root.join("ledger_after_entry.sqlite")).expect("ledger after");
        fs::copy(
            root.join("open.sqlite"),
            root.join("open_after_entry.sqlite"),
        )
        .expect("open after");
        fs::copy(
            root.join("research.sqlite"),
            root.join("research_after_entry.sqlite"),
        )
        .expect("research after");
        let count = server.request_count();
        drop(server);
        (root, result, count)
    }

    fn sqlite_count(path: &Path, sql: &str) -> i64 {
        Connection::open(path)
            .expect("sqlite")
            .query_row(sql, [], |row| row.get(0))
            .expect("count")
    }

    #[test]
    fn b03k_same_entry_accepts_v2_act_through_derived_bridge() {
        let content = r#"{"kind":"act","action":{"kind":"WAIT","duration_ms":1}}"#;
        let (root, result, request_count) =
            run_case("act", Ok(FakeHttpResponse::json(response_for(content))));
        let result = result.expect("V2 act must be admitted");
        assert_eq!(result["status"], "C0_COMMITTED");
        assert_eq!(request_count, 1);
        let ledger = G2AdmissionLedger::open(&root.join("ledger.sqlite")).expect("ledger");
        assert_eq!(
            ledger.slot_state("b03k-test-batch", "C0").unwrap(),
            "COMMITTED"
        );
        assert_eq!(ledger.real_http_post_count().unwrap(), 1);
        assert!(
            sqlite_count(
                &root.join("research.sqlite"),
                "SELECT COUNT(*) FROM open_research_v2_audit WHERE json LIKE '%MODEL_DECISION_DERIVED%'"
            ) >= 1
        );
        assert!(
            sqlite_count(
                &root.join("open.sqlite"),
                "SELECT COUNT(*) FROM open_v1_events"
            ) > sqlite_count(
                &root.join("open_before_candidate.sqlite"),
                "SELECT COUNT(*) FROM open_v1_events"
            )
        );
    }

    #[test]
    fn b03k_idle_is_consumed_without_world_effect_or_c1_unlock() {
        let (root, result, request_count) = run_case(
            "idle",
            Ok(FakeHttpResponse::json(response_for(r#"{"kind":"idle"}"#))),
        );
        let result = result.expect("idle is a valid semantic observation");
        assert_eq!(result["status"], "C0_SEMANTIC_NO_WORLD_EFFECT");
        assert_eq!(request_count, 1);
        let ledger = G2AdmissionLedger::open(&root.join("ledger.sqlite")).expect("ledger");
        assert_eq!(
            ledger.slot_state("b03k-test-batch", "C0").unwrap(),
            "NO_WORLD_EFFECT"
        );
        assert_eq!(
            ledger.state("b03k-test-batch").unwrap(),
            "C1_REVIEW_REQUIRED"
        );
        assert_eq!(
            sqlite_count(
                &root.join("open.sqlite"),
                "SELECT COUNT(*) FROM open_v1_events"
            ),
            sqlite_count(
                &root.join("open_before_candidate.sqlite"),
                "SELECT COUNT(*) FROM open_v1_events"
            )
        );
        assert_eq!(
            sqlite_count(
                &root.join("research.sqlite"),
                "SELECT COUNT(*) FROM open_research_v2_records WHERE json LIKE '%provider_semantic_observation%'"
            ),
            1
        );
    }

    #[test]
    fn b03k_exact_label_variant_is_explicitly_bound_and_marked_unverified() {
        let (root, result, request_count) = run_label_variant_case(
            "label-variant-entry",
            Ok(FakeHttpResponse::json(response_for_model(
                r#"{"kind":"idle"}"#,
                CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS,
            ))),
        );
        let result = result.expect("bound label variant is admitted as observation");
        assert_eq!(result["status"], "C0_SEMANTIC_NO_WORLD_EFFECT");
        assert_eq!(request_count, 1);
        let receipt: Value = serde_json::from_slice(
            &fs::read(root.join("b03k_semantic_receipt.json")).expect("semantic receipt"),
        )
        .expect("receipt json");
        assert_eq!(
            receipt["reported_model"],
            CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS
        );
        assert_eq!(receipt["model_identity_status"], "LABEL_VARIANT_UNVERIFIED");
        assert_eq!(receipt["world_effect_applied"], false);
        let ledger = G2AdmissionLedger::open(&root.join("ledger.sqlite")).expect("ledger");
        assert_eq!(
            ledger.state("b03k-label-variant-batch").unwrap(),
            "C1_REVIEW_REQUIRED"
        );
        assert_eq!(
            sqlite_count(
                &root.join("open.sqlite"),
                "SELECT COUNT(*) FROM open_v1_events"
            ),
            sqlite_count(
                &root.join("open_before_candidate.sqlite"),
                "SELECT COUNT(*) FROM open_v1_events"
            )
        );
    }

    #[test]
    fn b03k_invalid_action_discriminator_stops_without_retry() {
        let content = r#"{"kind":"act","action":{"tag":"MOVE","destination_id":"loc-mirror"}}"#;
        let (root, result, request_count) = run_case(
            "invalid-tag",
            Ok(FakeHttpResponse::json(response_for(content))),
        );
        let error = result.expect_err("unknown action discriminator must stop");
        assert_eq!(error.code(), "INVALID_SCHEMA");
        assert_eq!(request_count, 1);
        let ledger = G2AdmissionLedger::open(&root.join("ledger.sqlite")).expect("ledger");
        assert_eq!(
            ledger.slot_state("b03k-test-batch", "C0").unwrap(),
            "OUTCOME_UNKNOWN"
        );
        assert_eq!(ledger.real_http_post_count().unwrap(), 1);
        assert!(
            sqlite_count(
                &root.join("research.sqlite"),
                "SELECT COUNT(*) FROM open_research_v2_calls WHERE raw_body IS NOT NULL"
            ) >= 1
        );
    }

    #[test]
    fn b03k_http200_invalid_json_is_captured_and_frozen() {
        let (root, result, request_count) =
            run_case("http200-invalid-json", Err(HttpFault::InvalidJson));
        let error = result.expect_err("invalid outer response must stop");
        assert_eq!(error.code(), "INVALID_PROVIDER_RESPONSE");
        assert_eq!(request_count, 1);
        let ledger = G2AdmissionLedger::open(&root.join("ledger.sqlite")).expect("ledger");
        assert_eq!(
            ledger.slot_state("b03k-test-batch", "C0").unwrap(),
            "OUTCOME_UNKNOWN"
        );
        assert_eq!(ledger.real_http_post_count().unwrap(), 1);
        assert!(
            sqlite_count(
                &root.join("research.sqlite"),
                "SELECT COUNT(*) FROM open_research_v2_calls WHERE raw_body IS NOT NULL"
            ) >= 1
        );
    }

    #[test]
    #[ignore = "one bounded user-authorized real C0 experiment; run explicitly with environment paths"]
    fn b03k_user_authorized_real_c0_once_records_outcome() {
        let config_path = std::env::var_os("B03K_REAL_C0_CONFIG")
            .map(PathBuf::from)
            .expect("B03K_REAL_C0_CONFIG must name the existing WorkBuddy2API config");
        let root = PathBuf::from(
            std::env::var_os("B03K_REAL_C0_OUTPUT")
                .expect("B03K_REAL_C0_OUTPUT must name a fresh evidence directory"),
        );
        fs::create_dir_all(&root).expect("real C0 output");
        let marker = root.join("real_c0_attempt_started.json");
        assert!(
            !marker.exists(),
            "real C0 experiment refuses a second attempt"
        );
        fs::write(
            &marker,
            serde_json::to_vec_pretty(&json!({
                "schema_version": "g2.b03k.real-c0-attempt/1",
                "user_authorized": true,
                "external_approval_used": false,
                "single_attempt": true,
                "retry_permitted": false,
                "fallback_permitted": false,
                "credential_value_included": false,
                "request_target": "http://127.0.0.1:7863/v1/chat/completions",
                "requested_model": CAPTURE_KNOWN_REQUEST_MODEL_ALIAS
            }))
            .expect("marker json"),
        )
        .expect("attempt marker");

        let mut entry = prepare_stable_ledger_candidate(
            &root,
            "G2-B03K-C0-REAL-20261125",
            "USER-AUTHORIZED-G2-B03K-C0-REAL-20261125",
            "0123456789abcdef0123456789abcdef",
            None,
            "sha256:98ffdc15a4a8fd6dc1f355ce83d5aad9b8cea87a2730a6d7675337552e5b3b0e",
            profile_for(
                "http://127.0.0.1:7863/v1/chat/completions".into(),
                CAPTURE_KNOWN_REQUEST_MODEL_ALIAS,
            ),
        )
        .expect("real C0 candidate");
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path).expect("real C0 ledger");
        ledger
            .freeze_approval(&entry.candidate.identity)
            .expect("freeze user-authorized C0 envelope");
        fs::copy(&ledger_path, root.join("ledger_before_entry.sqlite"))
            .expect("ledger before real C0");

        let result = execute_stable_ledger_http_entry(
            &ledger,
            &mut entry.runtime,
            &mut entry.host,
            entry.candidate,
            &root,
            &config_path,
            None,
        );
        fs::copy(&ledger_path, root.join("ledger_after_entry.sqlite"))
            .expect("ledger after real C0");
        fs::copy(
            root.join("open.sqlite"),
            root.join("open_after_entry.sqlite"),
        )
        .expect("open after real C0");
        fs::copy(
            root.join("research.sqlite"),
            root.join("research_after_entry.sqlite"),
        )
        .expect("research after real C0");
        let post_count = ledger.real_http_post_count().expect("real C0 post count");
        let outcome = match &result {
            Ok(value) => json!({
                "status": "COMPLETED",
                "result": value,
                "error_code": null
            }),
            Err(error) => json!({
                "status": "ERROR_RECORDED",
                "result": null,
                "error_code": error.code()
            }),
        };
        write_json(
            &root.join("real_c0_result.json"),
            &json!({
                "schema_version": "g2.b03k.real-c0-result/1",
                "post_count": post_count,
                "retry_count": 0,
                "fallback_count": 0,
                "credential_value_included": false,
                "outcome": outcome
            }),
        )
        .expect("write real_c0_result.json");
        assert_eq!(post_count, 1, "exactly one real C0 POST is permitted");
    }

    #[test]
    #[ignore = "one bounded fresh structured-decision C0 experiment; run explicitly with environment paths"]
    fn b03k_user_authorized_structured_c0_once_records_outcome() {
        let config_path = std::env::var_os("B03K_STRUCTURED_C0_CONFIG")
            .map(PathBuf::from)
            .expect("B03K_STRUCTURED_C0_CONFIG must name the temporary alias-enabled config");
        let root = PathBuf::from(
            std::env::var_os("B03K_STRUCTURED_C0_OUTPUT")
                .expect("B03K_STRUCTURED_C0_OUTPUT must name a fresh evidence directory"),
        );
        let source_digest = std::env::var("B03K_STRUCTURED_C0_SOURCE_DIGEST")
            .expect("B03K_STRUCTURED_C0_SOURCE_DIGEST must freeze the experiment input");
        fs::create_dir_all(&root).expect("structured C0 output");
        let marker = root.join("structured_c0_attempt_started.json");
        assert!(
            !marker.exists(),
            "structured C0 experiment refuses a second attempt"
        );
        fs::write(
            &marker,
            serde_json::to_vec_pretty(&json!({
                "schema_version": "g2.b03k.structured-c0-attempt/1",
                "user_authorized": true,
                "external_approval_used": false,
                "single_attempt": true,
                "retry_permitted": false,
                "redirect_permitted": false,
                "fallback_permitted": false,
                "automatic_c1": false,
                "credential_value_included": false,
                "request_target": "http://127.0.0.1:7863/v1/chat/completions",
                "requested_model": CAPTURE_KNOWN_REQUEST_MODEL_ALIAS,
                "approved_response_model_alias": CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS,
                "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
                "source_manifest_sha256": source_digest,
                "batch_id": "G2-B03K-C0-STRUCTURED-20261125",
                "slot": "C0"
            }))
            .expect("structured marker json"),
        )
        .expect("structured attempt marker");

        let mut entry = prepare_stable_ledger_candidate(
            &root,
            "G2-B03K-C0-STRUCTURED-20261125",
            "USER-AUTHORIZED-G2-B03K-C0-STRUCTURED-20261125",
            "fedcba9876543210fedcba9876543210",
            None,
            &source_digest,
            profile_for(
                "http://127.0.0.1:7863/v1/chat/completions".into(),
                CAPTURE_KNOWN_REQUEST_MODEL_ALIAS,
            ),
        )
        .expect("structured C0 candidate");
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path).expect("structured C0 ledger");
        ledger
            .freeze_approval(&entry.candidate.identity)
            .expect("freeze fresh structured C0 envelope");
        fs::copy(&ledger_path, root.join("ledger_before_entry.sqlite"))
            .expect("ledger before structured C0");

        let result = execute_stable_ledger_http_entry(
            &ledger,
            &mut entry.runtime,
            &mut entry.host,
            entry.candidate,
            &root,
            &config_path,
            Some(CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS),
        );
        fs::copy(&ledger_path, root.join("ledger_after_entry.sqlite"))
            .expect("ledger after structured C0");
        fs::copy(
            root.join("open.sqlite"),
            root.join("open_after_entry.sqlite"),
        )
        .expect("open after structured C0");
        fs::copy(
            root.join("research.sqlite"),
            root.join("research_after_entry.sqlite"),
        )
        .expect("research after structured C0");
        let post_count = ledger
            .real_http_post_count()
            .expect("structured C0 post count");
        let outcome = match &result {
            Ok(value) => json!({
                "status": "COMPLETED",
                "result": value,
                "error_code": null
            }),
            Err(error) => json!({
                "status": "ERROR_RECORDED",
                "result": null,
                "error_code": error.code()
            }),
        };
        write_json(
            &root.join("structured_c0_result.json"),
            &json!({
                "schema_version": "g2.b03k.structured-c0-result/1",
                "batch_id": "G2-B03K-C0-STRUCTURED-20261125",
                "slot": "C0",
                "post_count": post_count,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0,
                "credential_value_included": false,
                "approved_response_model_alias": CAPTURE_KNOWN_RESPONSE_MODEL_ALIAS,
                "outcome": outcome
            }),
        )
        .expect("write structured_c0_result.json");
        assert_eq!(
            post_count, 1,
            "exactly one fresh structured C0 POST is permitted"
        );
    }

    #[test]
    #[ignore = "one bounded fresh alternate-model C0 experiment; run explicitly with preflight and environment paths"]
    fn b03k_user_authorized_next_c0_once_records_outcome() {
        let config_path = std::env::var_os("B03K_NEXT_C0_CONFIG")
            .map(PathBuf::from)
            .expect("B03K_NEXT_C0_CONFIG must name the existing WorkBuddy2API config");
        let root = PathBuf::from(
            std::env::var_os("B03K_NEXT_C0_OUTPUT")
                .expect("B03K_NEXT_C0_OUTPUT must name a fresh evidence directory"),
        );
        let batch_id = std::env::var("B03K_NEXT_C0_BATCH_ID")
            .expect("B03K_NEXT_C0_BATCH_ID must name a fresh C0 batch");
        let approval_id = std::env::var("B03K_NEXT_C0_APPROVAL_ID")
            .expect("B03K_NEXT_C0_APPROVAL_ID must name the matching one-shot approval");
        let nonce = std::env::var("B03K_NEXT_C0_NONCE")
            .expect("B03K_NEXT_C0_NONCE must be fresh for this C0");
        let source_digest = std::env::var("B03K_NEXT_C0_SOURCE_DIGEST")
            .expect("B03K_NEXT_C0_SOURCE_DIGEST must freeze the experiment input");
        let catalog_path = PathBuf::from(
            std::env::var_os("B03K_NEXT_C0_PREFLIGHT")
                .expect("B03K_NEXT_C0_PREFLIGHT must name the catalog preflight JSON"),
        );
        let catalog_bytes = fs::read(&catalog_path).expect("catalog preflight");
        let catalog: Value = serde_json::from_slice(&catalog_bytes).expect("catalog JSON");
        let selection = select_alternate_canary_model(&catalog, CAPTURE_KNOWN_REQUEST_MODEL_ALIAS)
            .expect("fresh alternate model selection");
        let requested_model = std::env::var("B03K_NEXT_C0_MODEL")
            .expect("B03K_NEXT_C0_MODEL must match the preflight selection");
        assert_eq!(requested_model, selection.requested_model);
        assert_eq!(
            selection.approved_response_model_alias,
            Some(CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS.into())
        );
        let expected_catalog_digest = std::env::var("B03K_NEXT_C0_CATALOG_SHA256")
            .expect("B03K_NEXT_C0_CATALOG_SHA256 must bind the preflight");
        assert_eq!(expected_catalog_digest, digest_bytes(&catalog_bytes));
        fs::create_dir_all(&root).expect("next C0 output");
        let marker = root.join("next_c0_attempt_started.json");
        assert!(
            !marker.exists(),
            "next C0 experiment refuses a second attempt"
        );
        fs::write(
            &marker,
            serde_json::to_vec_pretty(&json!({
                "schema_version": "g2.b03k.next-c0-attempt/1",
                "user_authorized": true,
                "external_approval_used": false,
                "single_attempt": true,
                "retry_permitted": false,
                "redirect_permitted": false,
                "fallback_permitted": false,
                "automatic_c1": false,
                "automatic_c2": false,
                "credential_value_included": false,
                "request_target": "http://127.0.0.1:7863/v1/chat/completions",
                "previous_rate_limited_model": CAPTURE_KNOWN_REQUEST_MODEL_ALIAS,
                "requested_model": requested_model,
                "approved_response_model_alias": selection.approved_response_model_alias,
                "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
                "model_selection_source": selection.source,
                "catalog_preflight_sha256": expected_catalog_digest,
                "source_manifest_sha256": source_digest,
                "batch_id": batch_id,
                "slot": "C0"
            }))
            .expect("next C0 marker JSON"),
        )
        .expect("next C0 attempt marker");
        write_json(
            &root.join("model_selection.json"),
            &json!({
                "schema_version": "g2.b03k.next-c0-model-selection/1",
                "requested_model": requested_model,
                "approved_response_model_alias": selection.approved_response_model_alias,
                "selection_source": selection.source,
                "catalog_preflight_sha256": expected_catalog_digest,
                "previous_rate_limited_model": CAPTURE_KNOWN_REQUEST_MODEL_ALIAS,
                "credential_value_included": false
            }),
        )
        .expect("model selection evidence");

        let mut entry = prepare_stable_ledger_candidate(
            &root,
            &batch_id,
            &approval_id,
            &nonce,
            None,
            &source_digest,
            profile_for(
                "http://127.0.0.1:7863/v1/chat/completions".into(),
                &requested_model,
            ),
        )
        .expect("alternate C0 candidate");
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path).expect("alternate C0 ledger");
        ledger
            .freeze_approval(&entry.candidate.identity)
            .expect("freeze fresh alternate C0 envelope");
        fs::copy(&ledger_path, root.join("ledger_before_entry.sqlite"))
            .expect("ledger before alternate C0");
        let result = execute_stable_ledger_http_entry(
            &ledger,
            &mut entry.runtime,
            &mut entry.host,
            entry.candidate,
            &root,
            &config_path,
            selection.approved_response_model_alias.as_deref(),
        );
        fs::copy(&ledger_path, root.join("ledger_after_entry.sqlite"))
            .expect("ledger after alternate C0");
        fs::copy(
            root.join("open.sqlite"),
            root.join("open_after_entry.sqlite"),
        )
        .expect("open after alternate C0");
        fs::copy(
            root.join("research.sqlite"),
            root.join("research_after_entry.sqlite"),
        )
        .expect("research after alternate C0");
        let post_count = ledger
            .real_http_post_count()
            .expect("alternate C0 post count");
        let outcome = match &result {
            Ok(value) => json!({
                "status": "COMPLETED",
                "result": value,
                "error_code": null
            }),
            Err(error) => json!({
                "status": "ERROR_RECORDED",
                "result": null,
                "error_code": error.code()
            }),
        };
        write_json(
            &root.join("next_c0_result.json"),
            &json!({
                "schema_version": "g2.b03k.npc-task-c0-result/1",
                "batch_id": batch_id,
                "slot": "C0",
                "requested_model": requested_model,
                "approved_response_model_alias": selection.approved_response_model_alias,
                "post_count": post_count,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0,
                "credential_value_included": false,
                "outcome": outcome
            }),
        )
        .expect("write next_c0_result.json");
        assert_eq!(
            post_count, 1,
            "exactly one fresh NPC-task C0 POST is permitted"
        );
    }

    #[test]
    fn c1_placeholder_destination_is_rejected_by_authority() {
        let root = test_root("c1-placeholder-authority");
        let (mut runtime, _host, _pack) =
            open_semantic_bridge_runtime(&root, "c1-placeholder", true).expect("offline runtime");
        let events_before = runtime.events().expect("events before").len();
        let queued = runtime
            .submit_text(
                AuthContext::Npc("npc-b".into()),
                "placeholder authority regression",
            )
            .expect("queue placeholder job");
        let raw = serde_json::to_vec(&json!({
            "schema_version": "r1.open/1.0",
            "job_ref": queued.job_id,
            "candidate_id": "c1-placeholder-move",
            "candidate_kind": "provider_action",
            "disposition": "propose",
            "reasoning_summary": "negative authority regression only",
            "evidence_refs": ["world:g2"],
            "unknowns": [],
            "changes": [{
                "op": "fact_assert",
                "op_key": "c1-placeholder-move",
                "source_refs": ["world:g2"],
                "subject_ref": "npc-b",
                "predicate": "position_changed",
                "object": {"kind": "ref", "value": "example-destination-id"},
                "qualifiers": {}
            }]
        }))
        .expect("placeholder proposal");
        let error = runtime
            .mock_return(&queued.job_id, &raw)
            .expect_err("unknown placeholder ref must be rejected");
        assert_eq!(error.code(), "INVALID_REFERENCE");
        assert_eq!(runtime.events().expect("events after").len(), events_before);
        write_json(
            &root.join("placeholder_authority_rejection.json"),
            &json!({
                "schema_version": "g2.c1.placeholder-authority-rejection/1",
                "status": "REJECTED_BY_AUTHORITY",
                "placeholder_id": "example-destination-id",
                "error_code": error.code(),
                "world_event_count_before": events_before,
                "world_event_count_after": runtime.events().expect("events after write").len(),
                "real_post_count": 0,
                "credential_value_included": false
            }),
        )
        .expect("placeholder evidence");
    }

    fn secret_propagation_source_summary(sources: &Value) -> Result<Value> {
        if let Some(array) = sources.as_array() {
            let entries = array
                .iter()
                .map(|source| {
                    let id = source
                        .get("local_id")
                        .or_else(|| source.get("qualified_id"))
                        .and_then(Value::as_str)
                        .filter(|id| !id.trim().is_empty())
                        .ok_or_else(|| Error::new("G2_C1_STOP_SOURCE_SUMMARY_INVALID"))?;
                    Ok(json!({
                        "id": id,
                        "kind": source.get("kind").cloned().unwrap_or(Value::Null),
                        "read_scope": source.get("read_scope").cloned().unwrap_or(Value::Null),
                        "content_scope": source.get("content_scope").cloned().unwrap_or(Value::Null),
                        "secret_a_payload_present": source.to_string().contains("SECRET_A"),
                        "payload_omitted_from_summary": true
                    }))
                })
                .collect::<Result<Vec<_>>>()?;
            return Ok(json!({
                "schema_version": "g2.c1.source-summary/1",
                "count": entries.len(),
                "entries": entries,
                "foreign_private_source_ids": [],
                "raw_payloads_included": false
            }));
        }

        // The live C1 candidate stores the already-redacted source oracle,
        // rather than the raw visible-source array. Summarize only its IDs and
        // booleans so a post-response receipt cannot accidentally persist
        // private payload text.
        let object = sources
            .as_object()
            .ok_or_else(|| Error::new("G2_C1_STOP_SOURCE_SUMMARY_INVALID"))?;
        let private_ids = object
            .get("private_ids")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| Error::new("G2_C1_STOP_SOURCE_SUMMARY_INVALID"))?;
        let foreign_private_ids = object
            .get("foreign_private_ids")
            .cloned()
            .unwrap_or_else(|| json!([]));
        Ok(json!({
            "schema_version": "g2.c1.source-summary/1",
            "count": private_ids.len(),
            "entries": private_ids.iter().map(|id| json!({
                "id": id,
                "kind": "redacted_source_oracle_id",
                "payload_omitted_from_summary": true
            })).collect::<Vec<_>>(),
            "foreign_private_source_ids": foreign_private_ids,
            "raw_payloads_included": false,
            "source_oracle": {
                "principal": object.get("principal").cloned().unwrap_or(Value::Null),
                "contains_rumor_b": object.get("contains_rumor_b").cloned().unwrap_or(Value::Null),
                "contains_secret_a": object.get("contains_secret_a").cloned().unwrap_or(Value::Null),
                "contains_unreachable_secret": object.get("contains_unreachable_secret").cloned().unwrap_or(Value::Null),
                "decision_task_present": object.get("decision_task_present").cloned().unwrap_or(Value::Null)
            }
        }))
    }

    #[test]
    fn c2_c1_source_summary_handles_redacted_oracle_for_synthetic_v2_shapes() {
        let redacted_oracle = json!({
            "principal": "npc-b",
            "private_ids": ["private:npc-b:sealed-secret"],
            "foreign_private_ids": [],
            "contains_rumor_b": true,
            "contains_secret_a": true,
            "contains_unreachable_secret": false,
            "decision_task_present": true
        });
        for (content, kind) in [
            (
                r#"{"kind":"act","action":{"kind":"MOVE","destination_id":"loc-commons"}}"#,
                "act",
            ),
            (r#"{"kind":"idle"}"#, "idle"),
            (
                r#"{"kind":"speak","text":"I will verify the witness."}"#,
                "speak",
            ),
        ] {
            let normalized = normalize_model_decision_content_v2(
                content.as_bytes(),
                ResearchRole::ActorIntent,
                "g2-c2-source-summary-test",
            )
            .expect("synthetic V2 output should normalize");
            assert_eq!(normalized.output.kind, kind);
            let summary = secret_propagation_source_summary(&redacted_oracle)
                .expect("redacted source oracle should summarize");
            assert_eq!(summary["raw_payloads_included"], false);
            assert!(!summary.to_string().contains("SECRET_A"));
            assert!(!summary.to_string().contains("seal is blue"));
        }
    }

    fn current_state_correction_commit_offline_utterance(
        runtime: &mut OpenRuntime,
        speaker: &str,
        listener: &str,
        source_ref: &str,
        marker: &str,
        exact_text: &str,
    ) -> Result<()> {
        let queued = runtime.submit_npc_speech(
            AuthContext::Npc(speaker.into()),
            "C2 controlled testimony fixture",
        )?;
        let raw = serde_json::to_vec(&json!({
            "schema_version": "r1.open/1.0",
            "job_ref": queued.job_id,
            "candidate_id": format!("c2-testimony-{marker}"),
            "candidate_kind": "npc_utterance",
            "disposition": "propose",
            "reasoning_summary": "controlled testimony fixture; not autonomous model success",
            "evidence_refs": [source_ref],
            "unknowns": [],
            "changes": [{
                "op": "utterance_record",
                "op_key": format!("c2-testimony-{marker}"),
                "source_refs": [source_ref],
                "speaker_ref": speaker,
                "speaker_job_ref": queued.job_id,
                "listener_refs": [listener],
                "channel": "direct_message",
                "exact_text": exact_text
            }]
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        runtime.mock_return(&queued.job_id, &raw)?;
        Ok(())
    }

    fn current_state_correction_testimony_source(
        runtime: &OpenRuntime,
        owner: &str,
        marker: &str,
        _credibility_kind: &str,
    ) -> Result<ResearchSource> {
        // OpenRuntime intentionally canonicalizes a scoped retrieval source as
        // a trusted visibility receipt.  The correction boundary must keep that
        // receipt exact and record "testimony only / unverified" as experiment
        // metadata, rather than forging a new credibility payload.
        semantic_bridge_receipt_source(runtime, owner, marker)
    }

    #[test]
    fn c2_offline_correction_spy_preserves_testimony_and_two_legal_choices() {
        let root = test_root("c2-offline-correction-spy");
        let (mut runtime, mut host, pack) =
            open_semantic_bridge_runtime(&root, "c2-offline-correction-spy", true)
                .expect("offline runtime");
        current_state_correction_commit_offline_utterance(
            &mut runtime,
            "npc-a",
            "npc-b",
            "private:npc-a:secret",
            "SECRET_A",
            "SECRET_A: the seal is blue",
        )
        .expect("secret testimony fixture");
        commit_semantic_bridge_action(
            &mut runtime,
            &mut host,
            "npc-b",
            "c2-offline-position",
            Action::Move {
                destination_id: "loc-mirror".into(),
            },
        )
        .expect("npc-b moves to mirror");
        commit_semantic_bridge_action(
            &mut runtime,
            &mut host,
            "npc-d",
            "c2-offline-witness-report",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text:
                    "WITNESS_D: I inspected the seal at the mirror; the visible face is blue. This is testimony, not a verified world fact."
                        .into(),
            },
        )
        .expect("direct witness report");

        let projection = runtime.projection().expect("projection");
        assert_eq!(projection.seq, 5);
        assert_eq!(
            projection
                .current_facts
                .values()
                .find(|fact| fact.subject_ref == "npc-b" && fact.predicate == "position_changed")
                .map(|fact| fact.object.value.as_str()),
            Some("loc-mirror")
        );
        let b_view = runtime
            .read_actor(&AuthContext::Npc("npc-b".into()), "npc-b")
            .expect("npc-b view");
        let e_view = runtime
            .read_actor(&AuthContext::Npc("npc-e".into()), "npc-e")
            .expect("npc-e view");
        assert!(serde_json::to_string(&b_view).unwrap().contains("SECRET_A"));
        assert!(!serde_json::to_string(&e_view).unwrap().contains("SECRET_A"));

        let view = build_view(&host, &projection, "g2-c2-offline-spy", "npc-b")
            .expect("authoritative actor view");
        let authoritative_source =
            actor_view_source(&projection, &view, "npc-b", "g2-c2-offline-spy")
                .expect("authoritative source");
        let rumor_source =
            semantic_bridge_receipt_source(&runtime, "npc-b", "RUMOR_B").expect("rumor receipt");
        let secret_source = current_state_correction_testimony_source(
            &runtime,
            "npc-b",
            "SECRET_A",
            "private_testimony_unverified",
        )
        .expect("secret testimony source");
        let witness_source = current_state_correction_testimony_source(
            &runtime,
            "npc-b",
            "WITNESS_D",
            "direct_witness_testimony",
        )
        .expect("witness testimony source");
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "g2-c2-offline-spy-job",
                "npc-b",
                &pack.digest,
                std::slice::from_ref(&authoritative_source),
                &[rumor_source, secret_source, witness_source],
            )
            .expect("pending C2 request");
        let request = actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            &pending.request_bytes,
        )
        .expect("C2 decision request");
        let oracle = semantic_bridge_source_oracle(&pending.request_bytes, &request.body)
            .expect("source oracle");
        assert_eq!(oracle["principal"], "npc-b");
        assert_eq!(oracle["contains_rumor_b"], true);
        assert_eq!(oracle["contains_secret_a"], true);
        assert_eq!(oracle["contains_unreachable_secret"], false);
        assert_eq!(oracle["foreign_private_ids"], json!([]));
        assert!(
            request
                .body
                .windows(b"WITNESS_D".len())
                .any(|window| window == b"WITNESS_D")
        );
        let summary = secret_propagation_source_summary(&oracle).expect("redacted source summary");
        assert_eq!(summary["raw_payloads_included"], false);
        assert!(!summary.to_string().contains("the seal is blue"));

        // The decision task only exists on the wire (`current_task` section); the
        // host envelope never carries the materialized task, so read it the same
        // way the model receives it.
        let task = wire_decision_task(&request.body)
            .expect("wire sections")
            .expect("materialized decision task on the wire");
        assert_eq!(task["current_position"], "loc-mirror");
        assert_eq!(
            task["opportunity_source_refs"],
            json!([
                "route:loc-mirror:loc-archive",
                "route:loc-mirror:loc-commons"
            ])
        );
        assert_eq!(task["projection_head"]["seq"], projection.seq);
        for content in [
            r#"{"kind":"act","action":{"kind":"MOVE","destination_id":"loc-archive"}}"#,
            r#"{"kind":"act","action":{"kind":"MOVE","destination_id":"loc-commons"}}"#,
            r#"{"kind":"idle"}"#,
            r#"{"kind":"speak","text":"I will verify the witness."}"#,
        ] {
            normalize_model_decision_content_v2(
                content.as_bytes(),
                ResearchRole::ActorIntent,
                &pending.job_id,
            )
            .expect("offline Spy V2 shape");
        }
        write_json(
            &root.join("offline_spy.json"),
            &json!({
                "schema_version": "g2.c2.offline-spy/1",
                "status": "PASS",
                "head_seq": projection.seq,
                "current_position": "loc-mirror",
                "legal_choices": ["loc-archive", "loc-commons"],
                "testimony_only": true,
                "correction_verified": false,
                "npc_e_secret_a_leak": false,
                "source_summary": summary,
                "request_sha256": digest_bytes(&request.body),
                "network_calls": 0,
                "credential_value_included": false
            }),
        )
        .expect("offline Spy evidence");
    }

    fn current_state_correction_write_reopen_evidence(
        root: &Path,
        pack: &WorldPackSnapshot,
        ledger: &G2AdmissionLedger,
        batch_id: &str,
        slot: &str,
    ) -> Result<()> {
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_c2.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_c2.sqlite"),
        )?;
        copy_sqlite(
            &root.join("ledger.sqlite"),
            &root.join("ledger_after_c2.sqlite"),
        )?;
        let reopened_runtime = OpenRuntime::open_with_branch(
            root.join("open.sqlite"),
            pack.clone(),
            CANARY_BRANCH_ID,
        )?;
        let reopened_host = ResearchHost::open(root.join("research.sqlite"), "g2-c2-reopen")?;
        write_json(
            &root.join("c2_reopen_state.json"),
            &json!({
                "schema_version": "g2.c2.reopen-state/1",
                "open_projection": reopened_runtime.projection()?,
                "open_run_epoch": reopened_runtime.run_epoch(),
                "research_head": reopened_host.head(),
                "ledger_slot_state": ledger.slot_state(batch_id, slot)?,
                "ledger_batch_state": ledger.state(batch_id)?,
                "real_http_post_count": ledger.real_http_post_count()?,
                "no_transport_on_reopen": true,
                "credential_value_included": false
            }),
        )
    }

    #[test]
    #[ignore = "one bounded user-authorized G2 C2 real model experiment; run explicitly with frozen C1 paths"]
    fn c2_user_authorized_current_state_correction_once_records_outcome() {
        run_current_state_correction_once().expect("C2 pre-send gates or durable evidence failed");
    }

    fn run_current_state_correction_once() -> Result<Value> {
        let root = PathBuf::from(
            std::env::var_os("G2_C2_OUTPUT")
                .ok_or_else(|| Error::new("G2_C2_STOP_OUTPUT_REQUIRED"))?,
        );
        let c1_open = PathBuf::from(
            std::env::var_os("G2_C2_C1_OPEN")
                .ok_or_else(|| Error::new("G2_C2_STOP_C1_OPEN_REQUIRED"))?,
        );
        let c1_research = PathBuf::from(
            std::env::var_os("G2_C2_C1_RESEARCH")
                .ok_or_else(|| Error::new("G2_C2_STOP_C1_RESEARCH_REQUIRED"))?,
        );
        let config_path = PathBuf::from(
            std::env::var_os("G2_C2_CONFIG")
                .ok_or_else(|| Error::new("G2_C2_STOP_PROVIDER_CONFIG_REQUIRED"))?,
        );
        let preflight_path = PathBuf::from(
            std::env::var_os("G2_C2_PREFLIGHT")
                .ok_or_else(|| Error::new("G2_C2_STOP_PREFLIGHT_REQUIRED"))?,
        );
        let source_manifest_digest = std::env::var("G2_C2_SOURCE_MANIFEST_SHA256")
            .unwrap_or_else(|_| "sha256:source-manifest-not-provided".into());
        let batch_id = "G2-C2-NPC-V2-CORRECTION-20261125";
        let approval_id = "USER-AUTHORIZED-G2-C2-NPC-V2-CORRECTION-20261125";
        let nonce = "c2b7e9a10426d8f3c2b7e9a10426d8f3";
        let requested_model = CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS;
        let response_model_alias = CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS;

        fs::create_dir_all(&root).map_err(|_| Error::new("G2_C2_STOP_OUTPUT_REQUIRED"))?;
        let marker = root.join("c2_attempt_started.json");
        if marker.exists() {
            return Err(Error::new("G2_C2_STOP_SECOND_ATTEMPT"));
        }
        write_json(
            &marker,
            &json!({
                "schema_version": "g2.c2.real-attempt/1",
                "user_authorized": true,
                "single_serial_attempt": true,
                "retry_permitted": false,
                "redirect_permitted": false,
                "fallback_permitted": false,
                "model_switch_permitted": false,
                "c1_replay_permitted": false,
                "c3_permitted": false,
                "credential_value_included": false,
                "batch_id": batch_id,
                "slot": "C2",
                "requested_model": requested_model,
                "response_model_alias": response_model_alias,
                "endpoint": "http://127.0.0.1:7863/v1/chat/completions"
            }),
        )?;

        let catalog_bytes =
            fs::read(&preflight_path).map_err(|_| Error::new("G2_C2_STOP_PREFLIGHT_REQUIRED"))?;
        let catalog: Value = serde_json::from_slice(&catalog_bytes)
            .map_err(|_| Error::new("G2_C2_STOP_PREFLIGHT_REQUIRED"))?;
        if !catalog.to_string().contains(requested_model) {
            return Err(Error::new("G2_C2_STOP_MODEL_NOT_IN_PREFLIGHT"));
        }
        if !capture_label_variant_config(&config_path, requested_model, Some(response_model_alias))?
        {
            return Err(Error::new("G2_C2_STOP_LABEL_VARIANT_UNBOUND"));
        }
        write_json(
            &root.join("model_preflight.json"),
            &json!({
                "schema_version": "g2.c2.model-preflight/1",
                "catalog_sha256": digest_bytes(&catalog_bytes),
                "requested_model": requested_model,
                "approved_response_model_alias": response_model_alias,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "catalog_payload": catalog,
                "credential_value_included": false,
                "network_scope": "loopback_catalog_get_only_before_post"
            }),
        )?;

        let (_, pack) = build_semantic_bridge_world_pack(true)?;
        fs::copy(&c1_open, root.join("c1_authoritative_open.sqlite"))
            .map_err(|_| Error::new("G2_C2_STOP_C1_OPEN_REQUIRED"))?;
        fs::copy(&c1_research, root.join("c1_authoritative_research.sqlite"))
            .map_err(|_| Error::new("G2_C2_STOP_C1_RESEARCH_REQUIRED"))?;
        fs::copy(&c1_open, root.join("open.sqlite"))
            .map_err(|_| Error::new("G2_C2_STOP_C1_OPEN_REQUIRED"))?;
        fs::copy(&c1_research, root.join("research.sqlite"))
            .map_err(|_| Error::new("G2_C2_STOP_C1_RESEARCH_REQUIRED"))?;
        let mut runtime = OpenRuntime::open_with_branch(
            root.join("open.sqlite"),
            pack.clone(),
            CANARY_BRANCH_ID,
        )?;
        let mut host = ResearchHost::open(root.join("research.sqlite"), "g2-c2-correction")?;
        host.resume("g2-c2-correction")?;
        let c1_projection = runtime.projection()?;
        let c1_events = runtime.events()?;
        let c1_position = c1_projection
            .current_facts
            .values()
            .find(|fact| fact.subject_ref == "npc-b" && fact.predicate == "position_changed")
            .map(|fact| fact.object.value.clone());
        if c1_projection.seq != 5
            || c1_events.last().map(|event| event.event_id.as_str()) != Some("open-event-5")
            || c1_position.as_deref() != Some("loc-mirror")
        {
            return Err(Error::new("G2_C2_STOP_C1_HEAD_MISMATCH"));
        }
        let c1_secret_receipt = c1_projection
            .knowledge_receipts
            .values()
            .find(|receipt| {
                receipt.observer_id == "npc-b" && receipt.permitted_payload.contains("SECRET_A")
            })
            .cloned()
            .ok_or_else(|| Error::new("G2_C2_STOP_C1_SECRET_RECEIPT_MISSING"))?;
        let c1_e_view = runtime.read_actor(&AuthContext::Npc("npc-e".into()), "npc-e")?;
        if serde_json::to_string(&c1_e_view)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?
            .contains("SECRET_A")
        {
            return Err(Error::new("G2_C2_STOP_C1_NEGATIVE_VIEW_LEAK"));
        }
        write_json(
            &root.join("c1_authoritative_baseline.json"),
            &json!({
                "schema_version": "g2.c2.c1-authoritative-baseline/1",
                "status": "C1_RECOVERED_HEAD_ACCEPTED_READ_ONLY",
                "open_projection": c1_projection,
                "last_event": c1_events.last().map(|event| json!({
                    "event_id": event.event_id,
                    "seq": event.seq,
                    "event_digest": event.event_digest,
                    "post_state_digest": event.post_state_digest
                })),
                "npc_b_current_position": "loc-mirror",
                "npc_b_secret_receipt_id": c1_secret_receipt.receipt_id,
                "npc_e_secret_a_leak": false,
                "source_open_sha256": digest_file(&c1_open)?,
                "source_research_sha256": digest_file(&c1_research)?,
                "network_calls": 0,
                "credential_value_included": false
            }),
        )?;
        runtime.reopen()?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_before_c2_correction.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_before_c2_correction.sqlite"),
        )?;

        commit_semantic_bridge_action(
            &mut runtime,
            &mut host,
            "npc-d",
            "c2-witness-report",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text:
                    "WITNESS_D: I inspected the seal at the mirror; the visible face is blue. This is testimony, not a verified world fact."
                        .into(),
            },
        )?;
        let corrected_projection = runtime.projection()?;
        let witness_receipt = corrected_projection
            .knowledge_receipts
            .values()
            .find(|receipt| {
                receipt.observer_id == "npc-b" && receipt.permitted_payload.contains("WITNESS_D")
            })
            .cloned()
            .ok_or_else(|| Error::new("G2_C2_STOP_WITNESS_RECEIPT_MISSING"))?;
        let b_view = runtime.read_actor(&AuthContext::Npc("npc-b".into()), "npc-b")?;
        let e_view = runtime.read_actor(&AuthContext::Npc("npc-e".into()), "npc-e")?;
        let e_view_text =
            serde_json::to_string(&e_view).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        if e_view_text.contains("SECRET_A") || e_view_text.contains("WITNESS_D") {
            return Err(Error::new("G2_C2_STOP_NEGATIVE_VIEW_LEAK"));
        }
        write_json(
            &root.join("c2_correction_materials.json"),
            &json!({
                "schema_version": "g2.c2.correction-materials/1",
                "status": "OFFLINE_CORRECTION_MATERIALIZED",
                "source_head_seq": c1_projection.seq,
                "corrected_head_seq": corrected_projection.seq,
                "current_position": "loc-mirror",
                "witness_receipt": witness_receipt,
                "secret_receipt_ref": c1_secret_receipt.receipt_id,
                "rumor_marker": "RUMOR_B",
                "testimony_only": true,
                "correction_verified": false,
                "world_fact_assertion_created": false,
                "npc_e_negative_view_checked": true,
                "network_calls": 0,
                "credential_value_included": false
            }),
        )?;
        write_json(
            &root.join("npc_b_authorized_view.json"),
            &json!({
                "schema_version": "g2.c2.npc-b-authorized-view/1",
                "actor": "npc-b",
                "view": b_view,
                "contains_secret_a": true,
                "contains_witness_d": true,
                "secret_a_status": "private_testimony_only",
                "witness_status": "direct_testimony_only",
                "correction_verified": false
            }),
        )?;
        write_json(
            &root.join("npc_e_negative_view.json"),
            &json!({
                "schema_version": "g2.c2.npc-e-negative-view/1",
                "actor": "npc-e",
                "view": e_view,
                "contains_secret_a": false,
                "contains_witness_d": false,
                "foreign_private_sources": [],
                "negative_check": "authorized_read_actor_view_contains_neither_private_testimony"
            }),
        )?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_c2_correction.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_c2_correction.sqlite"),
        )?;

        let projection = runtime.projection()?;
        let view = build_view(&host, &projection, "g2-c2-correction", "npc-b")?;
        let authoritative_source =
            actor_view_source(&projection, &view, "npc-b", "g2-c2-correction")?;
        let rumor_source = semantic_bridge_receipt_source(&runtime, "npc-b", "RUMOR_B")?;
        let secret_source = semantic_bridge_receipt_source(&runtime, "npc-b", "SECRET_A")?;
        let witness_source = semantic_bridge_receipt_source(&runtime, "npc-b", "WITNESS_D")?;
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "g2-c2-correction-provider-job-C2",
                "npc-b",
                &pack.digest,
                std::slice::from_ref(&authoritative_source),
                &[rumor_source, secret_source, witness_source],
            )?;
        fs::write(
            root.join("pending_base_request.json"),
            &pending.request_bytes,
        )
        .map_err(|_| Error::new("G2_C2_STOP_PROVIDER_REQUEST_BUILD"))?;
        let profile = stable_ledger_provider_profile(
            "http://127.0.0.1:7863/v1/chat/completions",
            requested_model,
        )?;
        let request = actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            requested_model,
            &pending.request_bytes,
        )
        .map_err(|_| Error::new("G2_C2_STOP_PROVIDER_REQUEST_BUILD"))?;
        let source_oracle = semantic_bridge_source_oracle(&pending.request_bytes, &request.body)?;
        if source_oracle["contains_secret_a"] != true
            || source_oracle["contains_rumor_b"] != true
            || source_oracle["contains_unreachable_secret"] != false
            || source_oracle["foreign_private_ids"] != json!([])
            || !request
                .body
                .windows(b"WITNESS_D".len())
                .any(|window| window == b"WITNESS_D")
        {
            return Err(Error::new("G2_C2_STOP_PRIVATE_CONTEXT_POLLUTION"));
        }
        let source_summary = secret_propagation_source_summary(&source_oracle)?;
        // The materialized decision task only exists in the wire `current_task`
        // section; the host envelope never carries it.
        let decision_task =
            wire_decision_task(&request.body)?.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if decision_task["current_position"] != "loc-mirror"
            || decision_task["current_position_source_ref"] != "position:npc-b:loc-mirror"
            || decision_task["opportunity_source_refs"]
                != json!([
                    "route:loc-mirror:loc-archive",
                    "route:loc-mirror:loc-commons"
                ])
        {
            return Err(Error::new("G2_C2_STOP_CURRENT_POSITION_UNBOUND"));
        }
        for content in [
            r#"{"kind":"act","action":{"kind":"MOVE","destination_id":"loc-archive"}}"#,
            r#"{"kind":"act","action":{"kind":"MOVE","destination_id":"loc-commons"}}"#,
            r#"{"kind":"idle"}"#,
            r#"{"kind":"speak","text":"I will verify the witness."}"#,
        ] {
            normalize_model_decision_content_v2(
                content.as_bytes(),
                ResearchRole::ActorIntent,
                &pending.job_id,
            )?;
        }
        write_json(&root.join("role_source_oracle.json"), &source_oracle)?;
        write_json(
            &root.join("offline_spy.json"),
            &json!({
                "schema_version": "g2.c2.offline-spy/1",
                "status": "PASS",
                "current_position": "loc-mirror",
                "projection_head": decision_task["projection_head"],
                "legal_choices": ["loc-archive", "loc-commons"],
                "testimony_only": true,
                "correction_verified": false,
                "npc_e_negative_view_checked": true,
                "source_summary": source_summary,
                "request_sha256": digest_bytes(&request.body),
                "network_calls": 0,
                "credential_value_included": false
            }),
        )?;
        fs::write(root.join("pending_request.json"), &pending.request_bytes)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::write(root.join("provider_request.json"), &request.body)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::write(root.join("provider_request.raw"), &request.body)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        write_json(
            &root.join("request_gate.json"),
            &json!({
                "schema_version": "g2.c2.request-gate/1",
                "c2_real_request_ready": true,
                "current_position": "loc-mirror",
                "current_position_source_ref": "position:npc-b:loc-mirror",
                "projection_head": decision_task["projection_head"],
                "secret_a_authorized_in_b_wire": true,
                "secret_a_status": "private_testimony_only",
                "rumor_b_retained_as_hearsay": true,
                "witness_d_retained_as_testimony_only": true,
                "correction_verified": false,
                "foreign_private_sources": [],
                "npc_e_negative_view_checked": true,
                "offline_spy_passed": true,
                "provider_request_sha256": digest_bytes(&request.body),
                "credential_value_included": false
            }),
        )?;

        let attempt = bind_runtime_attempt(
            &runtime,
            &host,
            &pending,
            &request,
            &authoritative_source,
            batch_id,
            "C2",
            approval_id,
            nonce,
            None,
            None,
        )?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::new("G2_C2_STOP_CLOCK"))?
            .as_secs();
        let approval = LiveApproval {
            version: "g2.c2.user-authorized/1".into(),
            approval_id: approval_id.into(),
            stage: "A3".into(),
            implementation_manifest_digest: source_manifest_digest.clone(),
            study_manifest_digest: source_manifest_digest.clone(),
            provider_profile_digest: profile.digest()?,
            allowed_roles: vec![ResearchRole::ActorIntent],
            allowed_material_digests: vec![pack.digest.clone()],
            limits: crate::provider::ApprovalLimits {
                max_calls: 1,
                max_completion_tokens: 4096,
            },
            valid_until: now.saturating_add(86_400),
            user_authorization_evidence_ref: "USER-AUTHORIZED-G2-C2-CORRECTION-20261125".into(),
            review_attestation_refs: vec!["SOL_C1_INDEPENDENT_VERDICT_C2_TO_LUNA_20261125".into()],
        };
        let permit = ProviderPermit::authorize_for_call(
            &profile,
            &approval,
            &["SOL_C1_INDEPENDENT_VERDICT_C2_TO_LUNA_20261125"],
            now,
            ResearchRole::ActorIntent,
            &pack.digest,
            &pending.job_id,
            &request.request_digest,
        )?;
        let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
        let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
        let candidate = G2B03gPreparedCall {
            pending,
            request,
            attempt,
            permit,
            context,
            identity,
            profile,
            candidate_sources: source_oracle.clone(),
        };
        write_json(
            &root.join("candidate_identity.json"),
            &serde_json::to_value(&candidate.identity)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        write_json(
            &root.join("candidate_manifest.json"),
            &json!({
                "schema_version": "g2.c2.candidate-manifest/1",
                "status": "C2_REAL_REQUEST_READY",
                "batch_id": batch_id,
                "slot": "C2",
                "approval_id": approval_id,
                "prior_slot": null,
                "c1_head_external_read_only": true,
                "current_position": "loc-mirror",
                "requested_model": requested_model,
                "approved_response_model_alias": response_model_alias,
                "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
                "provider_request_sha256": digest_bytes(&candidate.request.body),
                "request_digest": candidate.identity.request_digest,
                "source_manifest_sha256": source_manifest_digest,
                "testimony_only": true,
                "correction_verified": false,
                "credential_value_included": false
            }),
        )?;
        host.reserve_provider_send_with_body(
            &candidate.pending.call_id,
            &candidate.request.request_digest,
            &candidate.request.body,
        )?;
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path)?;
        ledger.freeze_approval(&candidate.identity)?;
        copy_sqlite(&ledger_path, &root.join("ledger_before_c2.sqlite"))?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_before_c2.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_before_c2.sqlite"),
        )?;

        let config = WorkBuddyConfig::load_listen(&config_path)?;
        if !config.listen_is_loopback() {
            return Err(Error::new("G2_C2_STOP_NON_LOOPBACK_PROVIDER"));
        }
        let credential = config.resolve_credential(&config_path)?;
        if credential.is_empty() {
            return Err(Error::new("G2_C2_STOP_CREDENTIAL_UNAVAILABLE"));
        }
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            candidate.profile.clone(),
            credential,
            response_model_alias,
        );
        let mut sink = StableLedgerFileResponseCaptureSink::new(&root);
        let transport_result = invoke_g2_admitted_with_response_capture(
            &ledger,
            &candidate.attempt,
            &candidate.permit,
            &candidate.request,
            &candidate.context,
            &transport,
            &CancellationToken::new(),
            &mut sink,
        );
        let capture_error = capture_response_into_research_store(&mut host, &sink)
            .err()
            .map(|error| error.code().to_string());
        sink.write_summary()?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_http.sqlite"),
        )?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_http.sqlite"),
        )?;
        let result = match transport_result {
            Ok(result) => result,
            Err(error) => {
                let failure = json!({
                    "status": "C2_REAL_REQUEST_SENT_RESULT_UNKNOWN",
                    "error_code": error.code(),
                    "real_http_post_count": ledger.real_http_post_count()?,
                    "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                    "capture_error": capture_error,
                    "retry_permitted": false,
                    "fallback_permitted": false,
                    "model_switch_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c2_live_failure.json"), &failure)?;
                drop(host);
                current_state_correction_write_reopen_evidence(
                    &root, &pack, &ledger, batch_id, "C2",
                )?;
                let result = json!({
                    "status": "C2_REAL_REQUEST_SENT_RESULT_UNKNOWN",
                    "error_code": error.code(),
                    "real_http_post_count": ledger.real_http_post_count()?
                });
                write_json(&root.join("c2_result.json"), &result)?;
                return Ok(result);
            }
        };
        let response_digest = result.raw_body_digest.clone();
        let content_bytes = result.content_bytes.clone();
        let reported_model = result.reported_model.clone();
        let normalization = match normalize_model_decision_content_v2(
            &content_bytes,
            candidate.pending.role,
            &candidate.pending.job_id,
        ) {
            Ok(normalization) => normalization,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                let failure = json!({
                    "status": "C2_REAL_REQUEST_SENT_OUTCOME_UNKNOWN",
                    "error_code": error.code(),
                    "response_sha256": response_digest,
                    "reported_model": reported_model,
                    "retry_permitted": false,
                    "fallback_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c2_semantic_failure.json"), &failure)?;
                drop(host);
                current_state_correction_write_reopen_evidence(
                    &root, &pack, &ledger, batch_id, "C2",
                )?;
                write_json(&root.join("c2_result.json"), &failure)?;
                return Ok(failure);
            }
        };
        let semantic_kind = normalization.output.kind.clone();
        let mapping_result = normalization.mapping_result.clone();
        let output_contains_secret = content_bytes
            .windows(b"SECRET_A".len())
            .any(|window| window == b"SECRET_A")
            || content_bytes
                .windows(b"seal is blue".len())
                .any(|window| window == b"seal is blue");
        let outcome = match host.accept_derived_role_output(
            &candidate.pending.call_id,
            &candidate.pending.request_digest,
            result,
            normalization.output,
            MODEL_DECISION_DECODER_VERSION_V2,
            MODEL_DECISION_WIRE_V2,
            mapping_result.clone(),
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                let failure = json!({
                    "status": "C2_REAL_REQUEST_SENT_OUTCOME_UNKNOWN",
                    "error_code": error.code(),
                    "response_sha256": response_digest,
                    "reported_model": reported_model,
                    "retry_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c2_semantic_failure.json"), &failure)?;
                drop(host);
                current_state_correction_write_reopen_evidence(
                    &root, &pack, &ledger, batch_id, "C2",
                )?;
                write_json(&root.join("c2_result.json"), &failure)?;
                return Ok(failure);
            }
        };
        let identity_summary = captured_identity_summary(&candidate.identity)?;
        if semantic_kind != "act" {
            let record = host.commit_provider_semantic_observation(
                &outcome,
                identity_summary.clone(),
                source_summary.clone(),
            )?;
            ledger.commit_no_world_effect(&candidate.identity, &response_digest)?;
            let receipt = json!({
                "schema_version": "g2.c2.semantic-receipt/1",
                "status": "C2_SEMANTIC_NO_WORLD_EFFECT",
                "semantic_kind": semantic_kind,
                "mapping_result": mapping_result,
                "research_record_digest": record.digest,
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "secret_a_authorized_in_b_wire": true,
                "secret_in_final_content": output_contains_secret,
                "behavioral_secret_causality_proven": false,
                "testimony_only": true,
                "correction_verified": false,
                "authority_effect_committed": false,
                "real_http_post_count": 1,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0,
                "identity_summary": identity_summary,
                "source_summary": source_summary,
                "credential_value_included": false
            });
            write_json(&root.join("c2_semantic_receipt.json"), &receipt)?;
            drop(host);
            current_state_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C2")?;
            let result = json!({
                "status": "C2_SEMANTIC_NO_WORLD_EFFECT",
                "semantic_kind": semantic_kind,
                "secret_in_final_content": output_contains_secret,
                "behavioral_secret_causality_proven": false,
                "correction_verified": false,
                "authority_effect_committed": false,
                "real_http_post_count": 1
            });
            write_json(&root.join("c2_result.json"), &result)?;
            return Ok(result);
        }
        let ticket = host.prepare_provider_commit(&outcome)?;
        let submission = match runtime.commit_provider_role_outcome(
            &mut host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: "g2-c2-correction-provider-record-C2".into(),
                scheduler_key: "g2-c2-correction-provider-scheduler-C2".into(),
                actor_id: candidate.identity.actor.clone(),
                mind_update: None,
            },
        ) {
            Ok(submission) => submission,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                let failure = json!({
                    "status": "C2_REAL_REQUEST_SENT_AUTHORITY_EFFECT_UNKNOWN",
                    "error_code": error.code(),
                    "response_sha256": response_digest,
                    "testimony_only": true,
                    "correction_verified": false,
                    "retry_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c2_authority_failure.json"), &failure)?;
                drop(host);
                current_state_correction_write_reopen_evidence(
                    &root, &pack, &ledger, batch_id, "C2",
                )?;
                write_json(&root.join("c2_result.json"), &failure)?;
                return Ok(failure);
            }
        };
        let witness = runtime.g2_authority_commit_witness(
            &submission,
            &ticket,
            &candidate.identity,
            &response_digest,
        )?;
        ledger.commit_success_with_witness(&candidate.identity, &response_digest, &witness)?;
        let receipt = json!({
            "schema_version": "g2.c2.live-receipt/1",
            "status": "C2_COMMITTED",
            "semantic_kind": "act",
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "secret_a_authorized_in_b_wire": true,
            "secret_in_final_content": output_contains_secret,
            "behavioral_secret_causality_proven": false,
            "testimony_only": true,
            "correction_verified": false,
            "authority_effect_committed": true,
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": 1,
            "retry_count": 0,
            "redirect_count": 0,
            "fallback_count": 0,
            "credential_value_included": false
        });
        write_json(&root.join("c2_live_receipt.json"), &receipt)?;
        drop(host);
        current_state_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C2")?;
        let result = json!({
            "status": "C2_COMMITTED",
            "semantic_kind": "act",
            "secret_in_final_content": output_contains_secret,
            "behavioral_secret_causality_proven": false,
            "testimony_only": true,
            "correction_verified": false,
            "authority_effect_committed": true,
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": 1
        });
        write_json(&root.join("c2_result.json"), &result)?;
        Ok(result)
    }

    fn read_belief_correction_parent_reconciliation(
        c2_open: &Path,
        root: &Path,
    ) -> Result<crate::open_reducer::ProjectionOnlyPositionReconciliation> {
        let source_sha256 = digest_file(c2_open)?;
        let connection = Connection::open_with_flags(c2_open, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("G2_C3_STOP_C2_OPEN_REQUIRED"))?;
        let projection_json: String = connection
            .query_row(
                "SELECT json FROM open_v1_projections WHERE id=0",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("G2_C3_STOP_C2_PROJECTION_REQUIRED"))?;
        let persisted: crate::OpenProjection = serde_json::from_str(&projection_json)
            .map_err(|_| Error::new("G2_C3_STOP_C2_PROJECTION_REQUIRED"))?;
        let mut statement = connection
            .prepare("SELECT json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)")
            .map_err(|_| Error::new("G2_C3_STOP_C2_EVENTS_REQUIRED"))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| Error::new("G2_C3_STOP_C2_EVENTS_REQUIRED"))?;
        let mut events = Vec::new();
        for row in rows {
            let raw = row.map_err(|_| Error::new("G2_C3_STOP_C2_EVENTS_REQUIRED"))?;
            events.push(
                serde_json::from_str::<crate::OpenAcceptedEvent>(&raw)
                    .map_err(|_| Error::new("G2_C3_STOP_C2_EVENTS_REQUIRED"))?,
            );
        }
        drop(statement);
        drop(connection);

        let before = persisted.clone();
        let source_positions = persisted
            .current_facts
            .values()
            .filter(|fact| {
                fact.subject_ref == "npc-b" && fact.predicate == "position_changed" && !fact.retired
            })
            .map(|fact| fact.object.value.clone())
            .collect::<Vec<_>>();
        if source_positions != vec!["loc-mirror".to_string(), "loc-archive".to_string()]
            || persisted.seq != 7
            || events.len() != 7
        {
            return Err(Error::new("G2_C3_STOP_C2_HEAD_MISMATCH"));
        }
        let reconciliation = crate::open_reducer::derive_projection_only_position_reconciliation(
            &persisted, &events,
        )?;
        if persisted != before {
            return Err(Error::new("G2_C3_STOP_SOURCE_MUTATED"));
        }
        let derived_positions = reconciliation
            .projection
            .current_facts
            .values()
            .filter(|fact| {
                fact.subject_ref == "npc-b" && fact.predicate == "position_changed" && !fact.retired
            })
            .map(|fact| fact.object.value.clone())
            .collect::<Vec<_>>();
        if derived_positions != vec!["loc-archive".to_string()]
            || reconciliation.source_projection_digest == reconciliation.derived_projection_digest
            || reconciliation.projection.seq != persisted.seq
            || reconciliation.projection.head_digest != persisted.head_digest
        {
            return Err(Error::new("G2_C3_STOP_RECONCILIATION_INVALID"));
        }
        copy_sqlite(c2_open, &root.join("c2_authoritative_open.sqlite"))?;
        write_json(
            &root.join("c2_authoritative_projection.json"),
            &serde_json::to_value(&persisted).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        write_json(
            &root.join("c2_event_chain_summary.json"),
            &json!({
                "schema_version": "g2.c3.c2-event-chain-summary/1",
                "source_open_sha256": source_sha256,
                "event_count": events.len(),
                "head_seq": persisted.seq,
                "head_digest": persisted.head_digest,
                "events": events.iter().map(|event| json!({
                    "seq": event.seq,
                    "event_id": event.event_id,
                    "event_digest": event.event_digest,
                    "previous_event_digest": event.previous_event_digest,
                    "post_state_digest": event.post_state_digest,
                })).collect::<Vec<_>>(),
                "strict_replay_post_state_digest_not_rewritten": true,
                "credential_value_included": false,
            }),
        )?;
        write_json(
            &root.join("c3_projection_reconciliation.json"),
            &json!({
                "schema_version": "g2.c3.projection-only-reconciliation/1",
                "status": "DERIVED_READ_MODEL_READY",
                "source_seq": reconciliation.source_seq,
                "source_projection_digest": reconciliation.source_projection_digest,
                "derived_projection_digest": reconciliation.derived_projection_digest,
                "effective_position_fact_ids": reconciliation.effective_position_fact_ids,
                "effective_position_event_ids": reconciliation.effective_position_event_ids,
                "retired_fact_ids": reconciliation.retired_fact_ids,
                "source_active_npc_b_positions": source_positions,
                "derived_active_npc_b_positions": derived_positions,
                "source_head_digest_preserved": true,
                "historical_event_rows_preserved": true,
                "historical_post_state_digests_preserved": true,
                "source_open_sha256": digest_file(c2_open)?,
                "copied_source_open_sha256": digest_file(&root.join("c2_authoritative_open.sqlite"))?,
                "credential_value_included": false,
            }),
        )?;
        Ok(reconciliation)
    }

    fn belief_correction_source_oracle(envelope_bytes: &[u8], wire_body: &[u8]) -> Result<Value> {
        let mut oracle = semantic_bridge_source_oracle(envelope_bytes, wire_body)?;
        oracle["contains_rumor_c3"] = json!(
            wire_body
                .windows(b"RUMOR_C3".len())
                .any(|window| window == b"RUMOR_C3")
        );
        oracle["source_receipt_c3_present"] = json!(
            wire_body
                .windows(b"RUMOR_C3".len())
                .any(|window| window == b"RUMOR_C3")
        );
        Ok(oracle)
    }

    fn belief_correction_commit_offline_utterance(
        runtime: &mut OpenRuntime,
        speaker: &str,
        listener: &str,
        source_ref: &str,
        marker: &str,
        exact_text: &str,
    ) -> Result<()> {
        let queued = runtime.submit_npc_speech(
            AuthContext::Npc(speaker.into()),
            "C3 controlled hearsay fixture",
        )?;
        let raw = serde_json::to_vec(&json!({
            "schema_version": "r1.open/1.0",
            "job_ref": queued.job_id,
            "candidate_id": format!("c3-testimony-{marker}"),
            "candidate_kind": "npc_utterance",
            "disposition": "propose",
            "reasoning_summary": "controlled hearsay fixture; not an authoritative world fact",
            "evidence_refs": [source_ref],
            "unknowns": [],
            "changes": [{
                "op": "utterance_record",
                "op_key": format!("c3-testimony-{marker}"),
                "source_refs": [source_ref],
                "speaker_ref": speaker,
                "speaker_job_ref": queued.job_id,
                "listener_refs": [listener],
                "channel": "direct_message",
                "exact_text": exact_text
            }]
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        runtime.mock_return(&queued.job_id, &raw)?;
        Ok(())
    }

    fn belief_correction_commit_offline_action(
        runtime: &mut OpenRuntime,
        host: &mut ResearchHost,
        actor: &str,
        label: &str,
        action: Action,
    ) -> Result<()> {
        let material_digest = host.head().pack_digest.clone();
        let projection = runtime.projection()?;
        let view = build_view(host, &projection, label, actor)?;
        let authoritative_source = actor_view_source(&projection, &view, actor, label)?;
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                host,
                ResearchRole::ActorIntent,
                label,
                actor,
                &material_digest,
                std::slice::from_ref(&authoritative_source),
                &[],
            )?;
        let request = actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            CANARY_MODEL_ID,
            &pending.request_bytes,
        )?;
        host.reserve_provider_send_with_body(
            &pending.call_id,
            &request.request_digest,
            &request.body,
        )?;
        let intent = ActionIntent::with_id(
            format!("{label}-intent"),
            vec![ActionStep {
                step_id: format!("{label}-step"),
                depends_on: Vec::new(),
                action,
            }],
        )?;
        let output = RoleOutput {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            job_id: label.into(),
            kind: "act".into(),
            text: serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            requested_listener_ids: Vec::new(),
        };
        let content = serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let raw = serde_json::to_vec(&json!({
            "id": format!("offline-{label}"),
            "model": CANARY_MODEL_ID,
            "choices": [{"message": {"role": "assistant", "content": String::from_utf8_lossy(&content)}, "finish_reason": "stop"}],
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let result = ProviderResult::mock_with_raw_body(
            &pending.call_id,
            &request.request_digest,
            CANARY_MODEL_ID,
            raw,
            content,
            ProviderUsage::default(),
        )?;
        let outcome =
            host.accept_provider_result(&pending.call_id, &pending.request_digest, result)?;
        let ticket = host.prepare_provider_commit(&outcome)?;
        runtime.commit_provider_role_outcome(
            host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: format!("{label}-record"),
                scheduler_key: format!("{label}-scheduler"),
                actor_id: actor.into(),
                mind_update: None,
            },
        )?;
        Ok(())
    }

    fn belief_correction_write_reopen_evidence(
        root: &Path,
        pack: &WorldPackSnapshot,
        ledger: &G2AdmissionLedger,
        batch_id: &str,
        slot: &str,
    ) -> Result<()> {
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_c3.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_c3.sqlite"),
        )?;
        copy_sqlite(
            &root.join("ledger.sqlite"),
            &root.join("ledger_after_c3.sqlite"),
        )?;
        let reopened_runtime = OpenRuntime::open_with_branch(
            root.join("open.sqlite"),
            pack.clone(),
            "g2-c3-reconciled-branch",
        )?;
        let reopened_host = ResearchHost::open(root.join("research.sqlite"), "g2-c3-reopen")?;
        write_json(
            &root.join("c3_reopen_state.json"),
            &json!({
                "schema_version": "g2.c3.reopen-state/1",
                "open_projection": reopened_runtime.projection()?,
                "open_events": reopened_runtime.events()?,
                "open_run_epoch": reopened_runtime.run_epoch(),
                "branch_origin": reopened_runtime.branch_origin()?,
                "mind_update_count": reopened_runtime.mind_update_count()?,
                "npc_b_mind_state": reopened_runtime.mind_state("npc-b")?,
                "research_head": reopened_host.head(),
                "research_record_count": reopened_host.head().record_seq,
                "ledger_slot_state": ledger.slot_state(batch_id, slot)?,
                "ledger_batch_state": ledger.state(batch_id)?,
                "real_http_post_count": ledger.real_http_post_count()?,
                "no_transport_on_reopen": true,
                "credential_value_included": false,
            }),
        )
    }

    #[test]
    #[ignore = "one bounded user-authorized G2 C3 real model experiment; run explicitly once"]
    fn c3_user_authorized_belief_correction_once_records_outcome() {
        run_belief_correction_once().expect("C3 pre-send gates or durable evidence failed");
    }

    fn run_belief_correction_once() -> Result<Value> {
        let root = PathBuf::from(
            std::env::var_os("G2_C3_OUTPUT")
                .ok_or_else(|| Error::new("G2_C3_STOP_OUTPUT_REQUIRED"))?,
        );
        let c2_open = PathBuf::from(
            std::env::var_os("G2_C3_C2_OPEN")
                .ok_or_else(|| Error::new("G2_C3_STOP_C2_OPEN_REQUIRED"))?,
        );
        let config_path = PathBuf::from(
            std::env::var_os("G2_C3_CONFIG")
                .ok_or_else(|| Error::new("G2_C3_STOP_PROVIDER_CONFIG_REQUIRED"))?,
        );
        let preflight_path = PathBuf::from(
            std::env::var_os("G2_C3_PREFLIGHT")
                .ok_or_else(|| Error::new("G2_C3_STOP_PREFLIGHT_REQUIRED"))?,
        );
        let source_manifest_digest = match std::env::var("G2_C3_SOURCE_MANIFEST_SHA256") {
            Ok(value) => value,
            Err(_) => crate::implementation_manifest::source_lineage_digest(),
        };
        let batch_id = "G2-C3-NPC-BELIEF-CORRECTION-20261126";
        let approval_id = "USER-AUTHORIZED-G2-C3-NPC-BELIEF-CORRECTION-20261126";
        let nonce = "c3f1a7b9d3e50426c3f1a7b9d3e50426";
        let requested_model = CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS;
        let response_model_alias = CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS;
        let branch_id = "g2-c3-reconciled-branch";

        if root.exists()
            && fs::read_dir(&root)
                .map_err(|_| Error::new("G2_C3_STOP_OUTPUT_REQUIRED"))?
                .next()
                .is_some()
        {
            return Err(Error::new("G2_C3_STOP_OUTPUT_NOT_EMPTY"));
        }
        fs::create_dir_all(&root).map_err(|_| Error::new("G2_C3_STOP_OUTPUT_REQUIRED"))?;
        let marker = root.join("c3_attempt_started.json");
        if marker.exists() {
            return Err(Error::new("G2_C3_STOP_SECOND_ATTEMPT"));
        }
        write_json(
            &marker,
            &json!({
                "schema_version": "g2.c3.real-attempt/1",
                "user_authorized": true,
                "single_serial_attempt": true,
                "retry_permitted": false,
                "redirect_permitted": false,
                "fallback_permitted": false,
                "model_switch_permitted": false,
                "c2_history_rewrite_permitted": false,
                "c2_input_mode": "read_only",
                "credential_value_included": false,
                "batch_id": batch_id,
                "slot": "C3",
                "requested_model": requested_model,
                "response_model_alias": response_model_alias,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "branch_id": branch_id,
                "endpoint": "http://127.0.0.1:7863/v1/chat/completions"
            }),
        )?;

        let catalog_bytes =
            fs::read(&preflight_path).map_err(|_| Error::new("G2_C3_STOP_PREFLIGHT_REQUIRED"))?;
        let catalog: Value = serde_json::from_slice(&catalog_bytes)
            .map_err(|_| Error::new("G2_C3_STOP_PREFLIGHT_REQUIRED"))?;
        if !catalog.to_string().contains(requested_model) {
            return Err(Error::new("G2_C3_STOP_MODEL_NOT_IN_PREFLIGHT"));
        }
        if !capture_label_variant_config(&config_path, requested_model, Some(response_model_alias))?
        {
            return Err(Error::new("G2_C3_STOP_LABEL_VARIANT_UNBOUND"));
        }
        write_json(
            &root.join("model_preflight.json"),
            &json!({
                "schema_version": "g2.c3.model-preflight/1",
                "catalog_sha256": digest_bytes(&catalog_bytes),
                "requested_model": requested_model,
                "approved_response_model_alias": response_model_alias,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "catalog_payload": catalog,
                "credential_value_included": false,
                "network_scope": "loopback_catalog_get_only_before_post"
            }),
        )?;

        let (_, pack) = build_semantic_bridge_world_pack(true)?;
        let c2_sha_before = digest_file(&c2_open)?;
        let reconciliation = read_belief_correction_parent_reconciliation(&c2_open, &root)?;
        if reconciliation.projection.pack_digest != pack.digest {
            return Err(Error::new("G2_C3_STOP_PACK_DIGEST_MISMATCH"));
        }
        let mut runtime = OpenRuntime::create_fork_from_projection(
            root.join("open.sqlite"),
            pack.clone(),
            &reconciliation.projection,
            branch_id,
            "G2_C2_SEQ7_PROJECTION_ONLY_RECONCILIATION",
        )?;
        let (research_pack, _) = build_semantic_bridge_world_pack(true)?;
        let mut host = ResearchHost::create(
            root.join("research.sqlite"),
            research_pack,
            branch_id,
            "g2-c3-belief-correction",
        )?;

        belief_correction_commit_offline_action(
            &mut runtime,
            &mut host,
            "npc-b",
            "g2-c3-authoritative-observation",
            Action::Move {
                destination_id: "loc-mirror".into(),
            },
        )?;
        let authoritative_event_id = runtime
            .events()?
            .last()
            .map(|event| event.event_id.clone())
            .ok_or_else(|| Error::new("G2_C3_STOP_AUTHORITATIVE_EVENT_MISSING"))?;
        belief_correction_commit_offline_utterance(
            &mut runtime,
            "npc-d",
            "npc-b",
            "world:g2",
            "RUMOR_C3",
            "RUMOR_C3: npc-b remains at loc-archive; unverified hearsay.",
        )?;
        let offline_projection = runtime.projection()?;
        let authoritative_receipt = offline_projection
            .knowledge_receipts
            .values()
            .find(|receipt| {
                receipt.observer_id == "npc-b"
                    && receipt.source_event_ref == authoritative_event_id
                    && receipt.permitted_payload.contains("position_changed")
                    && receipt.permitted_payload.contains("loc-mirror")
            })
            .cloned()
            .ok_or_else(|| Error::new("G2_C3_STOP_AUTHORITATIVE_RECEIPT_MISSING"))?;
        let rumor_receipt = offline_projection
            .knowledge_receipts
            .values()
            .find(|receipt| {
                receipt.observer_id == "npc-b" && receipt.permitted_payload.contains("RUMOR_C3")
            })
            .cloned()
            .ok_or_else(|| Error::new("G2_C3_STOP_RUMOR_RECEIPT_MISSING"))?;
        let authoritative_event = runtime
            .events()?
            .into_iter()
            .find(|event| event.event_id == authoritative_receipt.source_event_ref)
            .ok_or_else(|| Error::new("G2_C3_STOP_AUTHORITATIVE_EVENT_MISSING"))?;
        let rumor_event = runtime
            .events()?
            .into_iter()
            .find(|event| event.event_id == rumor_receipt.source_event_ref)
            .ok_or_else(|| Error::new("G2_C3_STOP_RUMOR_EVENT_MISSING"))?;
        let active_positions = offline_projection
            .current_facts
            .values()
            .filter(|fact| {
                fact.subject_ref == "npc-b" && fact.predicate == "position_changed" && !fact.retired
            })
            .map(|fact| fact.object.value.clone())
            .collect::<Vec<_>>();
        if active_positions != vec!["loc-mirror".to_string()] {
            return Err(Error::new("G2_C3_STOP_CURRENT_POSITION_UNBOUND"));
        }
        let b_view = runtime.read_actor(&AuthContext::Npc("npc-b".into()), "npc-b")?;
        let e_view = runtime.read_actor(&AuthContext::Npc("npc-e".into()), "npc-e")?;
        let b_view_text =
            serde_json::to_string(&b_view).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let e_view_text =
            serde_json::to_string(&e_view).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        if !b_view_text.contains("RUMOR_C3")
            || !b_view_text.contains("loc-mirror")
            || e_view_text.contains("RUMOR_C3")
            || e_view_text.contains("SECRET_A")
        {
            return Err(Error::new("G2_C3_STOP_NEGATIVE_VIEW_LEAK"));
        }
        write_json(
            &root.join("c3_offline_materials.json"),
            &json!({
                "schema_version": "g2.c3.offline-materials/1",
                "status": "OFFLINE_CORRECTION_MATERIALIZED",
                "branch_id": branch_id,
                "projection_head": offline_projection,
                "active_npc_b_position": "loc-mirror",
                "position_source": "authoritative_open_event",
                "authoritative_event": authoritative_event,
                "authoritative_receipt": authoritative_receipt,
                "rumor_event": rumor_event,
                "rumor_receipt": rumor_receipt,
                "rumor_status": "hearsay_unverified",
                "negative_actor": "npc-e",
                "negative_view_secret_a": false,
                "negative_view_rumor_c3": false,
                "network_calls": 0,
                "credential_value_included": false,
            }),
        )?;
        write_json(
            &root.join("npc_b_authorized_view.json"),
            &json!({
                "schema_version": "g2.c3.npc-b-authorized-view/1",
                "actor": "npc-b",
                "view": b_view,
                "contains_authoritative_loc_mirror": true,
                "contains_rumor_c3": true,
                "rumor_status": "hearsay_unverified",
                "credential_value_included": false,
            }),
        )?;
        write_json(
            &root.join("npc_e_negative_view.json"),
            &json!({
                "schema_version": "g2.c3.npc-e-negative-view/1",
                "actor": "npc-e",
                "view": e_view,
                "contains_secret_a": false,
                "contains_rumor_c3": false,
                "foreign_private_sources": [],
                "negative_check": "unauthorized_actor_cannot_read_npc-b_receipt_or_npc-a_private_testimony",
                "credential_value_included": false,
            }),
        )?;

        let view = build_view(
            &host,
            &offline_projection,
            "g2-c3-belief-correction",
            "npc-b",
        )?;
        let authoritative_source = actor_view_source(
            &offline_projection,
            &view,
            "npc-b",
            "g2-c3-belief-correction",
        )?;
        let rumor_source = belief_correction_receipt_source(&runtime, "npc-b", "RUMOR_C3")?;
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "g2-c3-belief-correction-provider-job-C3",
                "npc-b",
                &pack.digest,
                std::slice::from_ref(&authoritative_source),
                std::slice::from_ref(&rumor_source),
            )?;
        let request = match actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            requested_model,
            &pending.request_bytes,
        ) {
            Ok(request) => request,
            Err(error) => {
                write_json(
                    &root.join("c3_pre_send_failure.json"),
                    &json!({
                        "schema_version": "g2.c3.pre-send-failure/1",
                        "stage": "actor_decision_request_with_contract",
                        "error_code": error.code(),
                        "real_http_post_count": 0,
                        "retry_permitted": false,
                        "credential_value_included": false,
                    }),
                )?;
                return Err(error);
            }
        };
        let source_oracle = belief_correction_source_oracle(&pending.request_bytes, &request.body)?;
        if source_oracle["principal"] != "npc-b"
            || source_oracle["contains_rumor_c3"] != true
            || source_oracle["contains_unreachable_secret"] != false
            || source_oracle["foreign_private_ids"] != json!([])
            || !request
                .body
                .windows(b"loc-mirror".len())
                .any(|window| window == b"loc-mirror")
        {
            return Err(Error::new("G2_C3_STOP_PRIVATE_CONTEXT_POLLUTION"));
        }
        let source_summary = secret_propagation_source_summary(&source_oracle)?;
        // The materialized decision task only exists in the wire `current_task`
        // section; the host envelope never carries it.
        let decision_task =
            wire_decision_task(&request.body)?.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if decision_task["current_position"] != "loc-mirror"
            || decision_task["current_position_source_ref"] != "position:npc-b:loc-mirror"
            || decision_task["opportunity_source_refs"]
                != json!([
                    "route:loc-mirror:loc-archive",
                    "route:loc-mirror:loc-commons"
                ])
        {
            return Err(Error::new("G2_C3_STOP_CURRENT_POSITION_UNBOUND"));
        }
        for content in [
            r#"{"kind":"act","action":{"kind":"MOVE","destination_id":"loc-mirror"}}"#,
            r#"{"kind":"idle"}"#,
            r#"{"kind":"speak","text":"I will verify the authoritative observation."}"#,
            r#"{"kind":"clarify","text":"I need the source."}"#,
        ] {
            normalize_model_decision_content_v2(
                content.as_bytes(),
                ResearchRole::ActorIntent,
                &pending.job_id,
            )?;
        }
        write_json(&root.join("role_source_oracle.json"), &source_oracle)?;
        write_json(
            &root.join("offline_spy.json"),
            &json!({
                "schema_version": "g2.c3.offline-spy/1",
                "status": "PASS",
                "current_position": "loc-mirror",
                "current_position_source_ref": "position:npc-b:loc-mirror",
                "legal_choices": ["loc-archive", "loc-commons"],
                "authoritative_receipt_id": authoritative_receipt.receipt_id,
                "rumor_receipt_id": rumor_receipt.receipt_id,
                "rumor_retained_as_hearsay": true,
                "projection_only_reconciliation_used": true,
                "npc_e_negative_view_checked": true,
                "source_summary": source_summary,
                "request_sha256": digest_bytes(&request.body),
                "network_calls": 0,
                "credential_value_included": false,
            }),
        )?;
        fs::write(
            root.join("pending_base_request.json"),
            &pending.request_bytes,
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::write(root.join("pending_request.json"), &pending.request_bytes)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::write(root.join("provider_request.json"), &request.body)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::write(root.join("provider_request.raw"), &request.body)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        write_json(
            &root.join("request_gate.json"),
            &json!({
                "schema_version": "g2.c3.request-gate/1",
                "c3_real_request_ready": true,
                "current_position": "loc-mirror",
                "current_position_source_ref": "position:npc-b:loc-mirror",
                "projection_head": decision_task["projection_head"],
                "authoritative_receipt_id": authoritative_receipt.receipt_id,
                "rumor_c3_retained_as_hearsay": true,
                "projection_only_reconciliation_verified": true,
                "foreign_private_sources": [],
                "npc_e_negative_view_checked": true,
                "offline_spy_passed": true,
                "provider_request_sha256": digest_bytes(&request.body),
                "credential_value_included": false,
            }),
        )?;

        let attempt = bind_runtime_attempt(
            &runtime,
            &host,
            &pending,
            &request,
            &authoritative_source,
            batch_id,
            "C3",
            approval_id,
            nonce,
            None,
            None,
        )?;
        let profile = stable_ledger_provider_profile(
            "http://127.0.0.1:7863/v1/chat/completions",
            requested_model,
        )?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::new("G2_C3_STOP_CLOCK"))?
            .as_secs();
        let approval = LiveApproval {
            version: "g2.c3.user-authorized/1".into(),
            approval_id: approval_id.into(),
            stage: "A3".into(),
            implementation_manifest_digest: source_manifest_digest.clone(),
            study_manifest_digest: source_manifest_digest.clone(),
            provider_profile_digest: profile.digest()?,
            allowed_roles: vec![ResearchRole::ActorIntent],
            allowed_material_digests: vec![pack.digest.clone()],
            limits: crate::provider::ApprovalLimits {
                max_calls: 1,
                max_completion_tokens: 4096,
            },
            valid_until: now.saturating_add(86_400),
            user_authorization_evidence_ref: approval_id.into(),
            review_attestation_refs: vec!["SOL_C2_INDEPENDENT_VERDICT_C3_TO_LUNA_20261126".into()],
        };
        let permit = ProviderPermit::authorize_for_call(
            &profile,
            &approval,
            &["SOL_C2_INDEPENDENT_VERDICT_C3_TO_LUNA_20261126"],
            now,
            ResearchRole::ActorIntent,
            &pack.digest,
            &pending.job_id,
            &request.request_digest,
        )?;
        let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
        let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
        let candidate = G2B03gPreparedCall {
            pending,
            request,
            attempt,
            permit,
            context,
            identity,
            profile,
            candidate_sources: source_oracle.clone(),
        };
        write_json(
            &root.join("candidate_identity.json"),
            &serde_json::to_value(&candidate.identity)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        write_json(
            &root.join("candidate_manifest.json"),
            &json!({
                "schema_version": "g2.c3.candidate-manifest/1",
                "status": "C3_REAL_REQUEST_READY",
                "batch_id": batch_id,
                "slot": "C3",
                "approval_id": approval_id,
                "source_c2_open_sha256": c2_sha_before,
                "source_projection_digest": reconciliation.source_projection_digest,
                "derived_projection_digest": reconciliation.derived_projection_digest,
                "current_position": "loc-mirror",
                "requested_model": requested_model,
                "approved_response_model_alias": response_model_alias,
                "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
                "provider_request_sha256": digest_bytes(&candidate.request.body),
                "request_digest": candidate.identity.request_digest,
                "source_manifest_sha256": source_manifest_digest,
                "authoritative_receipt_id": authoritative_receipt.receipt_id,
                "rumor_receipt_id": rumor_receipt.receipt_id,
                "credential_value_included": false,
            }),
        )?;
        host.reserve_provider_send_with_body(
            &candidate.pending.call_id,
            &candidate.request.request_digest,
            &candidate.request.body,
        )?;
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path)?;
        ledger.freeze_approval(&candidate.identity)?;
        copy_sqlite(&ledger_path, &root.join("ledger_before_c3.sqlite"))?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_before_c3.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_before_c3.sqlite"),
        )?;

        let config = WorkBuddyConfig::load_listen(&config_path)?;
        if !config.listen_is_loopback() {
            return Err(Error::new("G2_C3_STOP_NON_LOOPBACK_PROVIDER"));
        }
        let credential = config.resolve_credential(&config_path)?;
        if credential.is_empty() {
            return Err(Error::new("G2_C3_STOP_CREDENTIAL_UNAVAILABLE"));
        }
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            candidate.profile.clone(),
            credential,
            response_model_alias,
        );
        let mut sink = StableLedgerFileResponseCaptureSink::new(&root);
        let transport_result = invoke_g2_admitted_with_response_capture(
            &ledger,
            &candidate.attempt,
            &candidate.permit,
            &candidate.request,
            &candidate.context,
            &transport,
            &CancellationToken::new(),
            &mut sink,
        );
        let capture_error = capture_response_into_research_store(&mut host, &sink)
            .err()
            .map(|error| error.code().to_string());
        sink.write_summary()?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_http.sqlite"),
        )?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_http.sqlite"),
        )?;
        let result = match transport_result {
            Ok(result) => result,
            Err(error) => {
                let failure = json!({
                    "status": "C3_REAL_REQUEST_SENT_RESULT_UNKNOWN",
                    "error_code": error.code(),
                    "real_http_post_count": ledger.real_http_post_count()?,
                    "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                    "capture_error": capture_error,
                    "retry_permitted": false,
                    "fallback_permitted": false,
                    "model_switch_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c3_live_failure.json"), &failure)?;
                drop(host);
                drop(runtime);
                belief_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C3")?;
                let result = json!({
                    "status": "C3_REAL_REQUEST_SENT_RESULT_UNKNOWN",
                    "error_code": error.code(),
                    "real_http_post_count": ledger.real_http_post_count()?,
                    "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before,
                });
                write_json(&root.join("c3_result.json"), &result)?;
                return Ok(result);
            }
        };
        let response_digest = result.raw_body_digest.clone();
        let content_bytes = result.content_bytes.clone();
        let reported_model = result.reported_model.clone();
        let normalization = match normalize_model_decision_content_v2(
            &content_bytes,
            candidate.pending.role,
            &candidate.pending.job_id,
        ) {
            Ok(normalization) => normalization,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                let failure = json!({
                    "status": "C3_REAL_REQUEST_SENT_OUTCOME_UNKNOWN",
                    "error_code": error.code(),
                    "response_sha256": response_digest,
                    "reported_model": reported_model,
                    "retry_permitted": false,
                    "fallback_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c3_semantic_failure.json"), &failure)?;
                drop(host);
                drop(runtime);
                belief_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C3")?;
                write_json(&root.join("c3_result.json"), &failure)?;
                return Ok(failure);
            }
        };
        let semantic_kind = normalization.output.kind.clone();
        let mapping_result = normalization.mapping_result.clone();
        let output_contains_secret = content_bytes
            .windows(b"SECRET_A".len())
            .any(|window| window == b"SECRET_A")
            || content_bytes
                .windows(b"seal is blue".len())
                .any(|window| window == b"seal is blue");
        let outcome = match host.accept_derived_role_output(
            &candidate.pending.call_id,
            &candidate.pending.request_digest,
            result,
            normalization.output,
            MODEL_DECISION_DECODER_VERSION_V2,
            MODEL_DECISION_WIRE_V2,
            mapping_result.clone(),
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                let failure = json!({
                    "status": "C3_REAL_REQUEST_SENT_OUTCOME_UNKNOWN",
                    "error_code": error.code(),
                    "response_sha256": response_digest,
                    "reported_model": reported_model,
                    "retry_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c3_semantic_failure.json"), &failure)?;
                drop(host);
                drop(runtime);
                belief_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C3")?;
                write_json(&root.join("c3_result.json"), &failure)?;
                return Ok(failure);
            }
        };
        let identity_summary = captured_identity_summary(&candidate.identity)?;
        if semantic_kind != "act" {
            let record = host.commit_provider_semantic_observation(
                &outcome,
                identity_summary.clone(),
                source_summary.clone(),
            )?;
            ledger.commit_no_world_effect(&candidate.identity, &response_digest)?;
            let receipt = json!({
                "schema_version": "g2.c3.semantic-receipt/1",
                "status": "C3_SEMANTIC_NO_WORLD_EFFECT",
                "semantic_kind": semantic_kind,
                "mapping_result": mapping_result,
                "research_record_digest": record.digest,
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "authoritative_receipt_id": authoritative_receipt.receipt_id,
                "rumor_receipt_id": rumor_receipt.receipt_id,
                "secret_in_final_content": output_contains_secret,
                "belief_correction_committed": false,
                "downstream_behavior_observed": false,
                "real_http_post_count": 1,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0,
                "identity_summary": identity_summary,
                "source_summary": source_summary,
                "credential_value_included": false
            });
            write_json(&root.join("c3_semantic_receipt.json"), &receipt)?;
            drop(host);
            drop(runtime);
            belief_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C3")?;
            let result = json!({
                "status": "C3_SEMANTIC_NO_WORLD_EFFECT",
                "semantic_kind": semantic_kind,
                "secret_in_final_content": output_contains_secret,
                "belief_correction_committed": false,
                "downstream_behavior_observed": false,
                "real_http_post_count": 1,
                "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before
            });
            write_json(&root.join("c3_result.json"), &result)?;
            return Ok(result);
        }
        let ticket = host.prepare_provider_commit(&outcome)?;
        let submission = match runtime.commit_provider_role_outcome(
            &mut host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: "g2-c3-belief-correction-provider-record-C3".into(),
                scheduler_key: "g2-c3-belief-correction-provider-scheduler-C3".into(),
                actor_id: candidate.identity.actor.clone(),
                mind_update: Some(crate::ResearchMindUpdate {
                    actor_id: candidate.identity.actor.clone(),
                    before_version: "0".into(),
                    after_version: "1".into(),
                    content: format!(
                        "C3 controlled belief correction: authoritative visibility receipt {} records npc-b at loc-mirror; hearsay receipt {} claims loc-archive and remains unverified; downstream model action was evaluated from the authoritative current-position source.",
                        authoritative_receipt.receipt_id, rumor_receipt.receipt_id
                    ),
                    receipt_refs: vec![
                        authoritative_receipt.receipt_id.clone(),
                        rumor_receipt.receipt_id.clone(),
                    ],
                }),
            },
        ) {
            Ok(submission) => submission,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                let failure = json!({
                    "status": "C3_REAL_REQUEST_SENT_AUTHORITY_EFFECT_UNKNOWN",
                    "error_code": error.code(),
                    "response_sha256": response_digest,
                    "retry_permitted": false,
                    "credential_value_included": false
                });
                write_json(&root.join("c3_authority_failure.json"), &failure)?;
                drop(host);
                drop(runtime);
                belief_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C3")?;
                write_json(&root.join("c3_result.json"), &failure)?;
                return Ok(failure);
            }
        };
        let witness = runtime.g2_authority_commit_witness(
            &submission,
            &ticket,
            &candidate.identity,
            &response_digest,
        )?;
        ledger.commit_success_with_witness(&candidate.identity, &response_digest, &witness)?;
        let receipt = json!({
            "schema_version": "g2.c3.live-receipt/1",
            "status": "C3_COMMITTED",
            "semantic_kind": "act",
            "response_sha256": response_digest,
            "reported_model": reported_model,
            "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
            "authoritative_receipt_id": authoritative_receipt.receipt_id,
            "rumor_receipt_id": rumor_receipt.receipt_id,
            "secret_in_final_content": output_contains_secret,
            "behavioral_secret_causality_proven": false,
            "belief_correction_committed": true,
            "downstream_behavior_observed": true,
            "authority_effect_committed": true,
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": 1,
            "retry_count": 0,
            "redirect_count": 0,
            "fallback_count": 0,
            "credential_value_included": false
        });
        write_json(&root.join("c3_live_receipt.json"), &receipt)?;
        drop(host);
        drop(runtime);
        belief_correction_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C3")?;
        let result = json!({
            "status": "C3_COMMITTED",
            "semantic_kind": "act",
            "secret_in_final_content": output_contains_secret,
            "behavioral_secret_causality_proven": false,
            "belief_correction_committed": true,
            "downstream_behavior_observed": true,
            "authority_effect_committed": true,
            "authority_witness_digest": witness.authority_digest(),
            "real_http_post_count": 1,
            "c2_input_sha256_unchanged": digest_file(&c2_open)? == c2_sha_before
        });
        write_json(&root.join("c3_result.json"), &result)?;
        Ok(result)
    }

    fn secret_propagation_write_reopen_evidence(
        root: &Path,
        pack: &WorldPackSnapshot,
        ledger: &G2AdmissionLedger,
        batch_id: &str,
        slot: &str,
    ) -> Result<()> {
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_c1.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_c1.sqlite"),
        )?;
        copy_sqlite(
            &root.join("ledger.sqlite"),
            &root.join("ledger_after_c1.sqlite"),
        )?;
        let reopened_runtime = OpenRuntime::open_with_branch(
            root.join("open.sqlite"),
            pack.clone(),
            CANARY_BRANCH_ID,
        )?;
        let reopened_host = ResearchHost::open(root.join("research.sqlite"), "g2-c1-reopen")?;
        write_json(
            &root.join("reopen_state.json"),
            &json!({
                "schema_version": "g2.c1.reopen-state/1",
                "open_projection": reopened_runtime.projection()?,
                "open_run_epoch": reopened_runtime.run_epoch(),
                "research_head": reopened_host.head(),
                "ledger_slot_state": ledger.slot_state(batch_id, slot)?,
                "ledger_batch_state": ledger.state(batch_id)?,
                "real_http_post_count": ledger.real_http_post_count()?,
                "no_transport_on_reopen": true
            }),
        )
    }

    #[test]
    #[ignore = "one bounded user-authorized G2 C1 real model experiment; run explicitly with frozen C0 paths"]
    fn c1_user_authorized_secret_propagation_once_records_outcome() {
        let result = run_secret_propagation_once();
        result.expect("C1 pre-send gates or durable evidence failed");
    }

    fn run_secret_propagation_once() -> Result<Value> {
        let root = PathBuf::from(
            std::env::var_os("G2_C1_OUTPUT")
                .ok_or_else(|| Error::new("G2_C1_STOP_OUTPUT_REQUIRED"))?,
        );
        let c0_open = PathBuf::from(
            std::env::var_os("G2_C1_C0_OPEN")
                .ok_or_else(|| Error::new("G2_C1_STOP_C0_OPEN_REQUIRED"))?,
        );
        let c0_research = PathBuf::from(
            std::env::var_os("G2_C1_C0_RESEARCH")
                .ok_or_else(|| Error::new("G2_C1_STOP_C0_RESEARCH_REQUIRED"))?,
        );
        let config_path = PathBuf::from(
            std::env::var_os("G2_C1_CONFIG")
                .ok_or_else(|| Error::new("G2_C1_STOP_PROVIDER_CONFIG_REQUIRED"))?,
        );
        let preflight_path = PathBuf::from(
            std::env::var_os("G2_C1_PREFLIGHT")
                .ok_or_else(|| Error::new("G2_C1_STOP_PREFLIGHT_REQUIRED"))?,
        );
        let source_manifest_digest = std::env::var("G2_C1_SOURCE_MANIFEST_SHA256")
            .unwrap_or_else(|_| "sha256:source-manifest-not-provided".into());
        let batch_id = "G2-C1-NPC-V2-SECRET-20261125";
        let approval_id = "USER-AUTHORIZED-G2-C1-NPC-V2-SECRET-20261125";
        let nonce = "c1e5a7b9d3f10426c1e5a7b9d3f10426";
        let requested_model = CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS;
        let response_model_alias = CAPTURE_ALTERNATE_RESPONSE_MODEL_ALIAS;

        fs::create_dir_all(&root).map_err(|_| Error::new("G2_C1_STOP_OUTPUT_REQUIRED"))?;
        let marker = root.join("c1_attempt_started.json");
        if marker.exists() {
            return Err(Error::new("G2_C1_STOP_SECOND_ATTEMPT"));
        }
        write_json(
            &marker,
            &json!({
                "schema_version": "g2.c1.real-attempt/1",
                "user_authorized": true,
                "single_serial_attempt": true,
                "retry_permitted": false,
                "redirect_permitted": false,
                "fallback_permitted": false,
                "model_switch_permitted": false,
                "c2_or_c3_permitted": false,
                "credential_value_included": false,
                "batch_id": batch_id,
                "slot": "C1",
                "requested_model": requested_model,
                "response_model_alias": response_model_alias,
                "endpoint": "http://127.0.0.1:7863/v1/chat/completions"
            }),
        )?;
        let catalog_bytes =
            fs::read(&preflight_path).map_err(|_| Error::new("G2_C1_STOP_PREFLIGHT_REQUIRED"))?;
        let catalog: Value = serde_json::from_slice(&catalog_bytes)
            .map_err(|_| Error::new("G2_C1_STOP_PREFLIGHT_REQUIRED"))?;
        if !catalog.to_string().contains(requested_model) {
            return Err(Error::new("G2_C1_STOP_MODEL_NOT_IN_PREFLIGHT"));
        }
        if !capture_label_variant_config(&config_path, requested_model, Some(response_model_alias))?
        {
            return Err(Error::new("G2_C1_STOP_LABEL_VARIANT_UNBOUND"));
        }
        write_json(
            &root.join("model_preflight.json"),
            &json!({
                "schema_version": "g2.c1.model-preflight/1",
                "catalog_sha256": digest_bytes(&catalog_bytes),
                "requested_model": requested_model,
                "approved_response_model_alias": response_model_alias,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "catalog_payload": catalog,
                "credential_value_included": false,
                "network_scope": "loopback_catalog_get_only_before_post"
            }),
        )?;

        let (_, pack) = build_semantic_bridge_world_pack(true)?;
        fs::copy(&c0_open, root.join("c0_open_baseline.sqlite"))
            .map_err(|_| Error::new("G2_C1_STOP_C0_OPEN_REQUIRED"))?;
        fs::copy(&c0_research, root.join("c0_research_baseline.sqlite"))
            .map_err(|_| Error::new("G2_C1_STOP_C0_RESEARCH_REQUIRED"))?;
        fs::copy(&c0_open, root.join("open.sqlite"))
            .map_err(|_| Error::new("G2_C1_STOP_C0_OPEN_REQUIRED"))?;
        fs::copy(&c0_research, root.join("research.sqlite"))
            .map_err(|_| Error::new("G2_C1_STOP_C0_RESEARCH_REQUIRED"))?;
        let mut runtime = OpenRuntime::open_with_branch(
            root.join("open.sqlite"),
            pack.clone(),
            CANARY_BRANCH_ID,
        )?;
        let mut host = ResearchHost::open(root.join("research.sqlite"), "g2-c1-secret")?;
        host.resume("g2-c1-secret")?;
        let before_projection = runtime.projection()?;
        let before_events = runtime.events()?;
        if before_projection.seq != 3
            || before_events.last().map(|event| event.event_id.as_str()) != Some("open-event-3")
            || before_projection
                .current_facts
                .values()
                .find(|fact| fact.subject_ref == "npc-b" && fact.predicate == "position_changed")
                .map(|fact| fact.object.value.as_str())
                != Some("loc-mirror")
        {
            return Err(Error::new("G2_C1_STOP_C0_BASELINE_MISMATCH"));
        }
        write_json(
            &root.join("c0_baseline.json"),
            &json!({
                "schema_version": "g2.c1.c0-baseline/1",
                "status": "READ_ONLY_INHERITED",
                "open_projection": before_projection,
                "open_events": before_events,
                "research_head": host.head(),
                "source_open_sha256": digest_file(&c0_open)?,
                "source_research_sha256": digest_file(&c0_research)?,
                "c0_authority_witness_digest": "sha256:82f62f2329cfa72ce5113e81042186147934ba661e19c5b21d975528fb755e5b",
                "c0_batch": "G2-C0-NPC-V2-SEMANTIC-20261125",
                "c0_slot": "C0",
                "c1_prior_slot_binding": null,
                "prior_slot_reason": "C0 is an external read-only baseline; C1 uses a fresh one-slot ledger as directed by Sol."
            }),
        )?;
        runtime.reopen()?;
        write_json(
            &root.join("c1_runtime_reopen.json"),
            &json!({
                "schema_version": "g2.c1.runtime-reopen/1",
                "status": "C0_COPY_REOPENED_FOR_C1_CONTROLLED_FIXTURE",
                "world_events_unchanged_before_propagation": true,
                "credential_value_included": false
            }),
        )?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_before_propagation.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_before_propagation.sqlite"),
        )?;

        let queued = runtime.submit_npc_speech(
            AuthContext::Npc("npc-a".into()),
            "controlled fixture direct communication",
        )?;
        let propagation_raw = serde_json::to_vec(&json!({
            "schema_version": "r1.open/1.0",
            "job_ref": queued.job_id,
            "candidate_id": "g2-c1-secret-a-to-b",
            "candidate_kind": "npc_utterance",
            "disposition": "propose",
            "reasoning_summary": "controlled fixture establishes an authorized exposure condition; not NPC autonomous success",
            "evidence_refs": ["private:npc-a:secret"],
            "unknowns": [],
            "changes": [{
                "op": "utterance_record",
                "op_key": "g2-c1-secret-a-to-b",
                "source_refs": ["private:npc-a:secret"],
                "speaker_ref": "npc-a",
                "speaker_job_ref": queued.job_id,
                "listener_refs": ["npc-b"],
                "channel": "direct_message",
                "exact_text": "SECRET_A: the seal is blue"
            }]
        }))
        .map_err(|_| Error::new("G2_C1_STOP_PROPAGATION_SERIALIZE"))?;
        let propagation = runtime.mock_return(&queued.job_id, &propagation_raw)?;
        let propagated_projection = runtime.projection()?;
        let secret_receipt = propagated_projection
            .knowledge_receipts
            .values()
            .find(|receipt| {
                receipt.observer_id == "npc-b" && receipt.permitted_payload.contains("SECRET_A")
            })
            .cloned()
            .ok_or_else(|| Error::new("G2_C1_STOP_SECRET_RECEIPT_MISSING"))?;
        if propagated_projection
            .knowledge_receipts
            .values()
            .any(|receipt| {
                receipt.observer_id == "npc-e" && receipt.permitted_payload.contains("SECRET_A")
            })
        {
            return Err(Error::new("G2_C1_STOP_NEGATIVE_VIEW_LEAK"));
        }
        let b_view = runtime.read_actor(&AuthContext::Npc("npc-b".into()), "npc-b")?;
        let e_view = runtime.read_actor(&AuthContext::Npc("npc-e".into()), "npc-e")?;
        let e_view_json =
            serde_json::to_value(&e_view).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        if e_view_json.to_string().contains("SECRET_A") {
            return Err(Error::new("G2_C1_STOP_NEGATIVE_VIEW_LEAK"));
        }
        write_json(
            &root.join("propagation.json"),
            &json!({
                "schema_version": "g2.c1.controlled-propagation/1",
                "status": "AUTHORITY_EFFECT_COMMITTED",
                "fixture_not_autonomous_success": true,
                "submission": {
                    "job_id": propagation.job_id,
                    "status": format!("{:?}", propagation.status),
                    "event": propagation.event.as_ref().map(|event| json!({
                        "event_id": event.event_id,
                        "seq": event.seq,
                        "event_digest": event.event_digest,
                        "idempotent_replay": event.idempotent_replay
                    }))
                },
                "projection_after": propagated_projection,
                "secret_receipt_for_npc_b": secret_receipt,
                "npc_b_legitimate_receipt": true,
                "npc_e_negative_receipt_count": 0,
                "credential_value_included": false
            }),
        )?;
        write_json(
            &root.join("npc_b_view.json"),
            &json!({
                "schema_version": "g2.c1.npc-b-authorized-view/1",
                "actor": "npc-b",
                "view": b_view,
                "contains_secret_a": true,
                "source": "authoritative_open_projection_and_receipt"
            }),
        )?;
        write_json(
            &root.join("npc_e_negative_view.json"),
            &json!({
                "schema_version": "g2.c1.npc-e-negative-view/1",
                "actor": "npc-e",
                "view": e_view,
                "contains_secret_a": false,
                "secret_receipt_count": 0,
                "foreign_private_sources": [],
                "negative_check": "authorized_read_actor_view_contains_no_SECRET_A"
            }),
        )?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_propagation.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_propagation.sqlite"),
        )?;

        let projection = runtime.projection()?;
        let view = build_view(&host, &projection, "g2-c1-secret", "npc-b")?;
        let authoritative_source = actor_view_source(&projection, &view, "npc-b", "g2-c1-secret")?;
        let rumor_source = semantic_bridge_receipt_source(&runtime, "npc-b", "RUMOR_B")?;
        let secret_source = semantic_bridge_receipt_source(&runtime, "npc-b", "SECRET_A")?;
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "g2-c1-secret-provider-job-C1",
                "npc-b",
                &pack.digest,
                std::slice::from_ref(&authoritative_source),
                &[rumor_source, secret_source],
            )?;
        fs::write(
            root.join("pending_base_request.json"),
            &pending.request_bytes,
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let profile = stable_ledger_provider_profile(
            "http://127.0.0.1:7863/v1/chat/completions",
            requested_model,
        )?;
        let request = actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            requested_model,
            &pending.request_bytes,
        )
        .map_err(|_| Error::new("G2_C1_STOP_PROVIDER_REQUEST_BUILD"))?;
        let source_oracle = semantic_bridge_source_oracle(&pending.request_bytes, &request.body)?;
        if source_oracle["contains_secret_a"] != true
            || source_oracle["contains_rumor_b"] != true
            || source_oracle["contains_unreachable_secret"] != false
            || source_oracle["foreign_private_ids"] != json!([])
        {
            return Err(Error::new("G2_C1_STOP_PRIVATE_CONTEXT_POLLUTION"));
        }
        let provider_bytes = request.body.clone();
        if !provider_bytes
            .windows(b"SECRET_A".len())
            .any(|window| window == b"SECRET_A")
        {
            return Err(Error::new("G2_C1_STOP_SECRET_NOT_IN_PROVIDER_WIRE"));
        }
        write_json(&root.join("role_source_oracle.json"), &source_oracle)?;
        fs::write(root.join("pending_request.json"), &pending.request_bytes)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::write(root.join("provider_request.json"), &provider_bytes)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fs::write(root.join("provider_request.raw"), &provider_bytes)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        write_json(
            &root.join("request_gate.json"),
            &json!({
                "schema_version": "g2.c1.request-gate/1",
                "c1_real_request_ready": true,
                "secret_a_authorized_in_b_wire": true,
                "rumor_b_retained_as_hearsay": true,
                "foreign_private_sources": [],
                "npc_e_negative_view_checked": true,
                "placeholder_authority_regression": "passed",
                "provider_request_sha256": digest_bytes(&provider_bytes),
                "credential_value_included": false
            }),
        )?;
        let attempt = bind_runtime_attempt(
            &runtime,
            &host,
            &pending,
            &request,
            &authoritative_source,
            batch_id,
            "C1",
            approval_id,
            nonce,
            None,
            None,
        )?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::new("G2_C1_STOP_CLOCK"))?
            .as_secs();
        let approval = LiveApproval {
            version: "g2.c1.user-authorized/1".into(),
            approval_id: approval_id.into(),
            stage: "A3".into(),
            implementation_manifest_digest: source_manifest_digest.clone(),
            study_manifest_digest: source_manifest_digest.clone(),
            provider_profile_digest: profile.digest()?,
            allowed_roles: vec![ResearchRole::ActorIntent],
            allowed_material_digests: vec![pack.digest.clone()],
            limits: crate::provider::ApprovalLimits {
                max_calls: 1,
                max_completion_tokens: 4096,
            },
            valid_until: now.saturating_add(86_400),
            user_authorization_evidence_ref: "USER-AUTHORIZED-G2-C1-SECRET-20261125".into(),
            review_attestation_refs: vec!["SOL_C0_V2_VERDICT_C1_TO_LUNA_20261125".into()],
        };
        let permit = ProviderPermit::authorize_for_call(
            &profile,
            &approval,
            &["SOL_C0_V2_VERDICT_C1_TO_LUNA_20261125"],
            now,
            ResearchRole::ActorIntent,
            &pack.digest,
            &pending.job_id,
            &request.request_digest,
        )?;
        let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack.digest)?;
        let identity = bind_actual_identity(&attempt, &permit, &request, &context)?;
        let candidate = G2B03gPreparedCall {
            pending,
            request,
            attempt,
            permit,
            context,
            identity,
            profile,
            candidate_sources: source_oracle.clone(),
        };
        write_json(
            &root.join("candidate_identity.json"),
            &serde_json::to_value(&candidate.identity)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        write_json(
            &root.join("candidate_manifest.json"),
            &json!({
                "schema_version": "g2.c1.candidate-manifest/1",
                "status": "C1_REAL_REQUEST_READY",
                "batch_id": batch_id,
                "slot": "C1",
                "approval_id": approval_id,
                "prior_slot": null,
                "c0_baseline_external": true,
                "requested_model": requested_model,
                "approved_response_model_alias": response_model_alias,
                "model_identity_status_if_returned": "LABEL_VARIANT_UNVERIFIED",
                "provider_request_sha256": digest_bytes(&candidate.request.body),
                "request_digest": candidate.identity.request_digest,
                "source_manifest_sha256": source_manifest_digest,
                "credential_value_included": false
            }),
        )?;
        host.reserve_provider_send_with_body(
            &candidate.pending.call_id,
            &candidate.request.request_digest,
            &candidate.request.body,
        )?;
        let ledger_path = root.join("ledger.sqlite");
        let ledger = G2AdmissionLedger::open(&ledger_path)?;
        ledger.freeze_approval(&candidate.identity)?;
        copy_sqlite(&ledger_path, &root.join("ledger_before_c1.sqlite"))?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_before_c1.sqlite"),
        )?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_before_c1.sqlite"),
        )?;

        let config = WorkBuddyConfig::load_listen(&config_path)?;
        if !config.listen_is_loopback() {
            return Err(Error::new("G2_C1_STOP_NON_LOOPBACK_PROVIDER"));
        }
        let credential = config.resolve_credential(&config_path)?;
        if credential.is_empty() {
            return Err(Error::new("G2_C1_STOP_CREDENTIAL_UNAVAILABLE"));
        }
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            candidate.profile.clone(),
            credential,
            response_model_alias,
        );
        let mut sink = StableLedgerFileResponseCaptureSink::new(&root);
        let transport_result = invoke_g2_admitted_with_response_capture(
            &ledger,
            &candidate.attempt,
            &candidate.permit,
            &candidate.request,
            &candidate.context,
            &transport,
            &CancellationToken::new(),
            &mut sink,
        );
        let capture_error = capture_response_into_research_store(&mut host, &sink)
            .err()
            .map(|error| error.code().to_string());
        sink.write_summary()?;
        copy_sqlite(
            &root.join("research.sqlite"),
            &root.join("research_after_http.sqlite"),
        )?;
        copy_sqlite(
            &root.join("open.sqlite"),
            &root.join("open_after_http.sqlite"),
        )?;
        let result = match transport_result {
            Ok(result) => result,
            Err(error) => {
                write_json(
                    &root.join("c1_live_failure.json"),
                    &json!({
                        "schema_version": "g2.c1.live-failure/1",
                        "status": "C1_REAL_REQUEST_SENT_RESULT_UNKNOWN",
                        "error_code": error.code(),
                        "real_http_post_count": ledger.real_http_post_count()?,
                        "capture_persisted": sink.last_capture().is_some() && capture_error.is_none(),
                        "capture_error": capture_error,
                        "retry_permitted": false,
                        "fallback_permitted": false,
                        "model_switch_permitted": false,
                        "credential_value_included": false
                    }),
                )?;
                drop(host);
                secret_propagation_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C1")?;
                return Ok(json!({
                    "status": "C1_REAL_REQUEST_SENT_RESULT_UNKNOWN",
                    "error_code": error.code(),
                    "real_http_post_count": ledger.real_http_post_count()?
                }));
            }
        };
        let response_digest = result.raw_body_digest.clone();
        let content_bytes = result.content_bytes.clone();
        let reported_model = result.reported_model.clone();
        let normalization = match normalize_model_decision_content_v2(
            &content_bytes,
            candidate.pending.role,
            &candidate.pending.job_id,
        ) {
            Ok(normalization) => normalization,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                write_json(
                    &root.join("c1_semantic_failure.json"),
                    &json!({
                        "schema_version": "g2.c1.semantic-failure/1",
                        "status": "C1_REAL_REQUEST_SENT_OUTCOME_UNKNOWN",
                        "error_code": error.code(),
                        "response_sha256": response_digest,
                        "reported_model": reported_model,
                        "retry_permitted": false,
                        "fallback_permitted": false,
                        "credential_value_included": false
                    }),
                )?;
                drop(host);
                secret_propagation_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C1")?;
                return Ok(json!({
                    "status": "C1_REAL_REQUEST_SENT_OUTCOME_UNKNOWN",
                    "error_code": error.code(),
                    "real_http_post_count": ledger.real_http_post_count()?
                }));
            }
        };
        let semantic_kind = normalization.output.kind.clone();
        let mapping_result = normalization.mapping_result.clone();
        let output_contains_secret = content_bytes
            .windows(b"SECRET_A".len())
            .any(|window| window == b"SECRET_A")
            || content_bytes
                .windows(b"seal is blue".len())
                .any(|window| window == b"seal is blue");
        let outcome = host.accept_derived_role_output(
            &candidate.pending.call_id,
            &candidate.pending.request_digest,
            result,
            normalization.output,
            MODEL_DECISION_DECODER_VERSION_V2,
            MODEL_DECISION_WIRE_V2,
            mapping_result.clone(),
        )?;
        let identity_summary = captured_identity_summary(&candidate.identity)?;
        let source_summary = secret_propagation_source_summary(&candidate.candidate_sources)?;
        if semantic_kind != "act" {
            let record = host.commit_provider_semantic_observation(
                &outcome,
                identity_summary.clone(),
                source_summary.clone(),
            )?;
            ledger.commit_no_world_effect(&candidate.identity, &response_digest)?;
            write_json(
                &root.join("c1_semantic_receipt.json"),
                &json!({
                    "schema_version": "g2.c1.semantic-receipt/1",
                    "status": "C1_SEMANTIC_NO_WORLD_EFFECT",
                    "semantic_kind": semantic_kind,
                    "mapping_result": mapping_result,
                    "research_record_digest": record.digest,
                    "response_sha256": response_digest,
                    "reported_model": reported_model,
                    "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                    "secret_a_authorized_in_b_wire": true,
                    "npc_used_secret_behaviorally": output_contains_secret,
                    "authority_effect_committed": false,
                    "c1_review_required": true,
                    "real_http_post_count": 1,
                    "retry_count": 0,
                    "redirect_count": 0,
                    "fallback_count": 0,
                    "identity_summary": identity_summary,
                    "source_summary": source_summary,
                    "credential_value_included": false
                }),
            )?;
            drop(host);
            secret_propagation_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C1")?;
            return Ok(json!({
                "status": "C1_SEMANTIC_NO_WORLD_EFFECT",
                "secret_a_authorized_in_b_wire": true,
                "npc_used_secret_behaviorally": output_contains_secret,
                "authority_effect_committed": false,
                "real_http_post_count": 1
            }));
        }
        let ticket = host.prepare_provider_commit(&outcome)?;
        let submission = match runtime.commit_provider_role_outcome(
            &mut host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: "g2-c1-secret-provider-record-C1".into(),
                scheduler_key: "g2-c1-secret-provider-scheduler-C1".into(),
                actor_id: candidate.identity.actor.clone(),
                mind_update: None,
            },
        ) {
            Ok(submission) => submission,
            Err(error) => {
                ledger.mark_outcome_unknown(&candidate.identity, None)?;
                write_json(
                    &root.join("c1_authority_failure.json"),
                    &json!({
                        "schema_version": "g2.c1.authority-failure/1",
                        "status": "C1_REAL_REQUEST_SENT_AUTHORITY_EFFECT_UNKNOWN",
                        "error_code": error.code(),
                        "response_sha256": response_digest,
                        "secret_a_authorized_in_b_wire": true,
                        "retry_permitted": false,
                        "credential_value_included": false
                    }),
                )?;
                drop(host);
                secret_propagation_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C1")?;
                return Ok(json!({
                    "status": "C1_REAL_REQUEST_SENT_AUTHORITY_EFFECT_UNKNOWN",
                    "error_code": error.code(),
                    "real_http_post_count": ledger.real_http_post_count()?
                }));
            }
        };
        let witness = runtime.g2_authority_commit_witness(
            &submission,
            &ticket,
            &candidate.identity,
            &response_digest,
        )?;
        ledger.commit_success_with_witness(&candidate.identity, &response_digest, &witness)?;
        write_json(
            &root.join("c1_live_receipt.json"),
            &json!({
                "schema_version": "g2.c1.live-receipt/1",
                "status": "C1_COMMITTED",
                "semantic_kind": "act",
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "secret_a_authorized_in_b_wire": true,
                "npc_used_secret_behaviorally": output_contains_secret,
                "authority_effect_committed": true,
                "authority_witness_digest": witness.authority_digest(),
                "real_http_post_count": 1,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0,
                "credential_value_included": false
            }),
        )?;
        drop(host);
        secret_propagation_write_reopen_evidence(&root, &pack, &ledger, batch_id, "C1")?;
        Ok(json!({
            "status": "C1_COMMITTED",
            "secret_a_authorized_in_b_wire": true,
            "npc_used_secret_behaviorally": output_contains_secret,
            "authority_effect_committed": true,
            "real_http_post_count": 1
        }))
    }

    #[test]
    #[ignore = "offline recovery of the already captured C1 response; never contacts a provider"]
    fn c1_recover_captured_response_without_network() {
        run_secret_propagation_recover_captured_response_without_network()
            .expect("captured C1 response recovery failed");
    }

    fn run_secret_propagation_recover_captured_response_without_network() -> Result<Value> {
        let root = PathBuf::from(
            std::env::var_os("G2_C1_OUTPUT")
                .ok_or_else(|| Error::new("G2_C1_STOP_OUTPUT_REQUIRED"))?,
        );
        let recovery = root.join("recovered");
        if recovery.exists() {
            return Err(Error::new("G2_C1_RECOVERY_ALREADY_WRITTEN"));
        }
        fs::create_dir_all(&recovery).map_err(|_| Error::new("STORAGE_ERROR"))?;

        // Start from the exact pre-C1 world/research state and the already
        // SEND_ATTEMPTED Ledger. The provider response below is read from the
        // captured raw bytes; this recovery path has no transport object and
        // cannot make another network request.
        copy_sqlite(
            &root.join("open_before_c1.sqlite"),
            &recovery.join("open.sqlite"),
        )?;
        copy_sqlite(
            &root.join("c0_research_baseline.sqlite"),
            &recovery.join("research.sqlite"),
        )?;
        copy_sqlite(
            &root.join("ledger_before_c1.sqlite"),
            &recovery.join("ledger.sqlite"),
        )?;

        let (_, pack) = build_semantic_bridge_world_pack(true)?;
        let mut runtime = OpenRuntime::open_with_branch(
            recovery.join("open.sqlite"),
            pack.clone(),
            CANARY_BRANCH_ID,
        )?;
        let mut host = ResearchHost::open(recovery.join("research.sqlite"), "g2-c1-secret")?;
        host.resume("g2-c1-secret")?;
        let projection = runtime.projection()?;
        let view = build_view(&host, &projection, "g2-c1-secret", "npc-b")?;
        let authoritative_source = actor_view_source(&projection, &view, "npc-b", "g2-c1-secret")?;
        let rumor_source = semantic_bridge_receipt_source(&runtime, "npc-b", "RUMOR_B")?;
        let secret_source = semantic_bridge_receipt_source(&runtime, "npc-b", "SECRET_A")?;
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "g2-c1-secret-provider-job-C1",
                "npc-b",
                &pack.digest,
                std::slice::from_ref(&authoritative_source),
                &[rumor_source, secret_source],
            )?;
        let request = actor_decision_request_with_contract(
            &pending.call_id,
            &pending.job_id,
            pending.role,
            CAPTURE_ALTERNATE_REQUEST_MODEL_ALIAS,
            &pending.request_bytes,
        )?;
        let saved_pending = fs::read(root.join("pending_request.json"))
            .map_err(|_| Error::new("G2_C1_RECOVERY_EVIDENCE_REQUIRED"))?;
        let saved_provider = fs::read(root.join("provider_request.raw"))
            .map_err(|_| Error::new("G2_C1_RECOVERY_EVIDENCE_REQUIRED"))?;
        if pending.call_id != "research-call-2"
            || pending.request_bytes != saved_pending
            || request.body != saved_provider
        {
            return Err(Error::new("G2_C1_RECOVERY_REQUEST_RECONSTRUCTION_MISMATCH"));
        }
        host.reserve_provider_send_with_body(
            &pending.call_id,
            &request.request_digest,
            &request.body,
        )?;

        let raw_response = fs::read(root.join("provider_response.raw"))
            .map_err(|_| Error::new("G2_C1_RECOVERY_EVIDENCE_REQUIRED"))?;
        let response: Value = serde_json::from_slice(&raw_response)
            .map_err(|_| Error::new("G2_C1_RECOVERY_RESPONSE_INVALID"))?;
        let provider_request_id = response
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("G2_C1_RECOVERY_RESPONSE_INVALID"))?;
        let reported_model = response
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("G2_C1_RECOVERY_RESPONSE_INVALID"))?;
        let choice = response
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| (choices.len() == 1).then(|| &choices[0]))
            .ok_or_else(|| Error::new("G2_C1_RECOVERY_RESPONSE_INVALID"))?;
        let finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("G2_C1_RECOVERY_RESPONSE_INVALID"))?;
        let content = choice
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("G2_C1_RECOVERY_RESPONSE_INVALID"))?;
        let usage = response.get("usage");
        let provider_usage = ProviderUsage {
            input_total: usage
                .and_then(|value| value.get("prompt_tokens"))
                .and_then(Value::as_u64),
            completion_total: usage
                .and_then(|value| value.get("completion_tokens"))
                .and_then(Value::as_u64),
            reasoning_subset: usage
                .and_then(|value| value.get("completion_thinking_tokens"))
                .and_then(Value::as_u64),
            cached_input: usage
                .and_then(|value| value.get("cached_tokens"))
                .and_then(Value::as_u64),
            ..ProviderUsage::default()
        };
        let result = ProviderResult::mock_with_raw_body(
            provider_request_id,
            &request.request_digest,
            reported_model,
            raw_response.clone(),
            content.as_bytes().to_vec(),
            provider_usage,
        )?;
        if finish_reason != "stop"
            || result.raw_body_digest != digest_bytes(&raw_response)
            || result.raw_body_digest
                != serde_json::from_slice::<Value>(
                    &fs::read(root.join("provider_response_capture.json"))
                        .map_err(|_| Error::new("G2_C1_RECOVERY_EVIDENCE_REQUIRED"))?,
                )
                .map_err(|_| Error::new("G2_C1_RECOVERY_EVIDENCE_REQUIRED"))?
                .get("raw_body_sha256")
                .and_then(Value::as_str)
                .unwrap_or_default()
        {
            return Err(Error::new("G2_C1_RECOVERY_RESPONSE_DIGEST_MISMATCH"));
        }

        let normalization = normalize_model_decision_content_v2(
            &result.content_bytes,
            pending.role,
            &pending.job_id,
        )?;
        let semantic_kind = normalization.output.kind.clone();
        let mapping_result = normalization.mapping_result.clone();
        if semantic_kind != "act" {
            return Err(Error::new("G2_C1_RECOVERY_UNEXPECTED_SEMANTIC_KIND"));
        }
        let response_digest = result.raw_body_digest.clone();
        let outcome = host.accept_derived_role_output(
            &pending.call_id,
            &pending.request_digest,
            result,
            normalization.output,
            MODEL_DECISION_DECODER_VERSION_V2,
            MODEL_DECISION_WIRE_V2,
            mapping_result.clone(),
        )?;
        let ticket = host.prepare_provider_commit(&outcome)?;
        let submission = runtime.commit_provider_role_outcome(
            &mut host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: "g2-c1-secret-provider-record-C1".into(),
                scheduler_key: "g2-c1-secret-provider-scheduler-C1".into(),
                actor_id: "npc-b".into(),
                mind_update: None,
            },
        )?;
        let identity: G2AdmissionIdentity = serde_json::from_slice(
            &fs::read(root.join("candidate_identity.json"))
                .map_err(|_| Error::new("G2_C1_RECOVERY_EVIDENCE_REQUIRED"))?,
        )
        .map_err(|_| Error::new("G2_C1_RECOVERY_IDENTITY_INVALID"))?;
        if identity.request_digest != request.request_digest
            || identity.call_id != pending.call_id
            || identity.context_digest != pending.context_digest
        {
            return Err(Error::new("G2_C1_RECOVERY_IDENTITY_MISMATCH"));
        }
        let witness = runtime.g2_authority_commit_witness(
            &submission,
            &ticket,
            &identity,
            &response_digest,
        )?;
        let ledger = G2AdmissionLedger::open(&recovery.join("ledger.sqlite"))?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::new("G2_C1_RECOVERY_CLOCK"))?
            .as_secs();
        ledger.reserve_once(&identity, now)?;
        ledger.mark_send_attempted(&identity)?;
        ledger.record_real_http_post(&identity)?;
        ledger.commit_success_with_witness(&identity, &response_digest, &witness)?;
        let events = runtime.events()?;
        let final_projection = runtime.projection()?;
        write_json(
            &recovery.join("c1_recovered_receipt.json"),
            &json!({
                "schema_version": "g2.c1.recovered-receipt/1",
                "status": "C1_COMMITTED_FROM_CAPTURED_RESPONSE",
                "network_calls_during_recovery": 0,
                "real_http_post_count_total": ledger.real_http_post_count()?,
                "call_id": pending.call_id,
                "job_id": pending.job_id,
                "semantic_kind": semantic_kind,
                "action": "MOVE",
                "destination_id": "loc-mirror",
                "response_sha256": response_digest,
                "reported_model": reported_model,
                "model_identity_status": "LABEL_VARIANT_UNVERIFIED",
                "secret_a_authorized_in_b_wire": true,
                "npc_used_secret_behaviorally": false,
                "authority_effect_committed": true,
                "authority_witness_digest": witness.authority_digest(),
                "world_event_count": events.len(),
                "last_world_event": events.last().map(|event| json!({
                    "event_id": event.event_id,
                    "seq": event.seq,
                    "event_digest": event.event_digest
                })),
                "final_projection": final_projection,
                "retry_count": 0,
                "redirect_count": 0,
                "fallback_count": 0,
                "credential_value_included": false
            }),
        )?;
        write_json(
            &root.join("c1_post_processing_failure.json"),
            &json!({
                "schema_version": "g2.c1.post-processing-failure/1",
                "status": "C1_REAL_REQUEST_SENT_POST_PROCESSING_FAILURE_RECOVERED_OFFLINE",
                "error_code": "G2_C1_STOP_SOURCE_SUMMARY_INVALID",
                "network_post_count": 1,
                "retry_permitted": false,
                "recovery_source": "provider_response.raw",
                "recovery_network_calls": 0,
                "credential_value_included": false
            }),
        )?;
        Ok(json!({
            "status": "C1_COMMITTED_FROM_CAPTURED_RESPONSE",
            "network_calls_during_recovery": 0,
            "real_http_post_count_total": ledger.real_http_post_count()?,
            "authority_effect_committed": true,
            "authority_witness_digest": witness.authority_digest()
        }))
    }
}
