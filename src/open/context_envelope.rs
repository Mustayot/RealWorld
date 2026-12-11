//! Host-owned, versioned model-visible context and its authoritative source proof.
//!
//! The model never supplies this structure.  A Host builds it from the current
//! projection and verified world pack before dispatch, persists it with the job,
//! and replays the same source lookup during settlement.

use crate::open_context::TrustedJobBinding;
use crate::open_domain::{
    OpenEntity, OpenFact, OpenPrecedent, OpenProjection, OpenUtterance, OpenVisibilityReceipt,
};
use crate::open_pack::WorldPackSnapshot;
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const HOST_CONTEXT_ENVELOPE_VERSION: &str = "r1.open.context/1.0";
const COLLECTION_KEYS: [&str; 6] = [
    "entities",
    "facts",
    "precedents",
    "utterances",
    "inboxes",
    "pending-jobs",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostContextSourceRecord {
    pub source_kind: String,
    pub source_id: String,
    pub version: String,
    pub read_key: String,
    pub value_digest: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostContextEnvelopeV1 {
    pub protocol_version: String,
    pub job_id: String,
    pub attempt_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub run_epoch: u64,
    pub writer_generation: u64,
    pub base_head: u64,
    pub pack_digest: String,
    pub sources: Vec<HostContextSourceRecord>,
    pub unknown_dependencies: Vec<String>,
    pub final_context: serde_json::Value,
    pub context_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostContextPlan {
    read_keys: Vec<String>,
    include_all_projection: bool,
    include_all_pack_sources: bool,
    unknown_dependencies: Vec<String>,
}

impl HostContextPlan {
    pub fn for_read_keys<I, S>(keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            read_keys: keys.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn all_visible_state() -> Self {
        Self {
            include_all_projection: true,
            include_all_pack_sources: true,
            ..Self::default()
        }
    }

    pub fn with_unknown(mut self, dependency: impl Into<String>) -> Self {
        self.unknown_dependencies.push(dependency.into());
        self
    }
}

pub struct HostContextBuilder;

impl HostContextBuilder {
    pub fn build(
        binding: &TrustedJobBinding,
        pack: &WorldPackSnapshot,
        projection: &OpenProjection,
        plan: &HostContextPlan,
    ) -> Result<HostContextEnvelopeV1> {
        validate_binding_state(binding, pack, projection)?;
        let mut read_keys = BTreeSet::new();
        read_keys.extend(plan.read_keys.iter().cloned());
        if plan.include_all_pack_sources {
            read_keys.insert(format!("world-pack:{}", pack.digest));
            for rule in &pack.rules {
                if rule_is_authorized(binding, pack, &rule.rule_ref) {
                    read_keys.insert(format!("source:{}", rule.rule_ref));
                }
            }
        }
        if plan.include_all_projection {
            read_keys.insert(format!("world-pack:{}", pack.digest));
            read_keys.insert(format!("projection-meta:{}", projection.schema_version));
            for collection in COLLECTION_KEYS {
                read_keys.insert(format!("collection:{collection}"));
            }
            for (entity_id, entity) in &projection.entities {
                if record_sources_are_authorized(binding, pack, &entity.source_refs) {
                    read_keys.insert(format!("entity:{entity_id}"));
                }
            }
            for (fact_id, fact) in &projection.current_facts {
                if record_sources_are_authorized(binding, pack, &fact.source_refs) {
                    read_keys.insert(format!("fact:{fact_id}"));
                }
            }
            for precedent in projection.precedents.values() {
                if !precedent_is_visible(binding, pack, precedent) {
                    continue;
                }
                for scope_ref in &precedent.scope_refs {
                    read_keys.insert(format!("precedent-scope:{scope_ref}"));
                }
            }
            for utterance in projection.utterances.values() {
                if utterance_is_authorized(binding, utterance) {
                    read_keys.insert(format!("utterance:{}", utterance.speaker_ref));
                }
            }
            for receipt in projection.knowledge_receipts.values() {
                if inbox_is_authorized(binding, &receipt.observer_id)
                    && record_sources_are_authorized(binding, pack, &receipt.source_refs)
                {
                    read_keys.insert(format!("inbox:{}", receipt.observer_id));
                }
            }
            for job_id in projection.pending_jobs.keys() {
                read_keys.insert(format!("pending-job:{job_id}"));
            }
        }

        let mut unknown_dependencies = plan.unknown_dependencies.clone();
        let mut sources = Vec::new();
        for read_key in read_keys {
            match source_for_key(&read_key, binding, pack, projection)? {
                Some(source) => sources.push(source),
                None => unknown_dependencies.push(read_key),
            }
        }
        unknown_dependencies.sort();
        unknown_dependencies.dedup();
        sources.sort_by(|left, right| left.read_key.cmp(&right.read_key));
        let final_context = serde_json::json!({
            "protocol_version": HOST_CONTEXT_ENVELOPE_VERSION,
            "job_id": binding.job_id,
            "attempt_id": binding.attempt_id,
            "world_id": binding.world_id,
            "branch_id": binding.branch_id,
            "base_head": binding.base_head.to_string(),
            "pack_digest": binding.world_pack_digest,
            "sources": sources,
            "global_unknown": unknown_dependencies,
        });
        let digest = digest_for(&serde_json::json!({
            "protocol_version": HOST_CONTEXT_ENVELOPE_VERSION,
            "job_id": binding.job_id,
            "attempt_id": binding.attempt_id,
            "world_id": binding.world_id,
            "branch_id": binding.branch_id,
            "run_epoch": binding.run_epoch.to_string(),
            "writer_generation": binding.writer_generation.to_string(),
            "base_head": binding.base_head.to_string(),
            "pack_digest": binding.world_pack_digest,
            "sources": sources,
            "unknown_dependencies": unknown_dependencies,
            "final_context": final_context,
        }))?;
        Ok(HostContextEnvelopeV1 {
            protocol_version: HOST_CONTEXT_ENVELOPE_VERSION.into(),
            job_id: binding.job_id.clone(),
            attempt_id: binding.attempt_id.clone(),
            world_id: binding.world_id.clone(),
            branch_id: binding.branch_id.clone(),
            run_epoch: binding.run_epoch,
            writer_generation: binding.writer_generation,
            base_head: binding.base_head,
            pack_digest: binding.world_pack_digest.clone(),
            sources,
            unknown_dependencies,
            final_context,
            context_digest: digest,
        })
    }

    pub fn verify_authorized_sources(
        envelope: &HostContextEnvelopeV1,
        binding: &TrustedJobBinding,
        pack: &WorldPackSnapshot,
    ) -> Result<()> {
        pack.verify()?;
        if envelope.global_unknown() {
            return Err(Error::new("GLOBAL_UNKNOWN"));
        }
        for source in &envelope.sources {
            if source.value_digest != digest_for(&source.payload)? {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            verify_source_authorization(source, binding, pack)?;
        }
        Ok(())
    }

    pub fn revalidate(
        envelope: &HostContextEnvelopeV1,
        binding: &TrustedJobBinding,
        pack: &WorldPackSnapshot,
        projection: &OpenProjection,
    ) -> Result<()> {
        envelope.verify_integrity()?;
        envelope.verify_binding(binding)?;
        validate_binding_state(binding, pack, projection)?;
        Self::verify_authorized_sources(envelope, binding, pack)?;
        let plan = HostContextPlan::for_read_keys(
            envelope
                .sources
                .iter()
                .map(|source| source.read_key.clone()),
        );
        let rebuilt = Self::build(binding, pack, projection, &plan)?;
        if rebuilt.unknown_dependencies != envelope.unknown_dependencies
            || rebuilt.sources != envelope.sources
            || rebuilt.final_context != envelope.final_context
        {
            return Err(Error::new("GLOBAL_UNKNOWN"));
        }
        Ok(())
    }
}

impl HostContextEnvelopeV1 {
    pub fn protocol_version(&self) -> &str {
        &self.protocol_version
    }
    pub fn world_id(&self) -> &str {
        &self.world_id
    }
    pub fn branch_id(&self) -> &str {
        &self.branch_id
    }
    pub fn base_head(&self) -> u64 {
        self.base_head
    }
    pub fn digest(&self) -> &str {
        &self.context_digest
    }
    pub fn context_digest(&self) -> &str {
        &self.context_digest
    }
    pub fn sources(&self) -> &[HostContextSourceRecord] {
        &self.sources
    }
    pub fn unknown_dependencies(&self) -> &[String] {
        &self.unknown_dependencies
    }
    pub fn global_unknown(&self) -> bool {
        !self.unknown_dependencies.is_empty()
    }
    pub fn read_keys(&self) -> Vec<String> {
        self.sources
            .iter()
            .map(|source| source.read_key.clone())
            .collect()
    }
    pub fn final_context(&self) -> &serde_json::Value {
        &self.final_context
    }

    pub fn verify_binding(&self, binding: &TrustedJobBinding) -> Result<()> {
        if self.protocol_version != HOST_CONTEXT_ENVELOPE_VERSION
            || self.job_id != binding.job_id
            || self.attempt_id != binding.attempt_id
            || self.world_id != binding.world_id
            || self.branch_id != binding.branch_id
            || self.run_epoch != binding.run_epoch
            || self.writer_generation != binding.writer_generation
            || self.base_head != binding.base_head
            || self.pack_digest != binding.world_pack_digest
        {
            return Err(Error::new("STALE_READ_SET"));
        }
        if binding
            .job_context_digest
            .as_deref()
            .is_some_and(|digest| digest != self.digest())
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        Ok(())
    }

    pub fn verify_integrity(&self) -> Result<()> {
        let digest = digest_for(&serde_json::json!({
            "protocol_version": self.protocol_version,
            "job_id": self.job_id,
            "attempt_id": self.attempt_id,
            "world_id": self.world_id,
            "branch_id": self.branch_id,
            "run_epoch": self.run_epoch.to_string(),
            "writer_generation": self.writer_generation.to_string(),
            "base_head": self.base_head.to_string(),
            "pack_digest": self.pack_digest,
            "sources": self.sources,
            "unknown_dependencies": self.unknown_dependencies,
            "final_context": self.final_context,
        }))?;
        if digest != self.context_digest {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        Ok(())
    }
}

fn validate_binding_state(
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
    projection: &OpenProjection,
) -> Result<()> {
    if binding.schema_version != crate::open_wire::OPEN_SCHEMA_VERSION
        || binding.world_id != pack.world_id
        || binding.branch_id != projection.branch_id
        || binding.world_pack_digest != pack.digest
        || projection.world_id != pack.world_id
        || projection.pack_digest != pack.digest
        || projection.seq < binding.base_head
    {
        return Err(Error::new("STALE_READ_SET"));
    }
    pack.verify()
}

fn source_for_key(
    read_key: &str,
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
    projection: &OpenProjection,
) -> Result<Option<HostContextSourceRecord>> {
    let (source_kind, source_id, version, payload) =
        if let Some(digest) = read_key.strip_prefix("world-pack:") {
            if digest != pack.digest {
                return Ok(None);
            }
            (
                "world_pack",
                pack.pack_id.clone(),
                format!("world-pack/{}", pack.revision),
                authorized_pack_payload(binding, pack),
            )
        } else if let Some(rule_ref) = read_key.strip_prefix("source:") {
            let Some(rule) = pack.rules.iter().find(|rule| rule.rule_ref == rule_ref) else {
                return Ok(None);
            };
            if !rule_is_authorized(binding, pack, rule_ref) {
                return Ok(None);
            }
            (
                "world_rule",
                rule.rule_ref.clone(),
                format!("world-pack/{}", pack.revision),
                serde_json::to_value(rule).map_err(|_| Error::new("INVALID_SCHEMA"))?,
            )
        } else if let Some(entity_id) = read_key.strip_prefix("entity:") {
            let payload = match projection.entities.get(entity_id) {
                Some(entity) => {
                    if !record_sources_are_authorized(binding, pack, &entity.source_refs) {
                        return Ok(None);
                    }
                    serde_json::to_value(entity).map_err(|_| Error::new("INVALID_SCHEMA"))?
                }
                None => serde_json::Value::Null,
            };
            (
                "entity",
                entity_id.into(),
                format!("projection/{}", projection.schema_version),
                payload,
            )
        } else if let Some(fact_id) = read_key.strip_prefix("fact:") {
            let payload = match projection.current_facts.get(fact_id) {
                Some(fact) => {
                    if !record_sources_are_authorized(binding, pack, &fact.source_refs) {
                        return Ok(None);
                    }
                    serde_json::to_value(fact).map_err(|_| Error::new("INVALID_SCHEMA"))?
                }
                None => serde_json::Value::Null,
            };
            (
                "fact",
                fact_id.into(),
                format!("projection/{}", projection.schema_version),
                payload,
            )
        } else if let Some(rest) = read_key.strip_prefix("fact-slot:") {
            let mut parts = rest.splitn(2, ':');
            let subject = parts.next().unwrap_or_default();
            let predicate = parts.next().unwrap_or_default();
            let facts: Vec<_> = projection
                .current_facts
                .values()
                .filter(|fact| {
                    fact.subject_ref == subject
                        && fact.predicate == predicate
                        && record_sources_are_authorized(binding, pack, &fact.source_refs)
                })
                .collect();
            (
                "fact_slot",
                rest.into(),
                format!("projection/{}", projection.schema_version),
                serde_json::to_value(facts).map_err(|_| Error::new("INVALID_SCHEMA"))?,
            )
        } else if let Some(scope) = read_key.strip_prefix("precedent-scope:") {
            let precedents: Vec<_> = projection
                .precedents
                .values()
                .filter(|precedent| {
                    precedent.scope_refs.iter().any(|item| item == scope)
                        && precedent_is_visible(binding, pack, precedent)
                })
                .collect();
            (
                "precedent_scope",
                scope.into(),
                format!("projection/{}", projection.schema_version),
                serde_json::to_value(precedents).map_err(|_| Error::new("INVALID_SCHEMA"))?,
            )
        } else if let Some(speaker) = read_key.strip_prefix("utterance:") {
            if !utterance_key_is_authorized(binding, projection, speaker) {
                return Ok(None);
            }
            let matching = projection
                .utterances
                .values()
                .filter(|utterance| utterance.speaker_ref == speaker);
            let mut utterances = Vec::new();
            for utterance in matching {
                if !utterance_is_authorized(binding, utterance) {
                    continue;
                }
                if !record_sources_are_authorized(binding, pack, &utterance.source_refs) {
                    return Ok(None);
                }
                utterances.push(utterance);
            }
            (
                "utterance",
                speaker.into(),
                format!("projection/{}", projection.schema_version),
                serde_json::to_value(utterances).map_err(|_| Error::new("INVALID_SCHEMA"))?,
            )
        } else if let Some(observer) = read_key.strip_prefix("inbox:") {
            if !inbox_is_authorized(binding, observer) {
                return Ok(None);
            }
            let mut receipts = Vec::new();
            for receipt in projection
                .knowledge_receipts
                .values()
                .filter(|receipt| receipt.observer_id == observer)
            {
                if !record_sources_are_authorized(binding, pack, &receipt.source_refs) {
                    return Ok(None);
                }
                receipts.push(receipt);
            }
            (
                "knowledge_receipt",
                observer.into(),
                format!("projection/{}", projection.schema_version),
                serde_json::to_value(receipts).map_err(|_| Error::new("INVALID_SCHEMA"))?,
            )
        } else if let Some(job_id) = read_key.strip_prefix("pending-job:") {
            (
                "pending_job",
                job_id.into(),
                format!("projection/{}", projection.schema_version),
                serde_json::to_value(projection.pending_jobs.get(job_id))
                    .map_err(|_| Error::new("INVALID_SCHEMA"))?,
            )
        } else if let Some(collection) = read_key.strip_prefix("collection:") {
            if !COLLECTION_KEYS.contains(&collection) {
                return Ok(None);
            }
            (
                "collection_membership",
                collection.into(),
                format!("projection/{}", projection.schema_version),
                collection_payload(collection, binding, pack, projection)?,
            )
        } else if let Some(schema) = read_key.strip_prefix("projection-meta:") {
            if schema != projection.schema_version {
                return Ok(None);
            }
            (
                "projection_meta",
                projection.branch_id.clone(),
                format!("projection/{}", projection.schema_version),
                serde_json::json!({
                    "schema_version": projection.schema_version,
                    "world_id": projection.world_id,
                    "branch_id": projection.branch_id,
                    "pack_digest": projection.pack_digest,
                    "sim_time_ms": projection.sim_time_ms.to_string(),
                }),
            )
        } else {
            return Ok(None);
        };
    let value_digest = digest_for(&payload)?;
    Ok(Some(HostContextSourceRecord {
        source_kind: source_kind.into(),
        source_id,
        version,
        read_key: read_key.into(),
        value_digest,
        payload,
    }))
}

fn privileged_role(binding: &TrustedJobBinding) -> bool {
    matches!(
        binding.role,
        crate::open_context::OpenRole::WorldProposer
            | crate::open_context::OpenRole::SemanticAdjudicator
            | crate::open_context::OpenRole::ResearcherReadonly
    )
}

fn actor_id(binding: &TrustedJobBinding) -> Option<&str> {
    binding.actor_id_or_none.as_deref()
}

fn rule_is_authorized(
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
    rule_ref: &str,
) -> bool {
    let Some(rule) = pack.rules.iter().find(|rule| rule.rule_ref == rule_ref) else {
        return false;
    };
    if !binding
        .allowed_source_refs
        .iter()
        .any(|item| item == rule_ref)
    {
        return false;
    }
    rule.access_scope == "public"
        || privileged_role(binding)
        || rule
            .access_scope
            .strip_prefix("private:")
            .is_some_and(|owner| Some(owner) == actor_id(binding))
}

fn record_sources_are_authorized(
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
    source_refs: &[String],
) -> bool {
    source_refs
        .iter()
        .all(|source_ref| rule_is_authorized(binding, pack, source_ref))
}

fn precedent_is_visible(
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
    precedent: &OpenPrecedent,
) -> bool {
    !precedent.source_refs.is_empty()
        && !precedent.evidence_refs.is_empty()
        && record_sources_are_authorized(binding, pack, &precedent.source_refs)
        && record_sources_are_authorized(binding, pack, &precedent.evidence_refs)
}

fn utterance_is_authorized(binding: &TrustedJobBinding, utterance: &OpenUtterance) -> bool {
    privileged_role(binding)
        || actor_id(binding).is_some_and(|actor| {
            utterance.speaker_ref == actor
                || utterance.listener_refs.iter().any(|item| item == actor)
        })
}

fn utterance_key_is_authorized(
    binding: &TrustedJobBinding,
    projection: &OpenProjection,
    speaker: &str,
) -> bool {
    privileged_role(binding)
        || actor_id(binding).is_some_and(|actor| {
            speaker == actor
                || projection.utterances.values().any(|utterance| {
                    utterance.speaker_ref == speaker
                        && utterance.listener_refs.iter().any(|item| item == actor)
                })
        })
}

fn inbox_is_authorized(binding: &TrustedJobBinding, observer: &str) -> bool {
    privileged_role(binding) || actor_id(binding) == Some(observer)
}

fn authorized_pack_payload(
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
) -> serde_json::Value {
    let rules: Vec<_> = pack
        .rules
        .iter()
        .filter(|rule| rule_is_authorized(binding, pack, &rule.rule_ref))
        .collect();
    serde_json::json!({
        "pack_id": pack.pack_id,
        "world_id": pack.world_id,
        "revision": pack.revision,
        "digest": pack.digest,
        "rules": rules,
    })
}

fn collection_payload(
    collection: &str,
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
    projection: &OpenProjection,
) -> Result<serde_json::Value> {
    let mut members = Vec::new();
    match collection {
        "entities" => members.extend(
            projection
                .entities
                .values()
                .filter(|entity| record_sources_are_authorized(binding, pack, &entity.source_refs))
                .map(|entity| entity.entity_id.clone()),
        ),
        "facts" => members.extend(
            projection
                .current_facts
                .values()
                .filter(|fact| record_sources_are_authorized(binding, pack, &fact.source_refs))
                .map(|fact| fact.fact_id.clone()),
        ),
        "precedents" => members.extend(
            projection
                .precedents
                .values()
                .filter(|precedent| precedent_is_visible(binding, pack, precedent))
                .map(|precedent| precedent.precedent_id.clone()),
        ),
        "utterances" => members.extend(
            projection
                .utterances
                .values()
                .filter(|utterance| {
                    utterance_is_authorized(binding, utterance)
                        && record_sources_are_authorized(binding, pack, &utterance.source_refs)
                })
                .map(|utterance| utterance.utterance_id.clone()),
        ),
        "inboxes" => members.extend(
            projection
                .knowledge_receipts
                .values()
                .filter(|receipt| {
                    inbox_is_authorized(binding, &receipt.observer_id)
                        && record_sources_are_authorized(binding, pack, &receipt.source_refs)
                })
                .map(|receipt| receipt.receipt_id.clone()),
        ),
        "pending-jobs" => members.extend(projection.pending_jobs.keys().cloned()),
        _ => return Err(Error::new("INVALID_REFERENCE")),
    }
    members.sort();
    members.dedup();
    Ok(serde_json::json!({
        "collection": collection,
        "members": members,
    }))
}

fn verify_source_authorization(
    source: &HostContextSourceRecord,
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
) -> Result<()> {
    let allowed = match source.read_key.strip_prefix("world-pack:") {
        Some(digest) => {
            digest == pack.digest && source.payload == authorized_pack_payload(binding, pack)
        }
        None => match source.read_key.strip_prefix("source:") {
            Some(rule_ref) => pack
                .rules
                .iter()
                .find(|rule| rule.rule_ref == rule_ref)
                .is_some_and(|rule| {
                    rule_is_authorized(binding, pack, rule_ref)
                        && source.payload == serde_json::to_value(rule).unwrap_or_default()
                }),
            None => verify_projection_source_payload(source, binding, pack)?,
        },
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::new("UNAUTHORIZED_SOURCE"))
    }
}

fn verify_projection_source_payload(
    source: &HostContextSourceRecord,
    binding: &TrustedJobBinding,
    pack: &WorldPackSnapshot,
) -> Result<bool> {
    if let Some(payload) = source.read_key.strip_prefix("entity:") {
        let value: Option<OpenEntity> = serde_json::from_value(source.payload.clone())
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        return Ok(value.is_none_or(|entity| {
            entity.entity_id == payload
                && record_sources_are_authorized(binding, pack, &entity.source_refs)
        }));
    }
    if let Some(payload) = source.read_key.strip_prefix("fact:") {
        let value: Option<OpenFact> = serde_json::from_value(source.payload.clone())
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        return Ok(value.is_none_or(|fact| {
            fact.fact_id == payload
                && record_sources_are_authorized(binding, pack, &fact.source_refs)
        }));
    }
    if source.read_key.starts_with("fact-slot:") {
        let values: Vec<OpenFact> = serde_json::from_value(source.payload.clone())
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        return Ok(values
            .iter()
            .all(|fact| record_sources_are_authorized(binding, pack, &fact.source_refs)));
    }
    if source.read_key.starts_with("precedent-scope:") {
        let values: Vec<OpenPrecedent> = serde_json::from_value(source.payload.clone())
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        return Ok(values
            .iter()
            .all(|precedent| precedent_is_visible(binding, pack, precedent)));
    }
    if let Some(speaker) = source.read_key.strip_prefix("utterance:") {
        let values: Vec<OpenUtterance> = serde_json::from_value(source.payload.clone())
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        let key_allowed = privileged_role(binding)
            || actor_id(binding).is_some_and(|actor| {
                speaker == actor
                    || values.iter().any(|utterance| {
                        utterance.speaker_ref == speaker
                            && utterance.listener_refs.iter().any(|item| item == actor)
                    })
            });
        return Ok(key_allowed
            && values.iter().all(|utterance| {
                utterance.speaker_ref == speaker
                    && utterance_is_authorized(binding, utterance)
                    && record_sources_are_authorized(binding, pack, &utterance.source_refs)
            }));
    }
    if let Some(observer) = source.read_key.strip_prefix("inbox:") {
        let values: Vec<OpenVisibilityReceipt> = serde_json::from_value(source.payload.clone())
            .map_err(|_| Error::new("INVALID_REFERENCE"))?;
        return Ok(inbox_is_authorized(binding, observer)
            && values.iter().all(|receipt| {
                receipt.observer_id == observer
                    && record_sources_are_authorized(binding, pack, &receipt.source_refs)
            }));
    }
    if source.read_key.starts_with("collection:") {
        let Some(object) = source.payload.as_object() else {
            return Ok(false);
        };
        return Ok(object
            .get("members")
            .is_some_and(serde_json::Value::is_array));
    }
    Ok(source.read_key.starts_with("pending-job:")
        || source.read_key.starts_with("projection-meta:"))
}

fn digest_for(value: &serde_json::Value) -> Result<String> {
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(canonical_json(value)?))
    ))
}
