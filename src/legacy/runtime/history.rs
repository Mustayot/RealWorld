//! Legacy reconstruction and consistency checks on the caller's SQLite snapshot.

use super::{
    event_hash, hash_value, semantic_hash_of, valid_branch_id, validate_cancellation_transition,
};
use crate::{
    Error, Result,
    domain::{ControlState, Versions, WorldState},
    storage,
};
use rusqlite::Connection;
use std::collections::BTreeSet;

fn versions_valid(v: &Versions) -> bool {
    let has_cancellation = crate::supports_cancellation(&v.schema_version);
    let workflow_version = crate::is_workflow_version(&v.schema_version);
    let has_frontier = crate::supports_frontier(&v.schema_version);
    let autonomy_version = v.schema_version == crate::WP3B_PROTOCOL_VERSION;
    let admin_version = v.schema_version == crate::WP3C_PROTOCOL_VERSION;
    (v.schema_version == crate::LEGACY_PROTOCOL_VERSION
        || v.schema_version == crate::WP2_PROTOCOL_VERSION
        || v.schema_version == crate::WP2C_PROTOCOL_VERSION
        || has_cancellation)
        && v.rule_version == "r1.rules/0.1"
        && (workflow_version && v.reducer_version == crate::WP3A2_REDUCER_VERSION
            || has_frontier
                && ((autonomy_version && v.reducer_version == crate::WP3B_REDUCER_VERSION)
                    || (admin_version && v.reducer_version == crate::WP3C_REDUCER_VERSION)
                    || (!autonomy_version
                        && !admin_version
                        && v.reducer_version == crate::WP3A3_REDUCER_VERSION))
            || v.schema_version == crate::WP3_PROTOCOL_VERSION
                && v.reducer_version == crate::WP3_REDUCER_VERSION
            || !has_cancellation && v.reducer_version == "r1.reducer/0.1")
        && (workflow_version && v.scheduler_version == crate::WP3A2_SCHEDULER_VERSION
            || has_frontier
                && ((autonomy_version && v.scheduler_version == crate::WP3B_SCHEDULER_VERSION)
                    || (admin_version && v.scheduler_version == crate::WP3C_SCHEDULER_VERSION)
                    || (!autonomy_version
                        && !admin_version
                        && v.scheduler_version == crate::WP3A3_SCHEDULER_VERSION))
            || v.schema_version == crate::WP3_PROTOCOL_VERSION
                && v.scheduler_version == crate::WP3_SCHEDULER_VERSION
            || !has_cancellation && v.scheduler_version == "r1.scheduler/0.1")
        && ((has_frontier && v.tie_break_policy_version == crate::WP3A3_TIE_BREAK_VERSION)
            || (!has_frontier && v.tie_break_policy_version == "r1.tie-break/0.1"))
        && v.perception_version == "r1.perception/0.1"
        && (((v.schema_version == crate::WP2C_PROTOCOL_VERSION || has_cancellation)
            && v.observation_version == crate::WP2C_OBSERVATION_VERSION)
            || (v.schema_version != crate::WP2C_PROTOCOL_VERSION
                && !has_cancellation
                && v.observation_version == "r1.observation/0.1"))
        && v.mind_update_version == "r1.mind/0.1"
        && ((v.schema_version == crate::LEGACY_PROTOCOL_VERSION
            && v.retrieval_version == "r1.retrieval/0.1")
            || (v.schema_version == crate::WP2_PROTOCOL_VERSION
                && v.retrieval_version == crate::WP2_RETRIEVAL_VERSION)
            || ((v.schema_version == crate::WP2C_PROTOCOL_VERSION || has_cancellation)
                && v.retrieval_version == crate::WP2_RETRIEVAL_VERSION))
        && v.prng_version == "splitmix64/1"
}

