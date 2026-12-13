//! Deterministic open-event reducer and offline replay.

use crate::open_domain::*;
use crate::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub trait OpenReplay {
    fn replay_from(
        &self,
        anchor: &LegacyAnchor,
        events: &[OpenAcceptedEvent],
    ) -> Result<OpenProjection>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DeterministicOpenReplay;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProjectionOnlyPositionReconciliation {
    pub source_projection_digest: String,
    pub derived_projection_digest: String,
    pub source_seq: u64,
    pub effective_position_fact_ids: BTreeMap<String, String>,
    pub effective_position_event_ids: BTreeMap<String, String>,
    pub retired_fact_ids: Vec<String>,
    pub projection: OpenProjection,
}

/// Derive an effective position read model from immutable persisted facts and
/// the ordered accepted-event rows.  This deliberately does not call the
/// strict replay verifier: historical C2 post-state digests were produced by
/// the pre-fix reducer and must remain authoritative evidence, not be silently
/// rewritten.  The returned projection is a new value; the input is untouched.
pub(crate) fn derive_projection_only_position_reconciliation(
    persisted: &OpenProjection,
    events: &[OpenAcceptedEvent],
) -> Result<ProjectionOnlyPositionReconciliation> {
    if events.is_empty() {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let mut previous_seq = None;
    let mut previous_digest = None;
    let mut assertions: BTreeMap<(String, String), Vec<(u64, usize, String, String)>> =
        BTreeMap::new();
    let mut retired_by_event = BTreeSet::new();
    for event in events {
        if event.reducer_version != V1_OPEN_REDUCER_VERSION
            || event.schema_version != crate::open_wire::OPEN_SCHEMA_VERSION
            || event.origin_command_digest.is_empty()
            || event.event_digest.is_empty()
        {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        if let Some(seq) = previous_seq {
            if event.seq != seq + 1
                || event.previous_event_digest != previous_digest.as_deref().unwrap_or_default()
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        if event_digest(event)? != event.event_digest {
            return Err(Error::new("CORRUPT_STATE"));
        }
        for (change_index, change) in event.normalized_changes.iter().enumerate() {
            match change.op.as_str() {
                "fact_assert" => {
                    let fact: OpenFact = serde_json::from_value(change.data.clone())
                        .map_err(|_| Error::new("CORRUPT_STATE"))?;
                    if matches!(fact.predicate.as_str(), "position" | "position_changed") {
                        if !persisted.current_facts.contains_key(&fact.fact_id) {
                            return Err(Error::new("CORRUPT_STATE"));
                        }
                        assertions
                            .entry((fact.subject_ref, fact.predicate))
                            .or_default()
                            .push((
                                event.seq,
                                change_index,
                                fact.fact_id,
                                event.event_id.clone(),
                            ));
                    }
                }
                "fact_retire" => {
                    let fact_id = change
                        .data
                        .get("fact_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    retired_by_event.insert(fact_id.to_string());
                }
                _ => {}
            }
        }
        previous_seq = Some(event.seq);
        previous_digest = Some(event.event_digest.clone());
    }
    if previous_seq != Some(persisted.seq)
        || previous_digest.as_deref() != Some(persisted.head_digest.as_str())
    {
        return Err(Error::new("CORRUPT_STATE"));
    }

    let source_projection_digest = persisted.semantic_digest()?;
    let mut derived = persisted.clone();
    let mut effective_position_fact_ids = BTreeMap::new();
    let mut effective_position_event_ids = BTreeMap::new();
    for ((subject, predicate), candidates) in assertions {
        let selected = candidates
            .into_iter()
            .filter(|(_, _, fact_id, _)| !retired_by_event.contains(fact_id))
            .max_by_key(|(seq, change_index, _, _)| (*seq, *change_index));
        let Some((_, _, selected_fact_id, selected_event_id)) = selected else {
            continue;
        };
        let key = format!("{subject}|{predicate}");
        effective_position_fact_ids.insert(key.clone(), selected_fact_id.clone());
        effective_position_event_ids.insert(key, selected_event_id);
        for fact in derived
            .current_facts
            .values_mut()
            .filter(|fact| fact.subject_ref == subject && fact.predicate == predicate)
        {
            fact.retired = fact.fact_id != selected_fact_id;
        }
    }
    let retired_fact_ids = derived
        .current_facts
        .values()
        .filter(|fact| {
            fact.retired && matches!(fact.predicate.as_str(), "position" | "position_changed")
        })
        .map(|fact| fact.fact_id.clone())
        .collect::<Vec<_>>();
    let derived_projection_digest = derived.semantic_digest()?;
    Ok(ProjectionOnlyPositionReconciliation {
        source_projection_digest,
        derived_projection_digest,
        source_seq: persisted.seq,
        effective_position_fact_ids,
        effective_position_event_ids,
        retired_fact_ids,
        projection: derived,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ReducerVersion {
    V1,
    V2,
    ScopedMaterial,
    Transfer,
    Opportunity,
}

impl ReducerVersion {
    fn parse(version: &str) -> Result<Self> {
        match version {
            V1_OPEN_REDUCER_VERSION => Ok(Self::V1),
            OPEN_REDUCER_VERSION => Ok(Self::V2),
            TRANSFER_REDUCER => Ok(Self::Transfer),
            OPPORTUNITY_REDUCER => Ok(Self::Opportunity),
            SCOPED_MATERIAL_REDUCER => Ok(Self::ScopedMaterial),
            _ => Err(Error::new("UNSUPPORTED_VERSION")),
        }
    }

    fn observe(&mut self, version: &str) -> Result<()> {
        let next = Self::parse(version)?;
        if next < *self {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        *self = next;
        Ok(())
    }
}

/// Resolve a display alias only when there is one target and the spelling is
/// not itself an entity ID. Opaque host references retain their exact identity.
fn unique_subject_alias<'a>(
    entities: &'a BTreeMap<String, OpenEntity>,
    reference: &str,
) -> Option<&'a str> {
    if reference.is_empty() || entities.contains_key(reference) {
        return None;
    }
    let mut candidates = entities
        .iter()
        .filter(|(_, entity)| entity.label == reference);
    let (id, _) = candidates.next()?;
    candidates.next().is_none().then_some(id.as_str())
}

/// Transient assertion-time proof from the retained v1 event prefix. It is
/// never stored or digested as v1 state. An anchor is not an assertion.
pub(crate) type V1SubjectBindings = BTreeMap<String, String>;

impl OpenReplay for DeterministicOpenReplay {
    fn replay_from(
        &self,
        anchor: &LegacyAnchor,
        events: &[OpenAcceptedEvent],
    ) -> Result<OpenProjection> {
        self.replay_with_v1_bindings(anchor, events)
            .map(|(projection, _)| projection)
    }
}

impl DeterministicOpenReplay {
    pub(crate) fn replay_with_v1_bindings(
        &self,
        anchor: &LegacyAnchor,
        events: &[OpenAcceptedEvent],
    ) -> Result<(OpenProjection, V1SubjectBindings)> {
        if anchor.schema_version != crate::open_wire::OPEN_SCHEMA_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let mut version = ReducerVersion::parse(&anchor.reducer_version)?;
        let mut projection = anchor.initial_projection.clone();
        let mut v1_bindings = V1SubjectBindings::new();
        let mut expected_seq = anchor.head_seq + 1;
        let mut expected_prev = anchor.head_digest.clone();
        for event in events {
            if event.seq != expected_seq
                || event.previous_event_digest != expected_prev
                || event.world_id != anchor.world_id
                || event.branch_id != anchor.branch_id
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
            version.observe(&event.reducer_version)?;
            if event.schema_version != crate::open_wire::OPEN_SCHEMA_VERSION
                || event.origin_command_digest.is_empty()
            {
                return Err(Error::new("UNSUPPORTED_VERSION"));
            }
            if event_digest(event)? != event.event_digest {
                return Err(Error::new("CORRUPT_STATE"));
            }
            if projection.semantic_digest()? != event.expected_pre_state_digest {
                return Err(Error::new("CORRUPT_STATE"));
            }
            apply_event(&mut projection, event, &mut v1_bindings)?;
            if projection.semantic_digest()? != event.post_state_digest {
                return Err(Error::new("CORRUPT_STATE"));
            }
            projection.head_digest = event.event_digest.clone();
            expected_prev = event.event_digest.clone();
            expected_seq += 1;
        }
        Ok((projection, v1_bindings))
    }
}

pub(crate) fn apply_event(
    projection: &mut OpenProjection,
    event: &OpenAcceptedEvent,
    v1_bindings: &mut V1SubjectBindings,
) -> Result<()> {
    let version = ReducerVersion::parse(&event.reducer_version)?;
    if projection.seq + 1 != event.seq {
        return Err(Error::new("CORRUPT_STATE"));
    }
    if projection.transfer_receipts && version < ReducerVersion::Transfer {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    if version >= ReducerVersion::Transfer {
        let observers = visibility_observers(event)?;
        if observers.len() != event.visibility_receipt_observers.len()
            || observers.len() != event.visibility_receipts.len()
            || observers.iter().enumerate().any(|(i, actor)| {
                let id = format!("receipt-{}-{i}", event.event_id);
                event.visibility_receipts[i] != id
                    || event.visibility_receipt_observers.get(&id) != Some(actor)
            })
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        projection.transfer_receipts = true;
    }
    match version {
        ReducerVersion::V1 if projection.bound_fact_subjects.is_some() => {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        _ if version < ReducerVersion::ScopedMaterial
            && projection.reducer_for_append(&event.normalized_changes)
                == SCOPED_MATERIAL_REDUCER =>
        {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        ReducerVersion::V2
        | ReducerVersion::ScopedMaterial
        | ReducerVersion::Transfer
        | ReducerVersion::Opportunity
            if projection.bound_fact_subjects.is_none() =>
        {
            projection.bound_fact_subjects = Some(std::mem::take(v1_bindings));
        }
        _ => {}
    }
    for change in &event.normalized_changes {
        match change.op.as_str() {
            "entity_create" => {
                let entity: OpenEntity = serde_json::from_value(change.data.clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                if projection
                    .entities
                    .insert(entity.entity_id.clone(), entity)
                    .is_some()
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
            "fact_assert" => {
                let fact: OpenFact = serde_json::from_value(change.data.clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                if fact.has_last_writer_subject() {
                    let entities = &projection.entities;
                    let alias_target = unique_subject_alias(entities, &fact.subject_ref);
                    let incoming = alias_target.unwrap_or(&fact.subject_ref);
                    for previous in projection.current_facts.values_mut().filter(|previous| {
                        !previous.retired
                            && previous.predicate == fact.predicate
                            && (fact.predicate != "commitment_status"
                                || previous.qualifiers.get("unit_id")
                                    == fact.qualifiers.get("unit_id"))
                    }) {
                        let same_subject = match version {
                            ReducerVersion::V1 => {
                                // Frozen v1 compared labels even for distinct canonical IDs.
                                let label_for = |reference: &str| {
                                    entities
                                        .get(reference)
                                        .map(|entity| entity.label.clone())
                                        .unwrap_or_else(|| reference.to_owned())
                                };
                                previous.subject_ref == fact.subject_ref
                                    || label_for(&previous.subject_ref)
                                        == label_for(&fact.subject_ref)
                            }
                            ReducerVersion::V2
                            | ReducerVersion::ScopedMaterial
                            | ReducerVersion::Transfer
                            | ReducerVersion::Opportunity => {
                                let previous_id = projection
                                    .bound_fact_subjects
                                    .as_ref()
                                    .and_then(|bindings| bindings.get(&previous.fact_id))
                                    .map(String::as_str)
                                    .unwrap_or(&previous.subject_ref);
                                previous_id == incoming
                            }
                        };
                        if !same_subject {
                            continue;
                        }
                        if let Some(bindings) = &mut projection.bound_fact_subjects {
                            bindings.remove(&previous.fact_id);
                        } else {
                            v1_bindings.remove(&previous.fact_id);
                        }
                        previous.retired = true;
                    }
                    if let Some(id) = alias_target.filter(|_| !fact.retired) {
                        let bindings = projection
                            .bound_fact_subjects
                            .as_mut()
                            .unwrap_or(v1_bindings);
                        bindings.insert(fact.fact_id.clone(), id.to_owned());
                    }
                }
                if projection
                    .current_facts
                    .insert(fact.fact_id.clone(), fact)
                    .is_some()
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
            "fact_retire" => {
                let fact_id = change
                    .data
                    .get("fact_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                projection
                    .current_facts
                    .get_mut(fact_id)
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                    .retired = true;
                if let Some(bindings) = &mut projection.bound_fact_subjects {
                    bindings.remove(fact_id);
                } else {
                    v1_bindings.remove(fact_id);
                }
            }
            "utterance_record" => {
                let utterance: OpenUtterance = serde_json::from_value(change.data.clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                projection
                    .utterances
                    .insert(utterance.utterance_id.clone(), utterance);
            }
            "local_rule_enact" => {
                let rule: LocalRule = serde_json::from_value(change.data.clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                if event.actor_ref_or_none.is_some()
                    || !event.job_ref.starts_with("host-local-rule:")
                    || rule.source_event_id != event.event_id
                    || rule.source_refs != event.source_refs
                    || rule.rule_id != format!("local-rule-{}-{}", event.seq, change.op_key)
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                projection.local_rules.insert(rule.scope_ref.clone(), rule);
            }
            "precedent_add" => {
                let precedent: OpenPrecedent = serde_json::from_value(change.data.clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                projection
                    .precedents
                    .insert(precedent.precedent_id.clone(), precedent);
            }
            "actor_activate" => {
                let actor = change
                    .data
                    .get("actor_ref")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if let Some(entity) = projection.entities.get_mut(actor) {
                    entity.active = true;
                } else {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
            }
            "action_wait" => {
                let actor_ref = change
                    .data
                    .get("actor_ref")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let duration_ms = change
                    .data
                    .get("duration_ms")
                    .and_then(Value::as_u64)
                    .filter(|value| (1..=3_600_000).contains(value))
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if event.actor_ref_or_none.as_deref() != Some(actor_ref) || duration_ms == 0 {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
            }
            _ => return Err(Error::new("UNSUPPORTED_VERSION")),
        }
    }
    if event.visibility_receipts.len() != event.visibility_receipt_observers.len()
        || event
            .visibility_receipts
            .iter()
            .any(|receipt| !event.visibility_receipt_observers.contains_key(receipt))
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    for receipt in &event.visibility_receipts {
        let observer_id = event
            .visibility_receipt_observers
            .get(receipt)
            .filter(|observer| !observer.is_empty())
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        projection.knowledge_receipts.insert(
            receipt.clone(),
            OpenVisibilityReceipt {
                receipt_id: receipt.clone(),
                observer_id: observer_id.clone(),
                source_event_ref: event.event_id.clone(),
                source_refs: observer_source_refs(event, observer_id),
                permitted_payload: observation_payload(event, observer_id)?,
            },
        );
    }
    crate::open::opportunities::reduce(projection, event)?;
    projection.seq = event.seq;
    projection.sim_time_ms = event.sim_time_ms;
    projection.pack_digest = event.pack_digest.clone();
    projection.pending_jobs.remove(&event.job_ref);
    Ok(())
}

fn transfer(event: &OpenAcceptedEvent, change: &OpenAcceptedChange) -> Result<Option<OpenFact>> {
    if !matches!(
        event.reducer_version.as_str(),
        TRANSFER_REDUCER | OPPORTUNITY_REDUCER
    ) || change.op != "fact_assert"
        || change.data["predicate"] != "ownership_transferred"
    {
        return Ok(None);
    }
    let fact: OpenFact =
        serde_json::from_value(change.data.clone()).map_err(|_| Error::new("CORRUPT_STATE"))?;
    if fact.object.kind != crate::OpenObjectKind::Ref
        || fact.object.value.is_empty()
        || fact.retired
        || event.actor_ref_or_none.is_none()
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok(Some(fact))
}

/// Derive witnesses from trusted accepted changes. Model-supplied listener
/// claims are only used after the change has passed role/reference validation;
/// actorless events therefore have no implicit player witness.
pub(crate) fn visibility_observers(event: &OpenAcceptedEvent) -> Result<Vec<String>> {
    let mut observers = BTreeSet::new();
    if let Some(actor) = event.actor_ref_or_none.as_deref() {
        if actor.is_empty() {
            return Err(Error::new("CORRUPT_STATE"));
        }
        observers.insert(actor.to_string());
    }
    for change in &event.normalized_changes {
        if let Some(gift) = transfer(event, change)? {
            observers.insert(gift.object.value);
        }
        if change.op == "utterance_record" {
            let utterance: OpenUtterance = serde_json::from_value(change.data.clone())
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            for listener in utterance.listener_refs {
                if listener.is_empty() {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                observers.insert(listener);
            }
        }
    }
    Ok(observers.into_iter().collect())
}

fn observation_payload(event: &OpenAcceptedEvent, observer_id: &str) -> Result<String> {
    let mut claims = Vec::new();
    let mut deliveries = Vec::new();
    for change in &event.normalized_changes {
        if let Some(gift) = transfer(event, change)?
            && gift.object.value == observer_id
        {
            let delivery = serde_json::json!({"item_id":gift.subject_ref,"fact_id":gift.fact_id,"disposition":"received"});
            claims
                .push(serde_json::to_string(&delivery).map_err(|_| Error::new("INVALID_SCHEMA"))?);
            deliveries.push(delivery);
        }
        if change.op == "utterance_record" {
            let utterance: OpenUtterance = serde_json::from_value(change.data.clone())
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            if utterance
                .listener_refs
                .iter()
                .any(|listener| listener == observer_id)
            {
                claims.push(utterance.exact_text);
            }
        } else if event.actor_ref_or_none.as_deref() == Some(observer_id) {
            claims.push(
                crate::canonical_json(&change.data)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .map_err(|_| Error::new("INVALID_SCHEMA"))?,
            );
        }
    }
    let mut payload = serde_json::json!({
        "observer_id": observer_id,
        "source_event_ref": event.event_id,
        "source_refs": observer_source_refs(event, observer_id),
        "claims": claims,
    });
    if !deliveries.is_empty() {
        payload["deliveries"] = Value::Array(deliveries);
    }
    crate::canonical_json(&payload)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|_| Error::new("INVALID_SCHEMA"))
}

fn observer_source_refs(event: &OpenAcceptedEvent, observer_id: &str) -> Vec<String> {
    if matches!(
        event.reducer_version.as_str(),
        TRANSFER_REDUCER | OPPORTUNITY_REDUCER
    ) && event.actor_ref_or_none.as_deref() != Some(observer_id)
    {
        return Vec::new();
    }
    event
        .source_refs
        .iter()
        .filter(|source| {
            source
                .strip_prefix("private:")
                .is_none_or(|owner| owner == observer_id)
        })
        .cloned()
        .collect()
}

pub(crate) fn event_digest(event: &OpenAcceptedEvent) -> Result<String> {
    let mut value = serde_json::to_value(event).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    value
        .as_object_mut()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
        .remove("event_digest");
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&value)?))
    ))
}

pub(crate) fn normalized_data(
    change: &crate::open_wire::OpenChange,
    seq: u64,
    op_key: &str,
    resolved_refs: &BTreeMap<String, String>,
) -> Result<(String, Value)> {
    let value = serde_json::to_value(change).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let op = value
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
        .to_string();
    let data = match change {
        crate::open_wire::OpenChange::EntityCreate {
            semantic_kind,
            label,
            profile_text,
            source_refs,
            ..
        } => serde_json::to_value(OpenEntity {
            entity_id: resolved_refs
                .get("entity_id")
                .cloned()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
            semantic_kind: semantic_kind.clone(),
            label: label.clone(),
            profile_text: profile_text.clone(),
            source_refs: source_refs.clone(),
            active: false,
        })
        .map_err(|_| Error::new("INVALID_SCHEMA"))?,
        crate::open_wire::OpenChange::FactAssert {
            subject_ref,
            predicate,
            object,
            qualifiers,
            source_refs,
            ..
        } => serde_json::to_value(OpenFact {
            fact_id: resolved_refs
                .get("fact_id")
                .cloned()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
            subject_ref: resolve_ref(subject_ref, resolved_refs)?,
            predicate: predicate.clone(),
            object: match object.kind {
                crate::open_wire::OpenObjectKind::Ref => crate::open_wire::OpenObject {
                    kind: crate::open_wire::OpenObjectKind::Ref,
                    value: resolve_ref(&object.value, resolved_refs)?,
                },
                crate::open_wire::OpenObjectKind::Text => object.clone(),
            },
            qualifiers: qualifiers.clone(),
            source_refs: source_refs.clone(),
            retired: false,
        })
        .map_err(|_| Error::new("INVALID_SCHEMA"))?,
        crate::open_wire::OpenChange::FactRetire { fact_ref, .. } => {
            serde_json::json!({"fact_id": resolved_refs.get(fact_ref).cloned().unwrap_or_else(|| fact_ref.clone())})
        }
        crate::open_wire::OpenChange::UtteranceRecord {
            speaker_ref,
            speaker_job_ref,
            listener_refs,
            channel,
            exact_text,
            source_refs,
            ..
        } => serde_json::to_value(OpenUtterance {
            utterance_id: resolved_refs
                .get("utterance_id")
                .cloned()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
            speaker_ref: resolve_ref(speaker_ref, resolved_refs)?,
            speaker_job_ref: speaker_job_ref.clone(),
            listener_refs: listener_refs
                .iter()
                .map(|reference| resolve_ref(reference, resolved_refs))
                .collect::<Result<Vec<_>>>()?,
            channel: channel.clone(),
            exact_text: exact_text.clone(),
            source_refs: source_refs.clone(),
        })
        .map_err(|_| Error::new("INVALID_SCHEMA"))?,
        crate::open_wire::OpenChange::LocalRuleEnact {
            scope_ref,
            text,
            source_refs,
            ..
        } => serde_json::to_value(LocalRule {
            rule_id: format!("local-rule-{seq}-{op_key}"),
            scope_ref: scope_ref.clone(),
            text: text.clone(),
            source_refs: source_refs.clone(),
            source_event_id: format!("open-event-{seq}"),
        })
        .map_err(|_| Error::new("INVALID_SCHEMA"))?,
        crate::open_wire::OpenChange::PrecedentAdd {
            source_refs,
            scope_refs,
            conditions_text,
            result_text,
            evidence_refs,
            exclusions_text,
            ..
        } => serde_json::to_value(OpenPrecedent {
            source_refs: source_refs.clone(),
            precedent_id: resolved_refs
                .get("precedent_id")
                .cloned()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
            scope_refs: scope_refs
                .iter()
                .map(|reference| resolve_ref(reference, resolved_refs))
                .collect::<Result<Vec<_>>>()?,
            conditions_text: conditions_text.clone(),
            result_text: result_text.clone(),
            evidence_refs: evidence_refs.clone(),
            exclusions_text: exclusions_text.clone(),
        })
        .map_err(|_| Error::new("INVALID_SCHEMA"))?,
        crate::open_wire::OpenChange::ActorActivate { actor_ref, .. } => {
            serde_json::json!({"actor_ref": resolve_ref(actor_ref, resolved_refs)?})
        }
        crate::open_wire::OpenChange::ActionWait {
            actor_ref,
            duration_ms,
            ..
        } => serde_json::json!({
            "actor_ref": resolve_ref(actor_ref, resolved_refs)?,
            "duration_ms": duration_ms,
        }),
    };
    let _ = (seq, op_key);
    Ok((op, data))
}

fn resolve_ref(reference: &str, resolved_refs: &BTreeMap<String, String>) -> Result<String> {
    if reference.starts_with('$') {
        resolved_refs
            .get(reference)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))
    } else {
        Ok(reference.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_wire::{OpenObject, OpenObjectKind};

    fn position_fact(fact_id: &str, location: &str) -> OpenFact {
        OpenFact {
            fact_id: fact_id.into(),
            subject_ref: "npc-b".into(),
            predicate: "position_changed".into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: location.into(),
            },
            qualifiers: BTreeMap::new(),
            source_refs: vec!["fixture:authorized-observation".into()],
            retired: false,
        }
    }

    pub(super) fn position_event(
        projection: &OpenProjection,
        seq: u64,
        previous_event_digest: &str,
        fact: &OpenFact,
    ) -> OpenAcceptedEvent {
        let mut event: OpenAcceptedEvent = serde_json::from_value(serde_json::json!({
            "schema_version": "r1.open/1.0",
            "event_id": format!("open-event-{seq}"),
            "world_id": projection.world_id,
            "branch_id": projection.branch_id,
            "seq": seq.to_string(),
            "sim_time_ms": seq.to_string(),
            "origin_kind": "trusted_fixture",
            "actor_ref_or_none": "npc-b",
            "parent_refs": [],
            "job_ref": format!("fixture-job-{seq}"),
            "attempt_ref": format!("fixture-attempt-{seq}"),
            "origin_command_digest": format!("sha256:{:064x}", seq),
            "pack_digest": projection.pack_digest,
            "semantic_verdict_ref": format!("fixture-verdict-{seq}"),
            "source_refs": ["fixture:authorized-observation"],
            "normalized_changes": [{
                "op_key": format!("position-{seq}"),
                "op": "fact_assert",
                "data": fact,
                "resolved_refs": {}
            }],
            "resolved_refs": {},
            "visibility_receipts": [],
            "visibility_receipt_observers": {},
            "expected_pre_state_digest": projection.semantic_digest().unwrap(),
            "post_state_digest": format!("sha256:{:064x}", seq + 100),
            "previous_event_digest": previous_event_digest,
            "event_digest": "",
            "reducer_version": V1_OPEN_REDUCER_VERSION
        }))
        .unwrap();
        event.event_digest = event_digest(&event).unwrap();
        event
    }

    // These synthetic accepted-event chains were emitted by the unmodified
    // fcfe6fcb reducer. Do not regenerate them with the implementation under
    // test: even the historical mis-retirement is part of the committed digest.
    #[test]
    fn strict_replay_preserves_v1_position_histories() {
        for (bytes, expected_positions, expected_digest) in [
            (
                include_bytes!("../../tests/fixtures/open-reducer-v1/distinct-labels.json")
                    .as_slice(),
                &["hall", "library"][..],
                "sha256:aa33e42fcb3d3f71c73de83b07ffa436b99bc800e55b16290b683ded7bc03c1d",
            ),
            (
                include_bytes!("../../tests/fixtures/open-reducer-v1/equal-labels.json").as_slice(),
                &["library"][..],
                "sha256:60c402dff681b7606fe0078ddfa2e0eb0bbe388679e1929ba0d01ebee71a2933",
            ),
        ] {
            let events: Vec<OpenAcceptedEvent> = serde_json::from_slice(bytes).unwrap();
            assert_eq!(events.len(), 2);
            assert!(
                events
                    .iter()
                    .all(|event| event.reducer_version == "open-reducer/1")
            );
            let first = &events[0];
            let initial_projection =
                OpenProjection::new(&first.world_id, &first.branch_id, &first.pack_digest);
            let anchor = LegacyAnchor {
                world_id: first.world_id.clone(),
                branch_id: first.branch_id.clone(),
                head_seq: 0,
                head_digest: initial_projection.head_digest.clone(),
                schema_version: first.schema_version.clone(),
                reducer_version: "open-reducer/1".into(),
                initial_projection,
            };
            let state = DeterministicOpenReplay
                .replay_from(&anchor, &events)
                .unwrap();
            assert_eq!(state.semantic_digest().unwrap(), expected_digest);
            let mut positions = state
                .current_facts
                .values()
                .filter(|fact| !fact.retired && fact.predicate == "position")
                .map(|fact| fact.object.value.as_str())
                .collect::<Vec<_>>();
            positions.sort_unstable();
            assert_eq!(positions, expected_positions);
        }
    }

    #[test]
    fn projection_only_reconciliation_selects_latest_position_without_mutating_history() {
        let mut persisted = OpenProjection::new("world", "branch", "sha256:pack");
        let first = position_fact("fact-mirror", "loc-mirror");
        let first_event = position_event(&persisted, 1, "genesis", &first);
        persisted.current_facts.insert(first.fact_id.clone(), first);
        persisted.seq = 1;
        persisted.head_digest = first_event.event_digest.clone();
        let second = position_fact("fact-archive", "loc-archive");
        let second_event = position_event(&persisted, 2, &first_event.event_digest, &second);
        persisted
            .current_facts
            .insert(second.fact_id.clone(), second);
        persisted.seq = 2;
        persisted.head_digest = second_event.event_digest.clone();
        let before = persisted.clone();

        let reconciliation = derive_projection_only_position_reconciliation(
            &persisted,
            &[first_event, second_event],
        )
        .expect("derived read model");

        assert_eq!(persisted, before);
        assert_eq!(reconciliation.source_seq, 2);
        assert_eq!(
            reconciliation.effective_position_fact_ids["npc-b|position_changed"],
            "fact-archive"
        );
        let active = reconciliation
            .projection
            .current_facts
            .values()
            .filter(|fact| {
                fact.subject_ref == "npc-b" && fact.predicate == "position_changed" && !fact.retired
            })
            .collect::<Vec<_>>();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].object.value, "loc-archive");
        assert_eq!(reconciliation.projection.head_digest, persisted.head_digest);
        assert_ne!(
            reconciliation.source_projection_digest,
            reconciliation.derived_projection_digest
        );
    }
}

#[cfg(test)]
#[path = "reducer/position_identity_tests.rs"]
mod position_identity_tests;
