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

impl ProductWorldFixture {
    /// Bind the logical location used by movement to its seed entity, rather
    /// than equating later objects with the same display label to the room.
    pub(crate) fn canonical_location<'a>(
        &self,
        state: &'a crate::OpenProjection,
        location: &str,
    ) -> Option<&'a str> {
        use sha2::{Digest, Sha256};
        if !self.location_ids().contains(&location) {
            return None;
        }
        let suffix = Sha256::digest(format!("product-seed-entity-{location}").as_bytes());
        // The generic seed publishes the world entities as its first batch.
        let key = format!("entity-1-{:x}", base16ct::HexDisplay(&suffix));
        state
            .entities
            .get(&key)
            .filter(|entity| {
                entity.semantic_kind == "location"
                    && entity.label == location
                    && entity.source_refs == [self.definition.seed_ref]
            })
            .map(|entity| entity.entity_id.as_str())
    }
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
    if projection.seq != persisted.len() as u64 || persisted.len() > batches.len() {
        return Err(Error::new("INVALID_PRODUCT_SEED_PREFIX"));
    }
    for (event, (actor, source, changes)) in persisted.iter().zip(&batches) {
        let raw = seed_proposal(&event.job_ref, actor, source, changes, definition.seed_mode)?;
        let digest = OpenProposal::parse(&raw)?.digest()?;
        if event.actor_ref_or_none.as_deref() != Some(*actor)
            || !runtime.committed_proposal_matches(event, &digest)?
        {
            return Err(Error::new("INVALID_PRODUCT_SEED_PREFIX"));
        }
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
    let queued = runtime.submit_seed_batch(auth, seed_mode, actor)?;
    let raw = seed_proposal(&queued.job_id, actor, source, &changes, seed_mode)?;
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

fn seed_proposal(
    job_id: &str,
    actor: &str,
    source: &str,
    changes: &[Value],
    seed_mode: &str,
) -> Result<Vec<u8>> {
    let mut evidence = BTreeSet::from([source]);
    evidence.extend(
        changes
            .iter()
            .filter_map(|change| change["source_refs"][0].as_str()),
    );
    serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0", "job_ref": job_id,
        "candidate_id": format!("product-seed-{actor}"), "candidate_kind": "actor_outcome",
        "disposition": "propose", "reasoning_summary": seed_mode,
        "evidence_refs": evidence, "unknowns": [], "changes": changes,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))
}

#[cfg(test)]
pub(super) fn commit_first_reviewed(
    runtime: &mut OpenRuntime,
    fixture: &ProductWorldFixture,
) -> Result<String> {
    let d = fixture.definition;
    commit_seed_batch(
        runtime,
        d.seed_actor,
        d.seed_ref,
        world_changes(fixture),
        d.seed_mode,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_world::{MOUNTAIN_INN_WORLD_ID, PRODUCT_WORLD_ID};

    fn check_proper_prefix(world_id: &str) {
        let fixture = ProductWorldFixture::for_world_id(world_id).unwrap();
        let mut fresh = OpenRuntime::new_in_memory(fixture.open_pack().clone()).unwrap();
        let complete = seed_open_runtime(&mut fresh, &fixture).unwrap();
        assert!(complete.event_ids.len() > 1);

        let mut resumed = OpenRuntime::new_in_memory(fixture.open_pack().clone()).unwrap();
        let definition = fixture.definition;
        let first_id = commit_seed_batch(
            &mut resumed,
            definition.seed_actor,
            definition.seed_ref,
            world_changes(&fixture),
            definition.seed_mode,
        )
        .unwrap();
        let prefix = resumed.events().unwrap();
        assert_eq!(prefix.len(), 1);
        assert_eq!(first_id, complete.event_ids[0]);

        let result = seed_open_runtime(&mut resumed, &fixture).unwrap();
        assert_eq!(result.event_ids, complete.event_ids);
        assert_eq!(result.model_events, 0);
        let history = resumed.events().unwrap();
        let projection = resumed.projection().unwrap();
        assert!(history.starts_with(&prefix));
        assert_eq!(history, fresh.events().unwrap());
        assert_eq!(projection, fresh.projection().unwrap());

        let repeated = seed_open_runtime(&mut resumed, &fixture).unwrap();
        assert_eq!(repeated.event_ids, complete.event_ids);
        assert_eq!(resumed.events().unwrap(), history);
        assert_eq!(resumed.projection().unwrap(), projection);
    }

    fn check_mismatched_prefix(world_id: &str) {
        let fixture = ProductWorldFixture::for_world_id(world_id).unwrap();
        let mut runtime = OpenRuntime::new_in_memory(fixture.open_pack().clone()).unwrap();
        let definition = fixture.definition;
        let mut changes = world_changes(&fixture);
        assert_eq!(changes[0]["op"], "entity_create");
        changes[0]["profile_text"] = json!("different committed location profile");
        commit_seed_batch(
            &mut runtime,
            definition.seed_actor,
            definition.seed_ref,
            changes,
            definition.seed_mode,
        )
        .unwrap();
        let history = runtime.events().unwrap();
        let projection = runtime.projection().unwrap();
        assert_eq!(history.len(), 1);

        let error = seed_open_runtime(&mut runtime, &fixture).unwrap_err();
        assert_eq!(error.code(), "INVALID_PRODUCT_SEED_PREFIX");
        assert_eq!(runtime.events().unwrap(), history);
        assert_eq!(runtime.projection().unwrap(), projection);
    }

    #[test]
    fn a_peer_with_identical_actor_and_text_is_not_a_seed_job() {
        let fixture = ProductWorldFixture::for_world_id(PRODUCT_WORLD_ID).unwrap();
        let mut runtime = OpenRuntime::new_in_memory(fixture.open_pack().clone()).unwrap();
        let definition = fixture.definition;
        let auth = if definition.seed_actor == "player" {
            AuthContext::Player
        } else {
            AuthContext::Npc(definition.seed_actor.into())
        };
        let peer = runtime.submit_text(auth, definition.seed_mode).unwrap();
        for _ in 0..2 {
            assert_eq!(
                seed_open_runtime(&mut runtime, &fixture)
                    .unwrap_err()
                    .code(),
                "PRODUCT_JOB_CONFLICT"
            );
            assert!(runtime.events().unwrap().is_empty());
        }
        runtime
            .cancel_job(&peer.job_id, "withdraw unrelated input")
            .unwrap();
        assert!(
            !seed_open_runtime(&mut runtime, &fixture)
                .unwrap()
                .event_ids
                .is_empty()
        );
    }

    #[test]
    fn archive_seed_resumes_committed_proper_prefix() {
        check_proper_prefix(PRODUCT_WORLD_ID);
    }

    #[test]
    fn snowbound_inn_seed_resumes_committed_proper_prefix() {
        check_proper_prefix(MOUNTAIN_INN_WORLD_ID);
    }

    #[test]
    fn archive_seed_rejects_mismatched_committed_prefix() {
        check_mismatched_prefix(PRODUCT_WORLD_ID);
    }

    #[test]
    fn snowbound_inn_seed_rejects_mismatched_committed_prefix() {
        check_mismatched_prefix(MOUNTAIN_INN_WORLD_ID);
    }
}
