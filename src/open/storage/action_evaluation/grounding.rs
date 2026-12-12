//! Check operative transitions at the observed head. Cause text is evidence
//! for review, never an execution key or a grant of authority.
use super::{
    ActionCheck, ActionSemanticState, ActionWorldSemantics, OpenChange, OpenObjectKind,
    OpenProjection,
};
use crate::{Error, Result};
use std::collections::BTreeSet;

pub(super) fn check(
    projection: &OpenProjection,
    world: &ActionWorldSemantics,
    state: &ActionSemanticState,
    actor: &str,
    changes: &[OpenChange],
) -> Result<()> {
    let denied = || Error::new("UNAUTHORIZED_ACTION_FACT");
    let mut replaced = BTreeSet::new();
    let mut new_locations = BTreeSet::new();
    let mut basis = None;
    for change in changes {
        if let OpenChange::EntityCreate {
            local_ref,
            semantic_kind,
            ..
        } = change
            && semantic_kind == "location"
        {
            new_locations.insert(local_ref.as_str());
        }
        let OpenChange::FactAssert {
            subject_ref,
            predicate,
            object,
            qualifiers,
            source_refs,
            ..
        } = change
        else {
            continue;
        };
        if !matches!(
            predicate.as_str(),
            "position_changed" | "ownership_transferred" | "lock_state"
        ) {
            continue;
        }
        if !replaced.insert((subject_ref, predicate)) {
            return Err(denied());
        }
        // Older non-ordinary drafts still go through the same custody gate.
        if qualifiers.is_empty() && predicate == "ownership_transferred" {
            let mixed = changes.iter().any(|change| {
                matches!(change,
                    OpenChange::FactAssert { qualifiers, .. } if qualifiers.contains_key("previous")
                )
            });
            if object.kind != OpenObjectKind::Ref || mixed {
                return Err(denied());
            }
            continue;
        }
        let previous = qualifiers.get("previous").ok_or_else(denied)?;
        let cause = qualifiers
            .get("cause")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(denied)?;
        let process = qualifiers.get("world_event");
        if qualifiers
            .keys()
            .any(|k| !matches!(k.as_str(), "previous" | "cause" | "world_event"))
            || basis
                .replace((cause, process))
                .is_some_and(|other| other != (cause, process))
        {
            return Err(denied());
        }
        let old = projection.current_facts.get(previous).ok_or_else(denied)?;
        if old.retired
            || old.object.kind != OpenObjectKind::Ref
            || !source_refs
                .iter()
                .any(|id| projection.witnesses(id, actor, old))
        {
            return Err(denied());
        }
        let local = projection
            .local_rules
            .values()
            .find(|law| projection.local_rule_applies_to(law, actor));
        if local.is_some_and(|law| !source_refs.contains(&law.rule_id))
            || process.is_some_and(|id| local.map(|law| &law.rule_id) != Some(id))
        {
            return Err(denied());
        }
        if predicate == "lock_state" {
            // The host verifies the pack relation and current ownership.
            // A recipient witnesses custody, not a former holder's private rule.
            let (key, _) = state.lock_basis(actor, subject_ref).map_err(|_| denied())?;
            if object.kind != OpenObjectKind::Text
                || object.value != "unlocked"
                || old.predicate != "ownership_transferred"
                || old.subject_ref != key
                || old.object.value != actor
            {
                return Err(denied());
            }
            continue;
        }
        if old.subject_ref != *subject_ref
            || old.predicate != *predicate
            || old.object == *object
            || object.kind != OpenObjectKind::Ref
        {
            return Err(denied());
        }
        if predicate == "position_changed" {
            let location = &object.value;
            if subject_ref != actor
                || state.positions.get(actor) != Some(&old.object.value)
                || !(world
                    .entities
                    .get(location)
                    .is_some_and(|kind| kind == "location")
                    || new_locations.contains(location.as_str())
                    || projection.entities.get(location).is_some_and(|entity| {
                        entity.semantic_kind == "location"
                            && source_refs
                                .iter()
                                .any(|id| projection.witnesses_entity(id, actor, location))
                    }))
            {
                return Err(denied());
            }
        } else if old.object.value != actor
            || state.custody(actor, subject_ref, &object.value) != ActionCheck::Accepted
        {
            return Err(denied());
        }
    }
    Ok(())
}
