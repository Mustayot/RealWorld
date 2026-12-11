//! Strict, versioned wire types for the WP4 open semantic path.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const OPEN_SCHEMA_VERSION: &str = "r1.open/1.0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenCandidateKind {
    ActorOutcome,
    SpontaneousEvent,
    NpcUtterance,
    SemanticOutcome,
    ProviderAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenDisposition {
    Propose,
    Clarify,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenObjectKind {
    Ref,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenObject {
    pub kind: OpenObjectKind,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OpenChange {
    EntityCreate {
        op_key: String,
        source_refs: Vec<String>,
        local_ref: String,
        semantic_kind: String,
        label: String,
        profile_text: String,
    },
    FactAssert {
        op_key: String,
        source_refs: Vec<String>,
        subject_ref: String,
        predicate: String,
        object: OpenObject,
        qualifiers: std::collections::BTreeMap<String, String>,
    },
    FactRetire {
        op_key: String,
        source_refs: Vec<String>,
        fact_ref: String,
        reason: String,
    },
    UtteranceRecord {
        op_key: String,
        source_refs: Vec<String>,
        speaker_ref: String,
        speaker_job_ref: String,
        listener_refs: Vec<String>,
        channel: String,
        exact_text: String,
    },
    /// Administrative branch material; ordinary model proposals have no issuer authority.
    LocalRuleEnact {
        op_key: String,
        source_refs: Vec<String>,
        scope_ref: String,
        text: String,
    },
    PrecedentAdd {
        op_key: String,
        source_refs: Vec<String>,
        scope_refs: Vec<String>,
        conditions_text: String,
        result_text: String,
        evidence_refs: Vec<String>,
        exclusions_text: String,
    },
    ActorActivate {
        op_key: String,
        source_refs: Vec<String>,
        actor_ref: String,
        mind_seed_receipt_refs: Vec<String>,
        activation_reason: String,
    },
    ActionWait {
        op_key: String,
        source_refs: Vec<String>,
        actor_ref: String,
        duration_ms: u64,
    },
}

impl OpenChange {
    pub fn op_key(&self) -> &str {
        match self {
            Self::EntityCreate { op_key, .. }
            | Self::FactAssert { op_key, .. }
            | Self::FactRetire { op_key, .. }
            | Self::UtteranceRecord { op_key, .. }
            | Self::LocalRuleEnact { op_key, .. }
            | Self::PrecedentAdd { op_key, .. }
            | Self::ActorActivate { op_key, .. }
            | Self::ActionWait { op_key, .. } => op_key,
        }
    }

    pub fn source_refs(&self) -> &[String] {
        match self {
            Self::EntityCreate { source_refs, .. }
            | Self::FactAssert { source_refs, .. }
            | Self::FactRetire { source_refs, .. }
            | Self::UtteranceRecord { source_refs, .. }
            | Self::LocalRuleEnact { source_refs, .. }
            | Self::PrecedentAdd { source_refs, .. }
            | Self::ActorActivate { source_refs, .. }
            | Self::ActionWait { source_refs, .. } => source_refs,
        }
    }

    fn validate(&self, raw: &Value) -> Result<()> {
        let object = raw
            .as_object()
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        let op = object
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        let expected = match self {
            Self::EntityCreate { .. } => (
                "entity_create",
                [
                    "op_key",
                    "op",
                    "source_refs",
                    "local_ref",
                    "semantic_kind",
                    "label",
                    "profile_text",
                ]
                .as_slice(),
            ),
            Self::FactAssert { .. } => (
                "fact_assert",
                [
                    "op_key",
                    "op",
                    "source_refs",
                    "subject_ref",
                    "predicate",
                    "object",
                    "qualifiers",
                ]
                .as_slice(),
            ),
            Self::FactRetire { .. } => (
                "fact_retire",
                ["op_key", "op", "source_refs", "fact_ref", "reason"].as_slice(),
            ),
            Self::UtteranceRecord { .. } => (
                "utterance_record",
                [
                    "op_key",
                    "op",
                    "source_refs",
                    "speaker_ref",
                    "speaker_job_ref",
                    "listener_refs",
                    "channel",
                    "exact_text",
                ]
                .as_slice(),
            ),
            Self::LocalRuleEnact { .. } => (
                "local_rule_enact",
                ["op_key", "op", "source_refs", "scope_ref", "text"].as_slice(),
            ),
            Self::PrecedentAdd { .. } => (
                "precedent_add",
                [
                    "op_key",
                    "op",
                    "source_refs",
                    "scope_refs",
                    "conditions_text",
                    "result_text",
                    "evidence_refs",
                    "exclusions_text",
                ]
                .as_slice(),
            ),
            Self::ActorActivate { .. } => (
                "actor_activate",
                [
                    "op_key",
                    "op",
                    "source_refs",
                    "actor_ref",
                    "mind_seed_receipt_refs",
                    "activation_reason",
                ]
                .as_slice(),
            ),
            Self::ActionWait { .. } => (
                "action_wait",
                ["op_key", "op", "source_refs", "actor_ref", "duration_ms"].as_slice(),
            ),
        };
        if op != expected.0 || object.keys().any(|key| !expected.1.contains(&key.as_str())) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        validate_refs(self.source_refs())?;
        if self.op_key().is_empty() || self.op_key().len() > 256 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        match self {
            Self::EntityCreate {
                local_ref,
                semantic_kind,
                label,
                profile_text,
                ..
            } => {
                validate_local_ref(local_ref)?;
                validate_text(semantic_kind, 256, false)?;
                validate_text(label, 20_000, false)?;
                validate_text(profile_text, 20_000, false)?;
            }
            Self::FactAssert {
                subject_ref,
                predicate,
                object,
                qualifiers,
                ..
            } => {
                validate_ref(subject_ref)?;
                validate_text(predicate, 256, false)?;
                if object.kind == OpenObjectKind::Ref {
                    validate_ref(&object.value)?;
                } else {
                    validate_text(&object.value, 20_000, false)?;
                }
                if qualifiers.len() > 32 {
                    return Err(Error::new("LIMIT_REACHED"));
                }
                for (key, value) in qualifiers {
                    validate_text(key, 128, false)?;
                    validate_text(value, 4_096, false)?;
                }
            }
            Self::FactRetire {
                fact_ref, reason, ..
            } => {
                validate_ref(fact_ref)?;
                validate_text(reason, 20_000, false)?;
            }
            Self::UtteranceRecord {
                speaker_ref,
                speaker_job_ref,
                listener_refs,
                channel,
                exact_text,
                ..
            } => {
                validate_ref(speaker_ref)?;
                validate_text(speaker_job_ref, 256, false)?;
                validate_refs(listener_refs)?;
                validate_text(channel, 256, false)?;
                validate_text(exact_text, 20_000, false)?;
            }
            Self::LocalRuleEnact {
                scope_ref, text, ..
            } => {
                validate_ref(scope_ref)?;
                validate_text(text, 4096, false)?;
            }
            Self::PrecedentAdd {
                scope_refs,
                conditions_text,
                result_text,
                evidence_refs,
                exclusions_text,
                ..
            } => {
                validate_refs(scope_refs)?;
                validate_text(conditions_text, 20_000, false)?;
                validate_text(result_text, 20_000, false)?;
                validate_refs(evidence_refs)?;
                validate_text(exclusions_text, 20_000, true)?;
            }
            Self::ActorActivate {
                actor_ref,
                mind_seed_receipt_refs,
                activation_reason,
                ..
            } => {
                validate_ref(actor_ref)?;
                validate_refs(mind_seed_receipt_refs)?;
                validate_text(activation_reason, 20_000, false)?;
            }
            Self::ActionWait {
                actor_ref,
                duration_ms,
                ..
            } => {
                validate_ref(actor_ref)?;
                if !(1..=3_600_000).contains(duration_ms) {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
            }
        }
        Ok(())
    }
}

/// The semantic portion of an OpenProposal emitted by a model.  Runtime
/// identity, job binding, candidate kind, and schema version are sealed by
/// the host before this draft is submitted to OpenValidator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenProposalDraft {
    pub disposition: OpenDisposition,
    pub reasoning_summary: String,
    pub evidence_refs: Vec<String>,
    pub unknowns: Vec<String>,
    pub changes: Vec<OpenChange>,
    #[serde(default)]
    pub safe_question: Option<String>,
    #[serde(default)]
    pub reason_code: Option<String>,
}

impl OpenProposalDraft {
    pub(crate) fn validate(&self) -> Result<()> {
        if self
            .changes
            .iter()
            .any(|op| matches!(op, OpenChange::LocalRuleEnact { .. }))
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        self.to_host_proposal(
            "model-proposal-job",
            "model-proposal-candidate",
            OpenCandidateKind::ActorOutcome,
        )
        .map(|_| ())
    }

    pub(crate) fn digest(&self) -> Result<String> {
        let value = serde_json::to_value(self).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&value)?))
        ))
    }

    pub(crate) fn to_host_proposal(
        &self,
        job_ref: &str,
        candidate_id: &str,
        candidate_kind: OpenCandidateKind,
    ) -> Result<OpenProposal> {
        let proposal = OpenProposal {
            schema_version: OPEN_SCHEMA_VERSION.into(),
            job_ref: job_ref.into(),
            candidate_id: candidate_id.into(),
            candidate_kind,
            disposition: self.disposition.clone(),
            reasoning_summary: self.reasoning_summary.clone(),
            evidence_refs: self.evidence_refs.clone(),
            unknowns: self.unknowns.clone(),
            changes: self.changes.clone(),
            safe_question: self.safe_question.clone(),
            reason_code: self.reason_code.clone(),
        };
        let raw = serde_json::to_vec(&proposal).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        OpenProposal::parse(&raw)?;
        Ok(proposal)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenProposal {
    pub schema_version: String,
    pub job_ref: String,
    pub candidate_id: String,
    pub candidate_kind: OpenCandidateKind,
    pub disposition: OpenDisposition,
    pub reasoning_summary: String,
    pub evidence_refs: Vec<String>,
    pub unknowns: Vec<String>,
    pub changes: Vec<OpenChange>,
    #[serde(default)]
    pub safe_question: Option<String>,
    #[serde(default)]
    pub reason_code: Option<String>,
}

impl OpenProposal {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = crate::parse_json_strict(bytes)?;
        let object = value
            .as_object()
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        if object.get("schema_version").and_then(Value::as_str) != Some(OPEN_SCHEMA_VERSION) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let proposal: Self =
            serde_json::from_value(value.clone()).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        if proposal.job_ref.is_empty()
            || proposal.candidate_id.is_empty()
            || proposal.reasoning_summary.is_empty()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        validate_text(&proposal.job_ref, 256, false)?;
        validate_text(&proposal.candidate_id, 256, false)?;
        validate_text(&proposal.reasoning_summary, 20_000, false)?;
        if proposal.evidence_refs.len() > 64
            || proposal.unknowns.len() > 64
            || proposal.changes.len() > 32
        {
            return Err(Error::new("LIMIT_REACHED"));
        }
        validate_refs(&proposal.evidence_refs)?;
        if proposal.unknowns.iter().collect::<BTreeSet<_>>().len() != proposal.unknowns.len() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        for unknown in &proposal.unknowns {
            validate_text(unknown, 20_000, false)?;
        }
        if proposal
            .safe_question
            .as_deref()
            .is_some_and(|value| value.chars().count() > 2_048)
        {
            return Err(Error::new("LIMIT_REACHED"));
        }
        if let Some(reason_code) = proposal.reason_code.as_deref() {
            validate_text(reason_code, 256, false)?;
        }
        for (raw, change) in object
            .get("changes")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
            .iter()
            .zip(&proposal.changes)
        {
            change.validate(raw)?;
        }
        let unique_keys: BTreeSet<&str> = proposal.changes.iter().map(OpenChange::op_key).collect();
        if unique_keys.len() != proposal.changes.len() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if matches!(proposal.disposition, OpenDisposition::Propose)
            && proposal
                .changes
                .iter()
                .any(|change| change.source_refs().is_empty())
        {
            // A model assertion is not a world fact until every proposed
            // change is tied to at least one source that the authoritative
            // validator can resolve for this actor and branch.
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        match proposal.disposition {
            OpenDisposition::Propose => {
                let provider_action_without_changes =
                    matches!(proposal.candidate_kind, OpenCandidateKind::ProviderAction)
                        && proposal.changes.is_empty();
                if (!provider_action_without_changes && proposal.changes.is_empty())
                    || proposal.safe_question.is_some()
                    || proposal.reason_code.is_some()
                {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
            }
            OpenDisposition::Clarify => {
                if !proposal.changes.is_empty()
                    || proposal.safe_question.as_deref().unwrap_or("").is_empty()
                    || proposal.reason_code.is_some()
                {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
            }
            OpenDisposition::Reject => {
                if !proposal.changes.is_empty()
                    || proposal.reason_code.as_deref().unwrap_or("").is_empty()
                    || proposal.safe_question.is_some()
                {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
            }
        }
        Ok(proposal)
    }

    pub fn schema_version(&self) -> &str {
        &self.schema_version
    }
    pub fn changes(&self) -> &[OpenChange] {
        &self.changes
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>> {
        let value = serde_json::to_value(self).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        crate::canonical_json(&value)
    }

    pub fn digest(&self) -> Result<String> {
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(self.canonical_bytes()?))
        ))
    }
}

fn validate_refs(refs: &[String]) -> Result<()> {
    if refs.len() > 64
        || refs
            .iter()
            .any(|value| value.is_empty() || value.chars().count() > 256)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if refs.iter().collect::<BTreeSet<_>>().len() != refs.len() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(())
}

fn validate_ref(value: &str) -> Result<()> {
    if value.starts_with('$') {
        validate_local_ref(value)
    } else {
        validate_text(value, 256, false)
    }
}

fn validate_local_ref(value: &str) -> Result<()> {
    let Some(rest) = value.strip_prefix('$') else {
        return Err(Error::new("INVALID_SCHEMA"));
    };
    if rest.is_empty()
        || rest.len() > 64
        || !rest.as_bytes()[0].is_ascii_alphabetic()
        || !rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(())
}

fn validate_text(value: &str, max: usize, allow_empty: bool) -> Result<()> {
    if (!allow_empty && value.is_empty()) || value.chars().count() > max {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(())
}
