//! Versioned trusted-host scheduling and dependency certificates for WP4.
//!
//! This module deliberately derives dependency evidence from validated
//! changes and the authoritative projection. No model-provided read-set
//! claim is accepted as proof.

use crate::open_context::TrustedJobBinding;
use crate::open_context_envelope::{HostContextBuilder, HostContextEnvelopeV1};
use crate::open_domain::OpenProjection;
use crate::open_pack::WorldPackSnapshot;
use crate::open_semantics::ValidatedOpenChanges;
use crate::open_wire::{OpenChange, OpenObjectKind};
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const OPEN_TRUSTED_BATCH_VERSION: &str = "r1.open.trusted/1.0";
pub const OPEN_TRUSTED_ORDER_VERSION: &str = "open.trusted.order/splitmix64/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedDispatchSetDraft {
    pub dispatch_set_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub run_epoch: u64,
    pub writer_generation: u64,
    pub base_head: u64,
    pub sim_tick_ms: u64,
    pub pack_digest: String,
    pub protocol_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedDispatchSetSeal {
    pub dispatch_set_id: String,
    pub group_id: String,
    pub members: Vec<String>,
    pub ordered_job_ids: Vec<String>,
    pub seal_digest: String,
    pub sim_tick_ms: u64,
    pub protocol_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DependencyRelation {
    ReadRead,
    Disjoint,
    Conflict,
    GlobalUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyCertificate {
    pub protocol_version: String,
    pub base_head: u64,
    pub projection_digest: String,
    pub read_keys: Vec<String>,
    pub write_keys: Vec<String>,
    pub global_unknown: bool,
    pub certificate_digest: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrustedReadOnlyAcceptance {
    Safe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedReadOnlyResult {
    pub protocol_version: String,
    pub job_id: String,
    pub branch_id: String,
    pub run_epoch: u64,
    pub writer_generation: u64,
    pub base_head: u64,
    pub binding_digest: String,
    pub context_digest: String,
    pub acceptance: TrustedReadOnlyAcceptance,
    pub certificate: DependencyCertificate,
}

impl TrustedReadOnlyResult {
    pub fn acceptance(&self) -> &str {
        match self.acceptance {
            TrustedReadOnlyAcceptance::Safe => "safe",
        }
    }

    /// The result is an authenticated read-only proof, not a Job completion.
    /// A3 settlement must continue to use its persisted candidate/dispatch
    /// state rather than this result or its audit row.
    pub fn semantics(&self) -> &'static str {
        "proof_only"
    }

    pub fn completes_job(&self) -> bool {
        false
    }

    pub fn certificate(&self) -> &DependencyCertificate {
        &self.certificate
    }
}

impl DependencyCertificate {
    pub fn derive(validated: &ValidatedOpenChanges, projection: &OpenProjection) -> Result<Self> {
        if validated.world_id() != projection.world_id
            || validated.branch_id() != projection.branch_id
            || validated.world_pack_digest() != projection.pack_digest
            || validated.base_head() != projection.seq
        {
            return Err(Error::new("STALE_READ_SET"));
        }
        let mut read_keys = BTreeSet::new();
        let mut write_keys = BTreeSet::new();
        let mut global_unknown = false;
        read_keys.insert(format!("world-pack:{}", validated.world_pack_digest()));
        for source_ref in validated.source_refs() {
            read_keys.insert(format!("source:{source_ref}"));
        }
        for change in validated.changes() {
            for source_ref in change.source_refs() {
                read_keys.insert(format!("source:{source_ref}"));
            }
            derive_change_keys(
                change,
                projection,
                &mut read_keys,
                &mut write_keys,
                &mut global_unknown,
            );
        }
        let read_keys: Vec<String> = read_keys.into_iter().collect();
        let write_keys: Vec<String> = write_keys.into_iter().collect();
        // The certificate is a proof about the values it actually reads, not
        // a claim that the entire projection must remain byte-for-byte
        // unchanged.  This is what permits a later disjoint candidate to be
        // safely revalidated after an earlier candidate has committed.
        let projection_digest = dependency_snapshot_digest(projection, &read_keys)?;
        let digest_input = serde_json::json!({
            "protocol_version": OPEN_TRUSTED_BATCH_VERSION,
            "base_head": validated.base_head().to_string(),
            "projection_digest": projection_digest,
            "read_keys": read_keys,
            "write_keys": write_keys,
            "global_unknown": global_unknown,
        });
        let certificate_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(canonical_json(&digest_input)?))
        );
        Ok(Self {
            protocol_version: OPEN_TRUSTED_BATCH_VERSION.into(),
            base_head: validated.base_head(),
            projection_digest,
            read_keys,
            write_keys,
            global_unknown,
            certificate_digest,
        })
    }

    pub fn digest(&self) -> &str {
        &self.certificate_digest
    }

    pub fn derive_with_context(
        validated: &ValidatedOpenChanges,
        projection: &OpenProjection,
        envelope: &HostContextEnvelopeV1,
    ) -> Result<Self> {
        if validated.world_id() != projection.world_id
            || validated.branch_id() != projection.branch_id
            || validated.world_pack_digest() != projection.pack_digest
            || validated.base_head() != envelope.base_head
            || envelope.world_id != projection.world_id
            || envelope.branch_id != projection.branch_id
            || envelope.pack_digest != projection.pack_digest
        {
            return Err(Error::new("STALE_READ_SET"));
        }
        let mut read_keys = envelope.read_keys().into_iter().collect::<BTreeSet<_>>();
        let mut write_keys = BTreeSet::new();
        let mut global_unknown = envelope.global_unknown();
        for source_ref in validated.source_refs() {
            read_keys.insert(format!("source:{source_ref}"));
        }
        for change in validated.changes() {
            for source_ref in change.source_refs() {
                read_keys.insert(format!("source:{source_ref}"));
            }
            derive_change_keys(
                change,
                projection,
                &mut read_keys,
                &mut write_keys,
                &mut global_unknown,
            );
        }
        let read_keys: Vec<String> = read_keys.into_iter().collect();
        let write_keys: Vec<String> = write_keys.into_iter().collect();
        let projection_digest = dependency_snapshot_digest(projection, &read_keys)?;
        let digest_input = serde_json::json!({
            "protocol_version": OPEN_TRUSTED_BATCH_VERSION,
            "base_head": validated.base_head().to_string(),
            "projection_digest": projection_digest,
            "context_digest": envelope.digest(),
            "read_keys": read_keys,
            "write_keys": write_keys,
            "global_unknown": global_unknown,
        });
        let certificate_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(canonical_json(&digest_input)?))
        );
        Ok(Self {
            protocol_version: OPEN_TRUSTED_BATCH_VERSION.into(),
            base_head: validated.base_head(),
            projection_digest,
            read_keys,
            write_keys,
            global_unknown,
            certificate_digest,
        })
    }

    pub fn derive_read_only(
        binding: &TrustedJobBinding,
        pack: &WorldPackSnapshot,
        projection: &OpenProjection,
        envelope: &HostContextEnvelopeV1,
    ) -> Result<TrustedReadOnlyResult> {
        if binding.job_id.is_empty() || binding.attempt_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if binding.read_set_digest != envelope.digest()
            || binding.job_context_digest.as_deref() != Some(envelope.digest())
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if projection.seq != binding.base_head {
            return Err(Error::new("STALE_READ_SET"));
        }
        HostContextBuilder::revalidate(envelope, binding, pack, projection)?;
        let read_keys = envelope.read_keys();
        if read_keys.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let projection_digest = dependency_snapshot_digest(projection, &read_keys)?;
        let digest_input = serde_json::json!({
            "protocol_version": OPEN_TRUSTED_BATCH_VERSION,
            "base_head": binding.base_head.to_string(),
            "projection_digest": projection_digest,
            "context_digest": envelope.digest(),
            "read_keys": read_keys,
            "write_keys": [],
            "global_unknown": false,
        });
        let certificate_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(canonical_json(&digest_input)?))
        );
        let certificate = Self {
            protocol_version: OPEN_TRUSTED_BATCH_VERSION.into(),
            base_head: binding.base_head,
            projection_digest,
            read_keys,
            write_keys: Vec::new(),
            global_unknown: false,
            certificate_digest,
        };
        Ok(TrustedReadOnlyResult {
            protocol_version: OPEN_TRUSTED_BATCH_VERSION.into(),
            job_id: binding.job_id.clone(),
            branch_id: binding.branch_id.clone(),
            run_epoch: binding.run_epoch,
            writer_generation: binding.writer_generation,
            base_head: binding.base_head,
            binding_digest: binding.digest()?,
            context_digest: envelope.digest().into(),
            acceptance: TrustedReadOnlyAcceptance::Safe,
            certificate,
        })
    }

    pub fn read_keys(&self) -> &[String] {
        &self.read_keys
    }

    pub fn write_keys(&self) -> &[String] {
        &self.write_keys
    }

    pub fn global_unknown(&self) -> bool {
        self.global_unknown
    }

    pub fn relation(left: &Self, right: &Self) -> DependencyRelation {
        if left.global_unknown || right.global_unknown {
            return DependencyRelation::GlobalUnknown;
        }
        let left_read = left.read_keys.iter().collect::<BTreeSet<_>>();
        let right_read = right.read_keys.iter().collect::<BTreeSet<_>>();
        let left_write = left.write_keys.iter().collect::<BTreeSet<_>>();
        let right_write = right.write_keys.iter().collect::<BTreeSet<_>>();
        let read_write_overlap = left_write.iter().any(|key| right_read.contains(key))
            || right_write.iter().any(|key| left_read.contains(key));
        let write_write_overlap = left_write.iter().any(|key| right_write.contains(key));
        if read_write_overlap || write_write_overlap {
            DependencyRelation::Conflict
        } else if left_write.is_empty() && right_write.is_empty() {
            DependencyRelation::ReadRead
        } else {
            DependencyRelation::Disjoint
        }
    }
}

