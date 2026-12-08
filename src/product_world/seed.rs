//! Publish ordered seed batches and resume a matching committed prefix.

use super::{PRODUCT_UNSUPPORTED, ProductWorldFixture};
use crate::{
    Action, ActionIntent, ActionStep, AuthContext, Error, OpenProposal, OpenRuntime,
    OpenSubmissionStatus, ResearchCommitRequest, Result,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize)]
pub struct ProductSeedSummary {
    pub mode: &'static str,
    pub world_id: String,
    pub branch_id: String,
    pub event_ids: Vec<String>,
    pub model_events: u64,
    pub unsupported: &'static [&'static str],
}

fn entity(id: &str, kind: &str, profile: &str, source_ref: &str) -> Value {
    json!({
        "op_key": format!("product-seed-entity-{id}"), "op": "entity_create",
        "source_refs": [source_ref], "local_ref": local_ref(id),
        "semantic_kind": kind, "label": id, "profile_text": profile,
    })
}

fn local_ref(id: &str) -> String {
    format!("{}{}", '$', id.replace('-', "_"))
}

fn fact_existing(
    key: &str,
    source: &str,
    subject: &str,
    predicate: &str,
    object_kind: &str,
    value: &str,
    seed_mode: &str,
) -> Value {
    json!({
        "op_key": format!("product-seed-{key}"), "op": "fact_assert",
        "source_refs": [source], "subject_ref": subject, "predicate": predicate,
        "object": {"kind": object_kind, "value": value}, "qualifiers": {"provenance": seed_mode},
    })
}

fn fact_value(
    key: &str,
    source: &str,
    subject: &str,
    predicate: &str,
    object_kind: &str,
    value: &str,
    seed_mode: &str,
) -> Value {
    let object_value = if object_kind == "ref" {
        local_ref(value)
    } else {
        value.to_owned()
    };
    json!({
        "op_key": format!("product-seed-{key}"), "op": "fact_assert",
        "source_refs": [source], "subject_ref": subject, "predicate": predicate,
        "object": {"kind": object_kind, "value": object_value}, "qualifiers": {"provenance": seed_mode},
    })
}

fn world_changes(fixture: &ProductWorldFixture) -> Vec<Value> {
    let definition = fixture.definition;
    let mut changes = Vec::new();
    for &(id, name, description) in definition.locations {
        changes.push(entity(
            id,
            "location",
            &format!("{name}。{description}"),
            definition.seed_ref,
        ));
    }
    for &(id, name, role, _) in definition.actors {
        changes.push(entity(
            id,
            "actor",
            &format!("{name}（{role}）"),
            definition.seed_ref,
        ));
        changes.push(json!({
            "op_key": format!("product-seed-activate-{id}"), "op": "actor_activate",
            "source_refs": [definition.seed_ref], "actor_ref": local_ref(id),
            "mind_seed_receipt_refs": [], "activation_reason": definition.seed_mode,
        }));
    }
    for object in definition.objects {
        changes.push(entity(
            object.id,
            object.kind,
            object.seed_profile,
            definition.seed_ref,
        ));
    }
    for environment in definition.environments {
        changes.push(entity(
            environment.id,
            "environment",
            &format!("{}。{}", environment.name, environment.description),
            definition.seed_ref,
        ));
    }
    for initial_fact in definition.initial_facts {
        changes.push(fact_value(
            initial_fact.key,
            initial_fact.source_ref,
            &local_ref(initial_fact.subject),
            initial_fact.predicate,
            initial_fact.object_kind,
            initial_fact.object_value,
            definition.seed_mode,
        ));
    }
    changes
}

/// Initialize a fresh runtime or continue its committed seed prefix before play.
pub fn seed_open_runtime(
    runtime: &mut OpenRuntime,
    fixture: &ProductWorldFixture,
) -> Result<ProductSeedSummary> {
    fixture.validate()?;
    let projection = fixture.check_runtime(runtime)?;
    let definition = fixture.definition;
    let mut batches = vec![(
        definition.seed_actor,
        definition.seed_ref.to_owned(),
        world_changes(fixture),
    )];
    for &(actor, _, _, location) in definition.actors {
        let source = format!("position:{actor}:{location}");
        let mut changes = vec![fact_existing(
            &format!("position-{actor}"),
            &source,
            actor,
            "position_changed",
            "ref",
            location,
            definition.seed_mode,
        )];
        for object in definition
            .objects
            .iter()
            .filter(|object| object.initial_owner == Some(actor))
        {
            let owner = object.initial_owner.expect("filtered owner");
            changes.push(fact_existing(
                &format!("owner-{}", object.id),
                &format!("owner:{}:{}", object.id, owner),
                object.id,
                "ownership_transferred",
                "ref",
                owner,
                definition.seed_mode,
            ));
        }
        batches.push((actor, source, changes));
    }
    let persisted = runtime.events()?;
    if projection.seq != persisted.len() as u64
        || persisted.len() > batches.len()
        || persisted
            .iter()
            .zip(&batches)
            .any(|(event, (actor, source, changes))| {
                event.actor_ref_or_none.as_deref() != Some(*actor)
                    || !event.source_refs.contains(source)
                    || !changes.iter().all(|change| {
                        event
                            .normalized_changes
                            .iter()
                            .any(|existing| change["op_key"] == existing.op_key)
                    })
            })
    {
        return Err(Error::new("INVALID_PRODUCT_SEED_PREFIX"));
    }
    let mut event_ids: Vec<String> = persisted
        .iter()
        .map(|event| event.event_id.clone())
        .collect();
    for (actor, source, changes) in batches.into_iter().skip(persisted.len()) {
        event_ids.push(commit_seed_batch(
            runtime,
            actor,
            &source,
            changes,
            definition.seed_mode,
        )?);
    }
    Ok(ProductSeedSummary {
        mode: definition.seed_mode,
        world_id: projection.world_id,
        branch_id: projection.branch_id,
        event_ids,
        model_events: 0,
        unsupported: PRODUCT_UNSUPPORTED,
    })
}

fn commit_seed_batch(
    runtime: &mut OpenRuntime,
    actor: &str,
    source: &str,
    changes: Vec<Value>,
    seed_mode: &str,
) -> Result<String> {
    let intent = ActionIntent::with_id(
        format!("product-seed-{actor}"),
        vec![ActionStep {
            step_id: "seed-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let auth = if actor == "player" {
        AuthContext::Player
    } else {
        AuthContext::Npc(actor.into())
    };
    let queued = runtime.submit_text(auth, seed_mode)?;
    let mut evidence = BTreeSet::from([source]);
    evidence.extend(
        changes
            .iter()
            .filter_map(|change| change["source_refs"][0].as_str()),
    );
    let raw = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0", "job_ref": queued.job_id,
        "candidate_id": format!("product-seed-{actor}"), "candidate_kind": "actor_outcome",
        "disposition": "propose", "reasoning_summary": seed_mode,
        "evidence_refs": evidence, "unknowns": [], "changes": changes,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    OpenProposal::parse(&raw)?;
    let committed = runtime.mock_return_with_trusted_action_intent(
        &queued.job_id,
        &raw,
        intent,
        ResearchCommitRequest {
            record_id: format!("product-seed-record-{actor}"),
            scheduler_key: format!("product-seed-scheduler-{actor}"),
            actor_id: actor.into(),
            mind_update: None,
        },
    )?;
    match (committed.status, committed.event) {
        (OpenSubmissionStatus::Accepted, Some(event)) => Ok(event.event_id),
        _ => Err(Error::new("PRODUCT_SEED_NOT_ACCEPTED")),
    }
}