pub(super) fn validate_state(s: &WorldState) -> Result<()> {
    if !versions_valid(&s.versions) {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    if s.physical_state.actors.len() != 6
        || s.physical_state.locations.len() != 3
        || s.physical_state.items.len() != 2
        || s.world_identity.world_id != "world-r1-baseline"
        || !valid_branch_id(&s.world_identity.branch_id)
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    for (id, a) in &s.physical_state.actors {
        if !s.principals.contains_key(id)
            || !s.physical_state.locations.contains_key(&a.location_id)
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for item in s.physical_state.items.values() {
        if item.quantity != 1
            || !(s.physical_state.actors.contains_key(&item.owner_id)
                || s.physical_state.locations.contains_key(&item.owner_id))
        {
            return Err(Error::new("RESOURCE_CONFLICT"));
        }
    }
    for (id, r) in &s.perception_receipts {
        if id != &r.receipt_id
            || !s.principals.contains_key(&r.observer_id)
            || r.perceived_sim_time_ms > s.sim_time_ms
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    if s.versions.schema_version == crate::WP2C_PROTOCOL_VERSION
        || crate::supports_cancellation(&s.versions.schema_version)
    {
        for (id, observation) in &s.observations {
            let point_kind =
                crate::observation::ObservationPointKind::parse(&observation.point_kind)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if id != &observation.observation_id
                || observation.observer_id.is_empty()
                || !s.principals.contains_key(&observation.observer_id)
                || observation.text.is_empty() && observation.permitted_payload.is_empty()
                || observation.source_receipts.is_empty()
                || observation.source_event_refs.is_empty()
                || observation.source_receipts.iter().any(|receipt_id| {
                    s.perception_receipts.get(receipt_id).is_none_or(|receipt| {
                        receipt.observer_id != observation.observer_id
                            || !observation
                                .source_event_refs
                                .contains(&receipt.source_event_ref)
                    })
                })
                || observation.source_event_refs.iter().any(|event_id| {
                    event_id.is_empty() || !event_id.is_ascii() || event_id.len() > 128
                })
                || observation.sim_time_ms > s.sim_time_ms
                || observation.public_cursor.is_empty()
                || observation.public_cursor
                    != crate::observation::observation_cursor(
                        &s.world_identity.world_id,
                        &s.world_identity.branch_id,
                        &observation.observer_id,
                        &observation.observation_id,
                        &observation.source_event_refs,
                    )
                || (observation.response_required
                    && !matches!(
                        point_kind,
                        crate::observation::ObservationPointKind::Danger
                            | crate::observation::ObservationPointKind::Decision
                            | crate::observation::ObservationPointKind::Interaction
                    ))
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for (id, barrier) in &s.response_barriers {
            let observation = s
                .observations
                .get(&barrier.observation_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let allow_avoid = barrier.allowed_responses.len() == 2
                && barrier
                    .allowed_responses
                    .iter()
                    .filter(|choice| choice.as_str() == "allow")
                    .count()
                    == 1
                && barrier
                    .allowed_responses
                    .iter()
                    .filter(|choice| choice.as_str() == "avoid")
                    .count()
                    == 1;
            let resolution_valid = barrier
                .resolution
                .as_deref()
                .is_none_or(|choice| choice == "allow" || choice == "avoid");
            if id != &barrier.barrier_id
                || barrier.owner_id != "player"
                || !observation.response_required
                || barrier.blocked_task_id.is_empty()
                || !allow_avoid
                || !["pending", "resolved"].contains(&barrier.status.as_str())
                || !resolution_valid
                || barrier.status == "pending" && barrier.resolution.is_some()
                || barrier.status == "resolved" && barrier.resolution.is_none()
                || barrier.status == "pending"
                    && !s.scheduled_tasks.contains_key(&barrier.blocked_task_id)
                || barrier.created_event_ref.is_empty()
                || !barrier.created_event_ref.is_ascii()
                || barrier.resolved_event_ref.as_ref().is_some_and(|event_id| {
                    event_id.is_empty() || !event_id.is_ascii() || event_id.len() > 128
                })
                || barrier.status == "resolved" && barrier.resolved_event_ref.is_none()
                || barrier.status == "pending" && barrier.resolved_event_ref.is_some()
                || barrier.public_cursor != observation.public_cursor
                || barrier.public_cursor.is_empty()
                || crate::supports_cancellation(&s.versions.schema_version)
                    && barrier.status == "resolved"
                    && barrier.resolution.as_deref() == Some("avoid")
                    && !s.cancelled_tasks.contains_key(&barrier.blocked_task_id)
                || crate::supports_cancellation(&s.versions.schema_version)
                    && barrier.status == "resolved"
                    && barrier.resolution.as_deref() == Some("allow")
                    && s.cancelled_tasks.contains_key(&barrier.blocked_task_id)
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
    }
    for b in s.beliefs.values() {
        if b.confidence_bps > 10000
            || !["observation", "hearsay", "inference", "not_applicable"]
                .contains(&b.source_mode.as_str())
            || b.evidence_receipts.iter().any(|id| {
                s.perception_receipts
                    .get(id)
                    .is_none_or(|r| r.observer_id != b.owner_id)
            })
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for strategy in s.strategies.values() {
        if strategy
            .confidence_bps
            .is_some_and(|confidence| confidence > 10_000)
            || !["observation", "hearsay", "inference", "not_applicable"]
                .contains(&strategy.source_mode.as_str())
            || strategy.evidence_receipts.iter().any(|id| {
                s.perception_receipts
                    .get(id)
                    .is_none_or(|receipt| receipt.observer_id != strategy.owner_id)
            })
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for m in s.memories.values() {
        if m.evidence_receipts.iter().any(|id| {
            s.perception_receipts
                .get(id)
                .is_none_or(|r| r.observer_id != m.owner_id)
        }) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for (id, t) in &s.scheduled_tasks {
        let marker_source = matches!(
            t.mock_effect.as_ref(),
            Some(crate::MockEffect::Marker { .. })
        );
        let planned_id_valid = t.planned_mind_job_id.as_ref().is_none_or(|planned_id| {
            !planned_id.is_empty() && planned_id.is_ascii() && planned_id.len() <= 128
        });
        if id != &t.task_id
            || t.status != "pending"
            || !s.principals.contains_key(&t.owner_id)
            || t.earliest_effect_time_ms > t.due_sim_time_ms
            || t.remaining_duration_ms != t.due_sim_time_ms.saturating_sub(s.sim_time_ms)
            || !planned_id_valid
            || marker_source != t.planned_mind_job_id.is_some()
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if let Some(goal_id) = &t.goal_id {
            let goal = s
                .goals
                .values()
                .find(|goal| goal.goal_id == *goal_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if goal.owner_id != t.owner_id
                || matches!(
                    t.mock_effect.as_ref(),
                    Some(crate::MockEffect::Communicate { recipient_id, .. })
                        if !crate::mock_runtime::goal_allows_recipient(goal_id, recipient_id)
                )
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        } else if matches!(
            t.mock_effect.as_ref(),
            Some(crate::MockEffect::Communicate { .. })
        ) {
            return Err(
                if s.versions.schema_version == crate::LEGACY_PROTOCOL_VERSION {
                    Error::new("UNSUPPORTED_VERSION")
                } else {
                    Error::new("CORRUPT_STATE")
                },
            );
        }
    }
    if !crate::supports_cancellation(&s.versions.schema_version) && !s.cancelled_tasks.is_empty() {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    for (id, cancellation) in &s.cancelled_tasks {
        if id != &cancellation.task_id
            || id.is_empty()
            || !id.is_ascii()
            || id.len() > 128
            || s.scheduled_tasks.contains_key(id)
            || cancellation.cause_task_id.is_empty()
            || !cancellation.cause_task_id.is_ascii()
            || cancellation.cause_task_id.len() > 128
            || cancellation.cancellation_event_ref.is_empty()
            || !cancellation.cancellation_event_ref.is_ascii()
            || cancellation.cancellation_event_ref.len() > 128
            || cancellation.reason.is_empty()
            || cancellation.reason.len() > 1024
            || !matches!(
                cancellation.source_kind.as_str(),
                "player_avoid" | "dependency_propagation"
            )
            || cancellation.source_kind == "player_avoid"
                && cancellation.cause_task_id != cancellation.task_id
            || cancellation.source_kind == "dependency_propagation"
                && (cancellation.cause_task_id == cancellation.task_id
                    || !s.cancelled_tasks.contains_key(&cancellation.cause_task_id))
            || s.accepted_command_results.values().any(|result| {
                result.task_id.as_deref() == Some(cancellation.task_id.as_str())
                    && result.command_kind != "PlayerResponse"
                    && !has_settled_cancelled_rejection(s, &cancellation.task_id)
            })
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    let mut planned_job_ids = BTreeSet::new();
    for task in s.scheduled_tasks.values() {
        if let Some(job_id) = &task.planned_mind_job_id
            && (s.scheduled_tasks.contains_key(job_id)
                || s.mind_obligations.contains_key(job_id)
                || !planned_job_ids.insert(job_id.as_str()))
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    for (id, job) in &s.mind_obligations {
        let mut target_set = BTreeSet::new();
        if id != &job.job_id
            || job.branch_id != s.world_identity.branch_id
            || !s.principals.contains_key(&job.holder)
            || !["pending", "accepted", "cancelled"].contains(&job.status.as_str())
            || job.layer_targets.is_empty()
            || job.layer_targets.iter().any(|layer| {
                !["personality", "belief", "strategy"].contains(&layer.as_str())
                    || !target_set.insert(layer.as_str())
            })
            || job.trigger_receipts.is_empty()
            || job.trigger_receipts.iter().any(|receipt_id| {
                s.perception_receipts
                    .get(receipt_id)
                    .is_none_or(|receipt| receipt.observer_id != job.holder)
            })
            || job.record_ids.len() != job.layer_targets.len()
            || job.record_ids.iter().any(|(layer, record_id)| {
                !job.layer_targets.contains(layer)
                    || record_id.is_empty()
                    || !record_id.is_ascii()
                    || record_id.len() > 128
            })
            || job.base_mind_versions.iter().any(|(layer, version)| {
                !["personality", "belief", "strategy"].contains(&layer.as_str())
                    || crate::parse_counter(version).is_err()
            })
            || (job.status == "pending"
                && (job.accepted_event_ref.is_some() || job.accepted_proposal_digest.is_some()))
            || (job.status == "accepted"
                && (job.accepted_event_ref.is_none() || job.accepted_proposal_digest.is_none()))
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    for (id, audit) in &s.interpretations {
        if id != &audit.audit_id
            || !s.mind_obligations.get(&audit.job_id).is_some_and(|job| {
                job.holder == audit.owner_id
                    && job.status == "accepted"
                    && job.accepted_event_ref.as_deref() == Some(audit.event_id.as_str())
            })
            || !["personality", "belief", "strategy"].contains(&audit.layer.as_str())
            || crate::parse_counter(&audit.before_version)
                .ok()
                .and_then(|before| before.checked_add(1))
                != crate::parse_counter(&audit.after_version).ok()
            || audit.evidence_receipts.iter().any(|receipt_id| {
                s.perception_receipts
                    .get(receipt_id)
                    .is_none_or(|receipt| receipt.observer_id != audit.owner_id)
            })
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    for action in s.inflight_actions.values() {
        if !s.scheduled_tasks.contains_key(&action.task_id) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    crate::action::validate_workflow_state(s)?;
    crate::summary::validate_state_summaries(s)?;
    if crate::supports_frontier(&s.versions.schema_version) {
        if s.frontier_progress_budget.is_none()
            || s.actor_fairness.len() != s.physical_state.actors.len()
            || s.actor_fairness
                .iter()
                .any(|(id, fair)| id != &fair.actor_id || !s.physical_state.actors.contains_key(id))
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        for (id, candidate) in &s.frontier_admissions {
            if id != &candidate.candidate_id
                || candidate.owner_id.is_empty()
                || !s.principals.contains_key(&candidate.owner_id)
                || candidate.read_keys.is_empty()
                || candidate.write_keys.is_empty()
                || candidate
                    .read_keys
                    .iter()
                    .any(|key| !candidate.read_snapshot.values.contains_key(key))
                || !matches!(
                    candidate.status.as_str(),
                    "admitted" | "ready" | "settled" | "cancelled" | "invalidated"
                )
                || candidate.frontier_id.as_ref().is_some_and(|group_id| {
                    !s.frontier_groups
                        .get(group_id)
                        .is_some_and(|group| group.member_candidate_ids.contains(id))
                })
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for (id, group) in &s.frontier_groups {
            if id != &group.group_id
                || group.member_candidate_ids.is_empty()
                || group
                    .member_candidate_ids
                    .windows(2)
                    .any(|pair| pair[0] >= pair[1])
                || group.member_candidate_ids.iter().any(|candidate_id| {
                    !s.frontier_admissions
                        .get(candidate_id)
                        .is_some_and(|candidate| candidate.frontier_id.as_deref() == Some(id))
                })
                || !matches!(
                    group.phase.as_str(),
                    "collecting" | "ready" | "ordered" | "settling" | "settled" | "halted"
                )
                || group.settled_index as usize > group.ordered_candidate_ids.len()
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        if s.actor_fairness.values().any(|fair| fair.service_debt > 5) {
            return Err(Error::new("CORRUPT_STATE"));
        }
    } else if !s.frontier_admissions.is_empty()
        || !s.frontier_groups.is_empty()
        || !s.actor_fairness.is_empty()
        || s.frontier_progress_budget.is_some()
    {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    Ok(())
}

fn has_settled_cancelled_rejection(state: &WorldState, task_id: &str) -> bool {
    crate::supports_frontier(&state.versions.schema_version)
        && state.frontier_admissions.values().any(|candidate| {
            candidate.task_id.as_deref() == Some(task_id)
                && candidate.status == "settled"
                && candidate.result_reason.as_deref() == Some("CANCELLED")
        })
}

/// Reconstruct accepted effects, independently of adjudication and of the current projection.
pub(crate) fn replay_store(conn: &Connection) -> Result<(WorldState, String, u64)> {
    let mut state = storage::read_genesis(conn)?;
    validate_state(&state)?;
    let mut previous = hash_value(&state)?;
    let mut seq = 0u64;
    let mut known = BTreeSet::from([state.world_identity.genesis_event_id.clone()]);
    for event in storage::read_events(conn)? {
        seq = seq.checked_add(1).ok_or_else(|| Error::new("OVERFLOW"))?;
        if event.seq != seq
            || event.schema_version != state.versions.schema_version
            || event.branch_id != state.world_identity.branch_id
            || event.prev_hash != previous
            || event.post_hash != event_hash(&event)?
            || event.sim_time_ms < state.sim_time_ms
            || event.applied_effects.sim_time_ms != event.sim_time_ms
            || !versions_valid(&event.versions)
            || event.causal_parents.iter().any(|id| !known.contains(id))
            || known.contains(&event.event_id)
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let current_event_id = event.event_id.as_str();
        for receipt in event.applied_effects.perception_receipts.values() {
            if receipt.source_event_ref != current_event_id
                && !known.contains(&receipt.source_event_ref)
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        if event.schema_version == crate::WP2C_PROTOCOL_VERSION
            || crate::supports_cancellation(&event.schema_version)
        {
            for observation in event.applied_effects.observations.values() {
                if observation
                    .source_event_refs
                    .iter()
                    .any(|source| source != current_event_id && !known.contains(source))
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                for receipt_id in &observation.source_receipts {
                    let receipt = event
                        .applied_effects
                        .perception_receipts
                        .get(receipt_id)
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    if receipt.observer_id != observation.observer_id
                        || !observation
                            .source_event_refs
                            .contains(&receipt.source_event_ref)
                    {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                }
            }
            for barrier in event.applied_effects.response_barriers.values() {
                if (barrier.created_event_ref != current_event_id
                    && !known.contains(&barrier.created_event_ref))
                    || barrier.resolved_event_ref.as_ref().is_some_and(|event_id| {
                        event_id != current_event_id && !known.contains(event_id)
                    })
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
            if crate::supports_cancellation(&event.schema_version) {
                for cancellation in event.applied_effects.cancelled_tasks.values() {
                    if cancellation.cancellation_event_ref != current_event_id
                        && !known.contains(&cancellation.cancellation_event_ref)
                    {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                    if cancellation.cancellation_event_ref == current_event_id
                        && event.event_type != "PlayerResponse"
                    {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                }
            }
        }
        validate_cancellation_transition(
            &state,
            &event.applied_effects,
            event.event_type.as_str(),
            current_event_id,
        )?;
        for summary in event.applied_effects.summaries.values() {
            if summary.created_event_ref != current_event_id
                && !known.contains(&summary.created_event_ref)
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
            for receipt_id in &summary.evidence_receipts {
                let receipt = event
                    .applied_effects
                    .perception_receipts
                    .get(receipt_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if receipt.source_event_ref != current_event_id
                    && !known.contains(&receipt.source_event_ref)
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
        }
        for job in event.applied_effects.mind_obligations.values() {
            if job
                .accepted_event_ref
                .as_deref()
                .is_some_and(|id| id != current_event_id && !known.contains(id))
                || job
                    .cancellation_event_ref
                    .as_deref()
                    .is_some_and(|id| id != current_event_id && !known.contains(id))
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for audit in event.applied_effects.interpretations.values() {
            if audit.event_id != current_event_id && !known.contains(&audit.event_id) {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        if event.event_type == "MindUpdate" {
            let accepted_job = event
                .applied_effects
                .mind_obligations
                .values()
                .find(|job| job.accepted_event_ref.as_deref() == Some(current_event_id))
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let mut required_parents = BTreeSet::new();
            for audit in event
                .applied_effects
                .interpretations
                .values()
                .filter(|audit| audit.job_id == accepted_job.job_id)
            {
                for receipt_id in &audit.evidence_receipts {
                    let receipt = event
                        .applied_effects
                        .perception_receipts
                        .get(receipt_id)
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    required_parents.insert(receipt.source_event_ref.clone());
                }
            }
            for receipt_id in &accepted_job.trigger_receipts {
                let receipt = event
                    .applied_effects
                    .perception_receipts
                    .get(receipt_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                required_parents.insert(receipt.source_event_ref.clone());
            }
            if required_parents
                .iter()
                .any(|parent| !event.causal_parents.contains(parent))
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for draw in &event.rng_outcomes {
            crate::parse_counter(draw)?;
        }
        validate_state(&event.applied_effects)?;
        known.insert(event.event_id.clone());
        previous = event.post_hash;
        state = event.applied_effects;
    }
    Ok((state, previous, seq))
}

/// Validate the persisted projection and control against the accepted history.
pub(crate) fn load_checked(conn: &Connection) -> Result<(WorldState, ControlState)> {
    let meta_schema = storage::read_meta(conn, "schema_version")?
        .ok_or_else(|| Error::new("UNSUPPORTED_VERSION"))?;
    if meta_schema != crate::LEGACY_PROTOCOL_VERSION
        && meta_schema != crate::WP2_PROTOCOL_VERSION
        && meta_schema != crate::WP2C_PROTOCOL_VERSION
        && meta_schema != crate::WP3_PROTOCOL_VERSION
        && meta_schema != crate::WP3A2_PROTOCOL_VERSION
        && meta_schema != crate::WP3A3_PROTOCOL_VERSION
        && meta_schema != crate::WP3B_PROTOCOL_VERSION
        && meta_schema != crate::WP3C_PROTOCOL_VERSION
    {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    let state = storage::read_world_state(conn)?;
    if state.versions.schema_version != meta_schema {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    validate_state(&state)?;
    if semantic_hash_of(&state)? != storage::read_semantic_hash(conn)? {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let (replayed, _, head) = replay_store(conn)?;
    if hash_value(&state)? != hash_value(&replayed)? {
        return Err(Error::new("CORRUPT_STATE"));
    }
    storage::validate_mirrors(conn, &state)?;
    let control = storage::read_control(conn)?;
    if control.head_seq != head
        || control.sim_time_ms != state.sim_time_ms
        || !["PAUSED", "RUNNING", "CLOSED"].contains(&control.run_state.as_str())
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok((state, control))
}
