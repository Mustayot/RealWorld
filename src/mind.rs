//! Bounded native implementation of the asynchronous mind update seam.

use crate::{Error, Result, domain::*};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const SUPPORTED_LAYERS: [&str; 3] = ["personality", "belief", "strategy"];
const ALL_LAYERS: [&str; 7] = [
    "belief",
    "memory_summary",
    "relationship",
    "affect",
    "goal",
    "strategy",
    "personality",
];

#[derive(Debug, Clone)]
pub struct MindInput {
    pub attempt_id: String,
    pub job_id: String,
    pub holder: String,
    pub layer_versions: BTreeMap<String, String>,
    pub record_ids: BTreeMap<String, String>,
    pub receipts: Vec<MindReceiptInput>,
}

#[derive(Debug, Clone)]
pub struct MindReceiptInput {
    pub receipt_id: String,
    pub channel: String,
    pub payload: String,
    pub perceived_sim_time_ms: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MindProposal {
    pub schema_version: String,
    pub proposal_id: String,
    pub job_id: String,
    pub changes: Vec<MindChange>,
    pub unchanged_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MindChange {
    pub layer: String,
    pub before_version: String,
    pub after_content: MindContent,
    pub evidence_receipts: Vec<String>,
    pub interpretation: String,
    pub reason: String,
    pub expected_behavior_domain: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MindContent {
    pub record_id: String,
    pub text: String,
    pub confidence_bps: Option<u64>,
    pub related_entity_ids: Vec<String>,
    pub supersedes: Vec<String>,
    pub source_mode: String,
}

fn required(object: &Value, keys: &[&str]) -> Result<()> {
    let map = object
        .as_object()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
    if keys.iter().all(|key| map.contains_key(*key)) {
        Ok(())
    } else {
        Err(Error::new("INVALID_SCHEMA"))
    }
}

pub(crate) fn parse_proposal(bytes: &[u8]) -> Result<(MindProposal, Value)> {
    let value = crate::parse_json_strict(bytes)?;
    required(
        &value,
        &[
            "schema_version",
            "proposal_id",
            "job_id",
            "changes",
            "unchanged_reason",
        ],
    )?;
    let changes = value["changes"]
        .as_array()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
    for change in changes {
        required(
            change,
            &[
                "layer",
                "before_version",
                "after_content",
                "evidence_receipts",
                "interpretation",
                "reason",
                "expected_behavior_domain",
            ],
        )?;
        required(
            &change["after_content"],
            &[
                "record_id",
                "text",
                "confidence_bps",
                "related_entity_ids",
                "supersedes",
                "source_mode",
            ],
        )?;
    }
    let proposal: MindProposal =
        serde_json::from_value(value.clone()).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if proposal.schema_version != "r1.protocol/0.1" {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    if proposal.changes.len() > 16 {
        return Err(Error::new("LIMIT_REACHED"));
    }
    if proposal.changes.is_empty()
        && proposal
            .unchanged_reason
            .as_ref()
            .is_none_or(|reason| reason.is_empty())
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if proposal.proposal_id.is_empty() || proposal.job_id.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok((proposal, value))
}

fn valid_ascii_id(id: &str) -> bool {
    !id.is_empty() && id.is_ascii() && !id.bytes().any(|byte| byte.is_ascii_control())
}

fn compact_id(prefix: &str, input: &str, suffix: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hasher.update(b"\0");
    hasher.update(suffix.as_bytes());
    let digest = format!("{:x}", base16ct::HexDisplay(&hasher.finalize()));
    format!("{prefix}{}", &digest[..32])
}

pub(crate) fn job_id_stem(world_id: &str, branch_id: &str, source_task_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(world_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(branch_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(source_task_id.as_bytes());
    let digest = format!("{:x}", base16ct::HexDisplay(&hasher.finalize()));
    format!("mind-job-{}", &digest[..32])
}

fn record_id_for_job(job_id: &str, layer: &str) -> String {
    compact_id("mind-record-", job_id, layer)
}

pub(crate) fn semantic_id_in_use(state: &WorldState, id: &str) -> bool {
    state.scheduled_tasks.contains_key(id)
        || state
            .scheduled_tasks
            .values()
            .any(|task| task.planned_mind_job_id.as_deref() == Some(id))
        || state.mind_obligations.contains_key(id)
        || state
            .mind_obligations
            .values()
            .any(|job| job.record_ids.values().any(|record_id| record_id == id))
        || state.perception_receipts.contains_key(id)
        || state.memories.contains_key(id)
        || state.beliefs.contains_key(id)
        || state.strategies.contains_key(id)
        || state.interpretations.contains_key(id)
        || state.beliefs.values().any(|record| record.record_id == id)
        || state
            .strategies
            .values()
            .any(|record| record.record_id == id)
        || state
            .interpretations
            .values()
            .any(|record| record.record_id == id)
}

pub(crate) fn add_marker_experience(
    state: &mut WorldState,
    task: &TaskRecord,
    text: &str,
    event_id: &str,
) -> Result<()> {
    let job_id = task
        .planned_mind_job_id
        .clone()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let receipt_id = format!("receipt-{event_id}-{}", task.owner_id);
    let memory_id = format!("memory-{event_id}-{}", task.owner_id);
    if semantic_id_in_use(state, &job_id)
        || state.perception_receipts.contains_key(&receipt_id)
        || state.memories.contains_key(&memory_id)
    {
        return Err(Error::new("ID_COLLISION"));
    }
    let mut record_ids = BTreeMap::new();
    for layer in SUPPORTED_LAYERS {
        let stem = record_id_for_job(&job_id, layer);
        let mut id = stem.clone();
        let mut suffix = 0u64;
        while semantic_id_in_use(state, &id) || record_ids.values().any(|existing| existing == &id)
        {
            suffix = suffix
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            id = format!("{stem}-{suffix}");
            if id.len() > 128 {
                return Err(Error::new("LIMIT_REACHED"));
            }
        }
        if !valid_ascii_id(&id) || id.len() > 128 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        record_ids.insert(layer.to_string(), id);
    }
    let base_mind_versions = current_mind_versions(state, &task.owner_id);
    state.perception_receipts.insert(
        receipt_id.clone(),
        ReceiptRecord {
            receipt_id: receipt_id.clone(),
            observer_id: task.owner_id.clone(),
            perceived_sim_time_ms: state.sim_time_ms,
            channel: "mock_marker".into(),
            payload: text.into(),
            source_event_ref: event_id.into(),
        },
    );
    let memory_version = state
        .memories
        .values()
        .filter(|memory| memory.owner_id == task.owner_id)
        .map(|memory| memory.version)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    state.memories.insert(
        memory_id.clone(),
        MemoryRecord {
            memory_id,
            owner_id: task.owner_id.clone(),
            text: text.into(),
            evidence_receipts: vec![receipt_id.clone()],
            version: memory_version,
        },
    );
    state.mind_obligations.insert(
        job_id.clone(),
        MindJobRecord {
            job_id,
            holder: task.owner_id.clone(),
            layer_targets: SUPPORTED_LAYERS
                .iter()
                .map(|layer| layer.to_string())
                .collect(),
            trigger_receipts: vec![receipt_id],
            base_mind_versions,
            record_ids,
            branch_id: state.world_identity.branch_id.clone(),
            status: "pending".into(),
            accepted_event_ref: None,
            cancellation_event_ref: None,
            accepted_proposal_digest: None,
            unchanged_reason: None,
        },
    );
    Ok(())
}

pub(crate) fn current_mind_versions(state: &WorldState, holder: &str) -> BTreeMap<String, String> {
    let personality = state
        .personality
        .get(holder)
        .map(|record| record.version)
        .unwrap_or(0);
    let belief = state
        .beliefs
        .values()
        .filter(|record| record.owner_id == holder)
        .map(|record| record.version)
        .max()
        .unwrap_or(0);
    let strategy = state
        .strategies
        .values()
        .filter(|record| record.owner_id == holder)
        .map(|record| record.version)
        .max()
        .unwrap_or(0);
    BTreeMap::from([
        ("personality".into(), personality.to_string()),
        ("belief".into(), belief.to_string()),
        ("strategy".into(), strategy.to_string()),
    ])
}

pub(crate) fn build_input(
    state: &WorldState,
    attempt: &MindAttemptRecord,
    job: &MindJobRecord,
) -> Result<MindInput> {
    let receipts = attempt
        .allowed_receipt_ids
        .iter()
        .map(|id| {
            let record = state
                .perception_receipts
                .get(id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            Ok(MindReceiptInput {
                receipt_id: record.receipt_id.clone(),
                channel: record.channel.clone(),
                payload: record.payload.clone(),
                perceived_sim_time_ms: record.perceived_sim_time_ms.to_string(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(MindInput {
        attempt_id: attempt.attempt_id.clone(),
        job_id: job.job_id.clone(),
        holder: job.holder.clone(),
        layer_versions: attempt.base_mind_versions.clone(),
        record_ids: job.record_ids.clone(),
        receipts,
    })
}

fn duplicate_free(items: &[String]) -> bool {
    let unique: BTreeSet<&str> = items.iter().map(String::as_str).collect();
    unique.len() == items.len()
}

fn can_supersede(state: &WorldState, holder: &str, layer: &str, id: &str) -> bool {
    match layer {
        "belief" => state
            .beliefs
            .get(id)
            .is_some_and(|record| record.owner_id == holder),
        "strategy" => state
            .strategies
            .get(id)
            .is_some_and(|record| record.owner_id == holder),
        "personality" => state.interpretations.values().any(|record| {
            record.layer == "personality" && record.owner_id == holder && record.record_id == id
        }),
        _ => false,
    }
}

fn is_hearsay_channel(channel: &str) -> bool {
    matches!(
        channel,
        "reported_statement" | "hearsay" | "speech" | "whisper" | "direct_message"
    )
}

fn validate_change(
    state: &WorldState,
    job: &MindJobRecord,
    attempt: &MindAttemptRecord,
    change: &MindChange,
    versions: &BTreeMap<String, String>,
) -> Result<u64> {
    if !ALL_LAYERS.contains(&change.layer.as_str()) {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if !SUPPORTED_LAYERS.contains(&change.layer.as_str()) {
        return Err(Error::new("UNSUPPORTED_ACTION"));
    }
    if !job.layer_targets.iter().any(|layer| layer == &change.layer) {
        return Err(Error::new("UNSUPPORTED_ACTION"));
    }
    if change.interpretation.is_empty()
        || change.reason.is_empty()
        || change.expected_behavior_domain.is_empty()
        || change.after_content.text.is_empty()
        || !valid_ascii_id(&change.after_content.record_id)
        || change.evidence_receipts.is_empty()
        || !duplicate_free(&change.evidence_receipts)
        || !duplicate_free(&change.after_content.related_entity_ids)
        || !duplicate_free(&change.after_content.supersedes)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let expected_record_id = job
        .record_ids
        .get(&change.layer)
        .ok_or_else(|| Error::new("UNSUPPORTED_ACTION"))?;
    if &change.after_content.record_id != expected_record_id {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if !matches!(
        change.after_content.source_mode.as_str(),
        "observation" | "hearsay" | "inference" | "not_applicable"
    ) {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if change.layer == "belief"
        && change
            .after_content
            .confidence_bps
            .is_none_or(|confidence| confidence > 10_000)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if change
        .after_content
        .confidence_bps
        .is_some_and(|confidence| confidence > 10_000)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if change.after_content.source_mode == "not_applicable"
        && !matches!(change.layer.as_str(), "personality" | "strategy")
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if change
        .after_content
        .related_entity_ids
        .iter()
        .any(|id| id != &job.holder)
    {
        return Err(Error::new("UNAUTHORIZED_SOURCE"));
    }
    if change
        .after_content
        .supersedes
        .iter()
        .any(|id| !can_supersede(state, &job.holder, &change.layer, id))
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let allowed: BTreeSet<&str> = attempt
        .allowed_receipt_ids
        .iter()
        .map(String::as_str)
        .collect();
    let mut witnessed_source = false;
    for receipt_id in &change.evidence_receipts {
        if !valid_ascii_id(receipt_id) || !allowed.contains(receipt_id.as_str()) {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let receipt = state
            .perception_receipts
            .get(receipt_id)
            .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        if receipt.observer_id != job.holder || receipt.perceived_sim_time_ms > state.sim_time_ms {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if !is_hearsay_channel(&receipt.channel) {
            witnessed_source = true;
        }
    }
    if change.after_content.source_mode == "observation" && !witnessed_source {
        return Err(Error::new("UNAUTHORIZED_SOURCE"));
    }
    let actual =
        crate::parse_counter(&change.before_version).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let expected = versions
        .get(&change.layer)
        .ok_or_else(|| Error::new("UNSUPPORTED_ACTION"))?;
    let expected = crate::parse_counter(expected)?;
    let attempt_version = attempt
        .base_mind_versions
        .get(&change.layer)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if actual != expected || actual != crate::parse_counter(attempt_version)? {
        return Err(Error::new("STALE_MIND_VERSION"));
    }
    actual.checked_add(1).ok_or_else(|| Error::new("OVERFLOW"))
}

pub(crate) fn accept_proposal(
    state: &mut WorldState,
    job_id: &str,
    attempt: &MindAttemptRecord,
    proposal: &MindProposal,
    proposal_digest: &str,
    event_id: &str,
) -> Result<Vec<String>> {
    if attempt.job_id != job_id || proposal.job_id != job_id {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let job = state
        .mind_obligations
        .get(job_id)
        .cloned()
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    if job.holder != attempt.holder
        || job.branch_id != state.world_identity.branch_id
        || job.status != "pending"
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let current_versions = current_mind_versions(state, &job.holder);
    let mut seen = BTreeSet::new();
    let mut after_versions = Vec::new();
    for change in &proposal.changes {
        if !seen.insert(change.layer.as_str()) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        after_versions.push(validate_change(
            state,
            &job,
            attempt,
            change,
            &current_versions,
        )?);
    }

    let mut parents = BTreeSet::new();
    for receipt_id in job.trigger_receipts.iter().chain(
        proposal
            .changes
            .iter()
            .flat_map(|change| change.evidence_receipts.iter()),
    ) {
        let receipt = state
            .perception_receipts
            .get(receipt_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if receipt.observer_id != job.holder {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        parents.insert(receipt.source_event_ref.clone());
    }
    if parents.is_empty() {
        parents.insert(state.world_identity.genesis_event_id.clone());
    }
    let mut prepared_audits = Vec::new();
    for (change, after_version) in proposal.changes.iter().zip(after_versions) {
        let before = crate::parse_counter(&change.before_version)?;
        let audit_id = format!("mind-audit-{event_id}-{}", change.layer);
        if state.interpretations.contains_key(&audit_id) {
            return Err(Error::new("ID_COLLISION"));
        }
        prepared_audits.push((
            change,
            before,
            after_version,
            audit_id,
            MindContentRecord {
                record_id: change.after_content.record_id.clone(),
                text: change.after_content.text.clone(),
                confidence_bps: change.after_content.confidence_bps,
                related_entity_ids: change.after_content.related_entity_ids.clone(),
                supersedes: change.after_content.supersedes.clone(),
                source_mode: change.after_content.source_mode.clone(),
            },
        ));
    }

    for (change, before, after_version, audit_id, content) in prepared_audits {
        let after = after_version.to_string();
        match change.layer.as_str() {
            "personality" => {
                let record = state
                    .personality
                    .get_mut(&job.holder)
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                record.text = content.text.clone();
                record.version = after_version;
            }
            "belief" => {
                let record_id = content.record_id.clone();
                state.beliefs.insert(
                    record_id.clone(),
                    BeliefRecord {
                        record_id,
                        owner_id: job.holder.clone(),
                        text: content.text.clone(),
                        confidence_bps: content
                            .confidence_bps
                            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?,
                        evidence_receipts: change.evidence_receipts.clone(),
                        version: after_version,
                        source_mode: content.source_mode.clone(),
                        related_entity_ids: content.related_entity_ids.clone(),
                        supersedes: content.supersedes.clone(),
                    },
                );
            }
            "strategy" => {
                let record_id = content.record_id.clone();
                state.strategies.insert(
                    record_id.clone(),
                    StrategyRecord {
                        record_id,
                        owner_id: job.holder.clone(),
                        text: content.text.clone(),
                        version: after_version,
                        source_mode: content.source_mode.clone(),
                        confidence_bps: content.confidence_bps,
                        evidence_receipts: change.evidence_receipts.clone(),
                        related_entity_ids: content.related_entity_ids.clone(),
                        supersedes: content.supersedes.clone(),
                    },
                );
            }
            _ => return Err(Error::new("UNSUPPORTED_ACTION")),
        }
        state.interpretations.insert(
            audit_id.clone(),
            MindAuditRecord {
                audit_id,
                record_id: content.record_id.clone(),
                owner_id: job.holder.clone(),
                job_id: job_id.into(),
                event_id: event_id.into(),
                layer: change.layer.clone(),
                before_version: before.to_string(),
                after_version: after,
                after_content: content,
                evidence_receipts: change.evidence_receipts.clone(),
                interpretation: change.interpretation.clone(),
                reason: change.reason.clone(),
                expected_behavior_domain: change.expected_behavior_domain.clone(),
            },
        );
    }
    let job = state
        .mind_obligations
        .get_mut(job_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    job.status = "accepted".into();
    job.accepted_event_ref = Some(event_id.into());
    job.accepted_proposal_digest = Some(proposal_digest.into());
    job.unchanged_reason = proposal.unchanged_reason.clone();
    Ok(parents.into_iter().collect())
}

pub(crate) fn invalidate_attempts(control: &mut ControlState) {
    for attempt in control.mind_attempts.values_mut() {
        if !matches!(attempt.execution_status.as_str(), "accepted" | "rejected") {
            attempt.execution_status = "stale".into();
            attempt.validation_status = "stale".into();
        }
    }
}
