//! Open protocol domain records. These are separate from legacy `WorldState`.

use crate::open_wire::OpenObject;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::BTreeMap;

pub(crate) const V1_OPEN_REDUCER_VERSION: &str = "open-reducer/1";
/// Baseline writer version for histories without scoped governing material.
pub const OPEN_REDUCER_VERSION: &str = "open-reducer/2";
pub(crate) const OPPORTUNITY_REDUCER: &str = "open-reducer/5";
pub(crate) const TRANSFER_REDUCER: &str = "open-reducer/4";
pub(crate) const SCOPED_MATERIAL_REDUCER: &str = "open-reducer/3";

mod u64_string {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(
        value: &u64,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<u64, D::Error> {
        let value = String::deserialize(deserializer)?;
        crate::parse_counter(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenEntity {
    pub entity_id: String,
    pub semantic_kind: String,
    pub label: String,
    pub profile_text: String,
    pub source_refs: Vec<String>,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenFact {
    pub fact_id: String,
    pub subject_ref: String,
    pub predicate: String,
    pub object: OpenObject,
    pub qualifiers: BTreeMap<String, String>,
    pub source_refs: Vec<String>,
    pub retired: bool,
}

impl OpenFact {
    /// The reducer assigns this accepted-event sequence when asserting a fact.
    pub(crate) fn assertion_sequence(&self) -> Option<u64> {
        self.fact_id
            .strip_prefix("fact-")
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(sequence, _)| sequence.parse().ok())
    }

    pub(crate) fn has_last_writer_subject(&self) -> bool {
        matches!(
            self.predicate.as_str(),
            "credit_balance"
                | "credential_owner"
                | "commitment_status"
                | "ownership_transferred"
                | "position"
                | "position_changed"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalRule {
    pub rule_id: String,
    pub scope_ref: String,
    pub text: String,
    pub source_refs: Vec<String>,
    pub source_event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenPrecedent {
    // Historical rulings did not retain operation-level provenance. They
    // remain replayable but are not promoted into a new product role view.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_refs: Vec<String>,
    pub precedent_id: String,
    pub scope_refs: Vec<String>,
    pub conditions_text: String,
    pub result_text: String,
    pub evidence_refs: Vec<String>,
    pub exclusions_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenUtterance {
    pub utterance_id: String,
    pub speaker_ref: String,
    pub speaker_job_ref: String,
    pub listener_refs: Vec<String>,
    pub channel: String,
    pub exact_text: String,
    pub source_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenVisibilityReceipt {
    pub receipt_id: String,
    pub observer_id: String,
    pub source_event_ref: String,
    pub source_refs: Vec<String>,
    /// Canonical, trusted observation claims for this witness. This is not a
    /// model draft and is the only payload the narration gate may ground.
    pub permitted_payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenProjection {
    pub schema_version: String,
    pub world_id: String,
    pub branch_id: String,
    #[serde(with = "u64_string")]
    pub seq: u64,
    #[serde(with = "u64_string")]
    pub sim_time_ms: u64,
    pub pack_digest: String,
    pub entities: BTreeMap<String, OpenEntity>,
    pub current_facts: BTreeMap<String, OpenFact>,
    /// V2 keeps the original fact and receipt spelling, but does not let a
    /// later namesake change the identity of a formerly unambiguous alias.
    /// Only active last-writer facts asserted through an alias need an entry.
    /// None is the exact legacy projection. Some (even empty) records that
    /// the first v2 event has already incorporated retained v1 proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) bound_fact_subjects: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub local_rules: BTreeMap<String, LocalRule>,
    pub precedents: BTreeMap<String, OpenPrecedent>,
    pub utterances: BTreeMap<String, OpenUtterance>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) transfer_receipts: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) availability: BTreeMap<String, super::opportunities::Availability>,
    pub knowledge_receipts: BTreeMap<String, OpenVisibilityReceipt>,
    pub pending_jobs: BTreeMap<String, String>,
    pub head_digest: String,
}

impl OpenProjection {
    pub fn new(
        world_id: impl Into<String>,
        branch_id: impl Into<String>,
        pack_digest: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
            world_id: world_id.into(),
            branch_id: branch_id.into(),
            seq: 0,
            sim_time_ms: 0,
            pack_digest: pack_digest.into(),
            entities: BTreeMap::new(),
            current_facts: BTreeMap::new(),
            bound_fact_subjects: None,
            local_rules: BTreeMap::new(),
            precedents: BTreeMap::new(),
            utterances: BTreeMap::new(),
            transfer_receipts: false,
            availability: BTreeMap::new(),
            knowledge_receipts: BTreeMap::new(),
            pending_jobs: BTreeMap::new(),
            head_digest: "genesis".into(),
        }
    }

    pub(crate) fn reducer_for_append(&self, changes: &[OpenAcceptedChange]) -> &'static str {
        if !self.availability.is_empty() {
            return OPPORTUNITY_REDUCER;
        }
        if self.transfer_receipts {
            return TRANSFER_REDUCER;
        }
        if !self.local_rules.is_empty()
            || self.precedents.values().any(|p| !p.source_refs.is_empty())
            || changes.iter().any(|c| {
                c.op == "local_rule_enact"
                    || (c.op == "precedent_add" && c.data.get("source_refs").is_some())
            })
        {
            SCOPED_MATERIAL_REDUCER
        } else {
            OPEN_REDUCER_VERSION
        }
    }

    // Only an authorized receipt of the same event can witness a row.
    fn witnesses_row(&self, id: &str, actor: &str, row: &str) -> bool {
        let Some((seq, _)) = row
            .split_once('-')
            .and_then(|(_, rest)| rest.split_once('-'))
        else {
            return false;
        };
        self.knowledge_receipts.get(id).is_some_and(|r| {
            r.observer_id == actor && r.source_event_ref == format!("open-event-{seq}")
        })
    }

    pub(crate) fn witnesses_entity(&self, id: &str, actor: &str, row: &str) -> bool {
        if !self.witnesses_row(id, actor, row) {
            return false;
        }
        let Some(entity) = self.entities.get(row) else {
            return false;
        };
        // A sibling handoff's observer does not witness an entity creation.
        crate::wire::parse_json_persisted(self.knowledge_receipts[id].permitted_payload.as_bytes())
            .ok()
            .is_some_and(|payload| {
                payload["claims"].as_array().is_some_and(|claims| {
                    claims
                        .iter()
                        .filter_map(|claim| {
                            serde_json::from_str::<OpenEntity>(claim.as_str()?).ok()
                        })
                        .any(|candidate| &candidate == entity)
                })
            })
    }

    pub(crate) fn witnesses(&self, id: &str, actor: &str, fact: &OpenFact) -> bool {
        !fact.retired
            && match fact.predicate.as_str() {
                "position_changed" => fact.subject_ref == actor,
                "ownership_transferred" => fact.object.value == actor,
                _ => false,
            }
            && self.witnesses_row(id, actor, &fact.fact_id)
    }

    pub(crate) fn local_rule_applies_to(&self, rule: &LocalRule, actor: &str) -> bool {
        let mut locations = self.current_facts.values().filter(|f| {
            !f.retired
                && f.subject_ref == actor
                && matches!(f.predicate.as_str(), "position" | "position_changed")
                && f.object.kind == crate::open_wire::OpenObjectKind::Ref
        });
        locations
            .next()
            .is_some_and(|f| f.object.value == rule.scope_ref)
            && locations.next().is_none()
    }

    pub fn semantic_digest(&self) -> Result<String> {
        let mut value = serde_json::to_value(self).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        value["head_digest"] = serde_json::Value::String(String::new());
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&sha2::Sha256::digest(crate::canonical_json(&value)?))
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAcceptedChange {
    pub op_key: String,
    pub op: String,
    pub data: serde_json::Value,
    pub resolved_refs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAcceptedEvent {
    pub schema_version: String,
    pub event_id: String,
    pub world_id: String,
    pub branch_id: String,
    #[serde(with = "u64_string")]
    pub seq: u64,
    #[serde(with = "u64_string")]
    pub sim_time_ms: u64,
    pub origin_kind: String,
    pub actor_ref_or_none: Option<String>,
    pub parent_refs: Vec<String>,
    pub job_ref: String,
    pub attempt_ref: String,
    pub origin_command_digest: String,
    pub pack_digest: String,
    pub semantic_verdict_ref: String,
    pub source_refs: Vec<String>,
    pub normalized_changes: Vec<OpenAcceptedChange>,
    pub resolved_refs: BTreeMap<String, String>,
    pub visibility_receipts: Vec<String>,
    pub visibility_receipt_observers: BTreeMap<String, String>,
    pub expected_pre_state_digest: String,
    pub post_state_digest: String,
    pub previous_event_digest: String,
    pub event_digest: String,
    pub reducer_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedOpenEventRef {
    pub event_id: String,
    pub seq: u64,
    pub event_digest: String,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyAnchor {
    pub world_id: String,
    pub branch_id: String,
    pub head_seq: u64,
    pub head_digest: String,
    pub schema_version: String,
    pub reducer_version: String,
    pub initial_projection: OpenProjection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenReplayState {
    pub projection: OpenProjection,
    pub pending_jobs: BTreeMap<String, String>,
    pub audit_records: Vec<String>,
    pub narration_records: Vec<String>,
}