fn derive_change_keys(
    change: &OpenChange,
    projection: &OpenProjection,
    read_keys: &mut BTreeSet<String>,
    write_keys: &mut BTreeSet<String>,
    global_unknown: &mut bool,
) {
    match change {
        OpenChange::EntityCreate { local_ref, .. } => {
            // The generated entity identity depends on the current event
            // sequence. Keep the whole entity namespace conservative.
            write_keys.insert(format!("entity-namespace:{}", projection.world_id));
            write_keys.insert(format!("entity-local:{local_ref}"));
        }
        OpenChange::FactAssert {
            subject_ref,
            predicate,
            object,
            ..
        } => {
            add_read_ref(subject_ref, read_keys);
            if object.kind == OpenObjectKind::Ref {
                add_read_ref(&object.value, read_keys);
            }
            write_keys.insert(format!("fact-slot:{subject_ref}:{predicate}"));
        }
        OpenChange::FactRetire { fact_ref, .. } => {
            read_keys.insert(format!("fact:{fact_ref}"));
            write_keys.insert(format!("fact:{fact_ref}"));
            if let Some(fact) = projection.current_facts.get(fact_ref) {
                write_keys.insert(format!("fact-slot:{}:{}", fact.subject_ref, fact.predicate));
            } else {
                *global_unknown = true;
            }
        }
        OpenChange::UtteranceRecord {
            speaker_ref,
            listener_refs,
            ..
        } => {
            add_read_ref(speaker_ref, read_keys);
            write_keys.insert(format!("utterance:{speaker_ref}"));
            for listener_ref in listener_refs {
                add_read_ref(listener_ref, read_keys);
                write_keys.insert(format!("inbox:{listener_ref}"));
            }
        }
        OpenChange::LocalRuleEnact { .. } => *global_unknown = true,
        OpenChange::PrecedentAdd { scope_refs, .. } => {
            if scope_refs.is_empty() {
                *global_unknown = true;
            }
            for scope_ref in scope_refs {
                add_read_ref(scope_ref, read_keys);
                let key = format!("precedent-scope:{scope_ref}");
                read_keys.insert(key.clone());
                write_keys.insert(key);
            }
        }
        OpenChange::ActorActivate { actor_ref, .. } => {
            if actor_ref.starts_with('$') {
                *global_unknown = true;
            }
            add_read_ref(actor_ref, read_keys);
            write_keys.insert(format!("actor:{actor_ref}"));
        }
        OpenChange::ActionWait { actor_ref, .. } => {
            if actor_ref.starts_with('$') {
                *global_unknown = true;
            }
            add_read_ref(actor_ref, read_keys);
            write_keys.insert(format!("sim-time:{actor_ref}"));
        }
    }
}

