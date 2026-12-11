//! Trusted structural and formal admission for open proposals.

use crate::open_context::OpenRole;
use crate::open_domain::OpenProjection;
use crate::open_jobs::AttemptBinding;
use crate::open_pack::WorldPackSnapshot;
use crate::open_wire::{
    OPEN_SCHEMA_VERSION, OpenChange, OpenDisposition, OpenObjectKind, OpenProposal,
};
use crate::{Error, Result};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedOpenChanges {
    proposal_digest: String,
    job_id: String,
    attempt_id: String,
    world_id: String,
    branch_id: String,
    world_pack_digest: String,
    base_head: u64,
    read_set_digest: String,
    actor_id_or_none: Option<String>,
    allowed_source_refs: Vec<String>,
    role: OpenRole,
    changes: Vec<OpenChange>,
    source_refs: Vec<String>,
}

impl ValidatedOpenChanges {
    pub fn proposal_digest(&self) -> &str {
        &self.proposal_digest
    }
    pub fn job_id(&self) -> &str {
        &self.job_id
    }
    pub fn attempt_id(&self) -> &str {
        &self.attempt_id
    }
    pub fn world_id(&self) -> &str {
        &self.world_id
    }
    pub fn branch_id(&self) -> &str {
        &self.branch_id
    }
    pub fn world_pack_digest(&self) -> &str {
        &self.world_pack_digest
    }
    pub fn base_head(&self) -> u64 {
        self.base_head
    }
    pub fn read_set_digest(&self) -> &str {
        &self.read_set_digest
    }
    pub fn actor_id_or_none(&self) -> Option<&str> {
        self.actor_id_or_none.as_deref()
    }
    pub fn allowed_source_refs(&self) -> &[String] {
        &self.allowed_source_refs
    }
    pub fn role(&self) -> OpenRole {
        self.role
    }
    pub fn changes(&self) -> &[OpenChange] {
        &self.changes
    }
    pub fn source_refs(&self) -> &[String] {
        &self.source_refs
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDecision {
    Ready(ValidatedOpenChanges),
    NeedsClarification {
        question: String,
    },
    Rejudge {
        reason: String,
    },
    Rejected {
        code: &'static str,
        reason: Option<String>,
    },
    Paused {
        code: &'static str,
    },
}

#[derive(Debug, Clone)]
pub struct OpenValidator {
    allow_host_rule: bool,
    pack: WorldPackSnapshot,
    run_epoch: u64,
    writer_generation: u64,
    head: u64,
    read_set_digest: String,
    projection: Option<OpenProjection>,
}

impl OpenValidator {
    pub fn new(
        pack: WorldPackSnapshot,
        run_epoch: u64,
        writer_generation: u64,
        head: u64,
        read_set_digest: impl Into<String>,
    ) -> Self {
        Self {
            pack,
            run_epoch,
            writer_generation,
            head,
            read_set_digest: read_set_digest.into(),
            projection: None,
            allow_host_rule: false,
        }
    }

    pub(crate) fn for_branch_setup(mut self) -> Self {
        self.allow_host_rule = true;
        self
    }

    pub fn with_projection(mut self, projection: OpenProjection) -> Self {
        self.projection = Some(projection);
        self
    }

    pub fn pack(&self) -> &WorldPackSnapshot {
        &self.pack
    }
    pub fn pack_digest(&self) -> &str {
        &self.pack.digest
    }

    pub fn validate(&self, attempt: &AttemptBinding, raw: &[u8]) -> Result<AdmissionDecision> {
        if attempt.run_epoch != self.run_epoch
            || attempt.writer_generation != self.writer_generation
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        if attempt.base_head != self.head || attempt.read_set_digest != self.read_set_digest {
            return Err(Error::new("STALE_READ_SET"));
        }
        if attempt.world_pack_digest != self.pack.digest {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if attempt.world_id != self.pack.world_id || attempt.branch_id.is_empty() {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let proposal = OpenProposal::parse(raw)?;
        if proposal.job_ref != attempt.job_ref || proposal.schema_version != OPEN_SCHEMA_VERSION {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        match proposal.disposition {
            OpenDisposition::Clarify => {
                return Ok(AdmissionDecision::NeedsClarification {
                    question: proposal
                        .safe_question
                        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?,
                });
            }
            OpenDisposition::Reject => {
                return Ok(AdmissionDecision::Rejected {
                    code: "MODEL_REJECTED",
                    reason: proposal.reason_code,
                });
            }
            OpenDisposition::Propose => {}
        }
        if !proposal.unknowns.is_empty() {
            return Ok(if attempt.attempt_no == 0 {
                AdmissionDecision::Rejudge {
                    reason: "semantic_unknowns".into(),
                }
            } else {
                AdmissionDecision::NeedsClarification {
                    question: "请澄清未确定的世界语义。".into(),
                }
            });
        }
        let available = |reference: &String| {
            if !attempt.allowed_source_refs.contains(reference) {
                return false;
            }
            if let Some(rule) = self.pack.rules.iter().find(|r| &r.rule_ref == reference) {
                return rule.access_scope == "public"
                    || rule
                        .access_scope
                        .strip_prefix("private:")
                        .is_some_and(|owner| Some(owner) == attempt.actor_id_or_none.as_deref());
            }
            let Some(actor) = attempt.actor_id_or_none.as_deref() else {
                return false;
            };
            self.projection.as_ref().is_some_and(|p| {
                p.knowledge_receipts
                    .get(reference)
                    .is_some_and(|r| r.observer_id == actor)
                    || p.local_rules
                        .values()
                        .any(|r| &r.rule_id == reference && p.local_rule_applies_to(r, actor))
            })
        };
        if proposal
            .evidence_refs
            .iter()
            .any(|source| !available(source))
            || proposal.changes.iter().any(|change| {
                change.source_refs().iter().any(|source| !available(source))
                    || matches!(change, OpenChange::PrecedentAdd { evidence_refs, .. }
                        if evidence_refs.is_empty() || evidence_refs.iter().any(|source| !available(source)))
            })
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if proposal
            .changes
            .iter()
            .any(|change| self.formally_rejected(change))
        {
            return Ok(AdmissionDecision::Rejected {
                code: "FORMAL_CONFLICT",
                reason: None,
            });
        }
        for change in &proposal.changes {
            if let OpenChange::LocalRuleEnact {
                scope_ref,
                source_refs,
                ..
            } = change
            {
                if !self.allow_host_rule
                    || attempt.role != OpenRole::WorldProposer
                    || attempt.actor_id_or_none.is_some()
                    || !attempt.job_id.starts_with("host-local-rule:")
                    || proposal.changes.len() != 1
                    || source_refs != &[format!("entity:location:{scope_ref}")]
                    || proposal.evidence_refs != *source_refs
                    || !self.pack.rules.iter().any(|r| {
                        r.rule_ref == source_refs[0]
                            && r.access_scope == "public"
                            && r.formal_constraint.is_none()
                    })
                {
                    return Err(Error::new("UNAUTHORIZED_SOURCE"));
                }
            }
            if let OpenChange::UtteranceRecord {
                speaker_ref,
                speaker_job_ref,
                ..
            } = change
            {
                if attempt.role != OpenRole::NpcSpeech
                    || attempt.actor_id_or_none.as_deref() != Some(speaker_ref)
                    || speaker_job_ref != &attempt.job_id
                {
                    return Err(Error::new("UNAUTHORIZED_SOURCE"));
                }
            }
        }
        validate_reference_closure(
            &proposal,
            self.projection.as_ref(),
            attempt.actor_id_or_none.as_deref(),
        )?;
        Ok(AdmissionDecision::Ready(ValidatedOpenChanges {
            proposal_digest: proposal.digest()?,
            job_id: attempt.job_id.clone(),
            attempt_id: attempt.attempt_id.clone(),
            world_id: self.pack.world_id.clone(),
            branch_id: attempt.branch_id.clone(),
            world_pack_digest: attempt.world_pack_digest.clone(),
            base_head: attempt.base_head,
            read_set_digest: attempt.read_set_digest.clone(),
            actor_id_or_none: attempt.actor_id_or_none.clone(),
            allowed_source_refs: attempt.allowed_source_refs.clone(),
            role: attempt.role,
            source_refs: proposal.evidence_refs.clone(),
            changes: proposal.changes,
        }))
    }

    fn formally_rejected(&self, change: &OpenChange) -> bool {
        change.source_refs().iter().any(|source| {
            self.pack.rules.iter().any(|rule| {
                rule.rule_ref == *source && rule.formal_constraint.as_deref() == Some("reject")
            })
        })
    }
}

fn validate_reference_closure(
    proposal: &OpenProposal,
    projection: Option<&OpenProjection>,
    actor_id: Option<&str>,
) -> Result<()> {
    let mut local_entities = BTreeSet::new();
    for change in &proposal.changes {
        match change {
            OpenChange::EntityCreate { local_ref, .. } => {
                if !valid_local_ref(local_ref) || !local_entities.insert(local_ref.clone()) {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
            }
            OpenChange::FactAssert {
                subject_ref,
                object,
                ..
            } => {
                ensure_known_ref(subject_ref, &local_entities, projection, false, actor_id)?;
                if object.kind == OpenObjectKind::Ref {
                    ensure_known_ref(&object.value, &local_entities, projection, false, actor_id)?;
                }
            }
            OpenChange::FactRetire { fact_ref, .. } => {
                if fact_ref.starts_with('$')
                    || projection.is_none_or(|state| !state.current_facts.contains_key(fact_ref))
                {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
            }
            OpenChange::UtteranceRecord {
                speaker_ref,
                listener_refs,
                ..
            } => {
                ensure_known_ref(speaker_ref, &local_entities, projection, true, actor_id)?;
                for listener in listener_refs {
                    ensure_known_ref(listener, &local_entities, projection, true, actor_id)?;
                }
            }
            OpenChange::LocalRuleEnact { scope_ref, .. } => {
                ensure_known_ref(scope_ref, &local_entities, projection, false, actor_id)?;
            }
            OpenChange::PrecedentAdd { scope_refs, .. } => {
                for scope_ref in scope_refs {
                    ensure_known_ref(scope_ref, &local_entities, projection, false, actor_id)?;
                }
            }
            OpenChange::ActorActivate { actor_ref, .. } => {
                ensure_known_ref(actor_ref, &local_entities, projection, false, actor_id)?;
            }
            OpenChange::ActionWait { actor_ref, .. } => {
                ensure_known_ref(actor_ref, &local_entities, projection, false, actor_id)?;
            }
        }
    }
    Ok(())
}

fn ensure_known_ref(
    reference: &str,
    local_entities: &BTreeSet<String>,
    projection: Option<&OpenProjection>,
    allow_player: bool,
    actor_id: Option<&str>,
) -> Result<()> {
    if reference.is_empty() {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    if reference.starts_with('$') {
        if valid_local_ref(reference) && local_entities.contains(reference) {
            return Ok(());
        }
        return Err(Error::new("INVALID_REFERENCE"));
    }
    if (allow_player && reference == "player") || actor_id == Some(reference) {
        return Ok(());
    }
    if projection.is_some_and(|state| {
        state.entities.contains_key(reference)
            || state
                .entities
                .values()
                .any(|entity| entity.label == reference)
    }) {
        return Ok(());
    }
    Err(Error::new("INVALID_REFERENCE"))
}

fn valid_local_ref(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('$') else {
        return false;
    };
    !rest.is_empty()
        && rest.len() <= 64
        && rest.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' && index > 0
        })
        && rest.as_bytes()[0].is_ascii_alphabetic()
}