fn add_read_ref(reference: &str, read_keys: &mut BTreeSet<String>) {
    let key = if reference.starts_with('$') {
        format!("local-ref:{reference}")
    } else {
        format!("entity:{reference}")
    };
    read_keys.insert(key);
}

fn dependency_snapshot_digest(projection: &OpenProjection, read_keys: &[String]) -> Result<String> {
    let mut snapshot = Vec::new();
    for key in read_keys {
        let value = if key.starts_with("world-pack:") || key.starts_with("source:") {
            serde_json::json!(key)
        } else if let Some(entity_id) = key.strip_prefix("entity:") {
            serde_json::to_value(projection.entities.get(entity_id))
                .map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else if let Some(local_ref) = key.strip_prefix("local-ref:") {
            serde_json::json!({"unresolved_local_ref": local_ref})
        } else if let Some(fact_id) = key.strip_prefix("fact:") {
            serde_json::to_value(projection.current_facts.get(fact_id))
                .map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else if let Some(rest) = key.strip_prefix("fact-slot:") {
            let mut parts = rest.splitn(2, ':');
            let subject = parts.next().unwrap_or_default();
            let predicate = parts.next().unwrap_or_default();
            let facts: Vec<_> = projection
                .current_facts
                .values()
                .filter(|fact| fact.subject_ref == subject && fact.predicate == predicate)
                .collect();
            serde_json::to_value(facts).map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else if let Some(speaker) = key.strip_prefix("utterance:") {
            let utterances: Vec<_> = projection
                .utterances
                .values()
                .filter(|utterance| utterance.speaker_ref == speaker)
                .collect();
            serde_json::to_value(utterances).map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else if let Some(listener) = key.strip_prefix("inbox:") {
            let receipts: Vec<_> = projection
                .knowledge_receipts
                .values()
                .filter(|receipt| receipt.observer_id == listener)
                .collect();
            serde_json::to_value(receipts).map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else if let Some(scope) = key.strip_prefix("precedent-scope:") {
            let precedents: Vec<_> = projection
                .precedents
                .values()
                .filter(|precedent| precedent.scope_refs.iter().any(|item| item == scope))
                .collect();
            serde_json::to_value(precedents).map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else if let Some(collection) = key.strip_prefix("collection:") {
            let members: Vec<&String> = match collection {
                "entities" => projection.entities.keys().collect(),
                "facts" => projection.current_facts.keys().collect(),
                "precedents" => projection.precedents.keys().collect(),
                "utterances" => projection.utterances.keys().collect(),
                "inboxes" => projection.knowledge_receipts.keys().collect(),
                "pending-jobs" => projection.pending_jobs.keys().collect(),
                _ => return Err(Error::new("INVALID_REFERENCE")),
            };
            serde_json::to_value(members).map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else if key.starts_with("entity-namespace:") {
            serde_json::to_value(projection.entities.keys().collect::<Vec<_>>())
                .map_err(|_| Error::new("INVALID_SCHEMA"))?
        } else {
            serde_json::Value::Null
        };
        snapshot.push(serde_json::json!({"key": key, "value": value}));
    }
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(canonical_json(&serde_json::Value::Array(
            snapshot
        ))?))
    ))
}
