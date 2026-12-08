//! Pure scheduling policy for the deterministic mock-runtime surface.

use crate::domain::{ControlState, ImpactEnvelope, TaskRecord, WorldState};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) enum Plan {
    Diagnostic(&'static str),
    Idle,
    Waiting(&'static str),
    Action {
        task_id: String,
        candidate_ids: Vec<String>,
        event_time_ms: u64,
        rng_draw: Option<u64>,
        rng_state_after: Option<u64>,
    },
}

fn task_is_accepted(state: &WorldState, task_id: &str) -> bool {
    // A rejected B step is an observed causal failure, not a successful
    // dependency.  Keeping this guard at the shared dependency seam prevents
    // a later step from running merely because the rejected step has left the
    // pending-task map.
    if state.frontier_admissions.values().any(|candidate| {
        candidate.task_id.as_deref() == Some(task_id)
            && candidate.status == "settled"
            && candidate.result_reason.is_some()
            && state
                .goal_plans
                .values()
                .any(|plan| plan.steps.iter().any(|step| step == task_id))
    }) {
        return false;
    }
    if state
        .mind_obligations
        .get(task_id)
        .is_some_and(|job| job.status == "accepted")
    {
        return true;
    }
    state.accepted_command_results.values().any(|result| {
        result.task_id.as_deref() == Some(task_id)
            && matches!(
                result.command_kind.as_str(),
                "MoveCompleted"
                    | "ThreatPrelude"
                    | "MockTaskCompleted"
                    | "MockTaskRejected"
                    | "MockCommunication"
                    | "ActionStepAccepted"
            )
    })
}

pub(crate) fn task_is_cancelled(state: &WorldState, task_id: &str) -> bool {
    if crate::supports_cancellation(&state.versions.schema_version) {
        return state.cancelled_tasks.contains_key(task_id);
    }
    state.response_barriers.values().any(|barrier| {
        barrier.blocked_task_id == task_id
            && barrier.status == "resolved"
            && barrier.resolution.as_deref() == Some("avoid")
    })
}

fn planned_mind_source<'a>(state: &'a WorldState, job_id: &str) -> Option<&'a TaskRecord> {
    state
        .scheduled_tasks
        .values()
        .find(|task| task.planned_mind_job_id.as_deref() == Some(job_id))
}

fn has_planned_mind_source(state: &WorldState, job_id: &str) -> bool {
    planned_mind_source(state, job_id).is_some()
}

fn dependencies_ready(state: &WorldState, task: &TaskRecord) -> bool {
    task.dependency_ids.iter().all(|dependency_id| {
        !state.scheduled_tasks.contains_key(dependency_id) && task_is_accepted(state, dependency_id)
    })
}

fn response_barrier_blocks(state: &WorldState, task_id: &str) -> bool {
    state
        .response_barriers
        .values()
        .any(|barrier| barrier.status == "pending" && barrier.blocked_task_id == task_id)
}

fn depends_transitively_on(state: &WorldState, descendant: &TaskRecord, ancestor_id: &str) -> bool {
    let mut pending = descendant.dependency_ids.clone();
    let mut visited = BTreeSet::new();
    while let Some(dependency_id) = pending.pop() {
        if dependency_id == ancestor_id {
            return true;
        }
        if !visited.insert(dependency_id.clone()) {
            continue;
        }
        let dependency = state
            .scheduled_tasks
            .get(&dependency_id)
            .or_else(|| planned_mind_source(state, &dependency_id));
        if let Some(dependency) = dependency {
            if dependency.task_id == ancestor_id {
                return true;
            }
            if dependency.task_id != dependency_id && !visited.insert(dependency.task_id.clone()) {
                continue;
            }
            pending.extend(dependency.dependency_ids.iter().cloned());
        }
    }
    false
}

fn dependencies_ready_outside_group(
    state: &WorldState,
    task: &TaskRecord,
    group_ids: &BTreeSet<String>,
) -> bool {
    task.dependency_ids.iter().all(|dependency_id| {
        group_ids.contains(dependency_id)
            || planned_mind_source(state, dependency_id)
                .is_some_and(|source| group_ids.contains(&source.task_id))
            || (!state.scheduled_tasks.contains_key(dependency_id)
                && task_is_accepted(state, dependency_id))
    })
}

fn missing_dependency(state: &WorldState) -> bool {
    state.scheduled_tasks.values().any(|task| {
        task.dependency_ids.iter().any(|dependency_id| {
            !state.scheduled_tasks.contains_key(dependency_id)
                && !task_is_accepted(state, dependency_id)
                && !task_is_cancelled(state, dependency_id)
                && !state.mind_obligations.contains_key(dependency_id)
                && !has_planned_mind_source(state, dependency_id)
        })
    })
}

fn has_cancelled_dependency(state: &WorldState) -> bool {
    state.scheduled_tasks.values().any(|task| {
        task.dependency_ids
            .iter()
            .any(|dependency_id| task_is_cancelled(state, dependency_id))
    })
}

pub(crate) fn replan_required(state: &WorldState) -> bool {
    state.scheduled_tasks.values().any(|task| {
        task.dependency_ids.iter().any(|dependency_id| {
            state.frontier_admissions.values().any(|candidate| {
                candidate.task_id.as_deref() == Some(dependency_id.as_str())
                    && candidate.status == "settled"
                    && candidate.result_reason.is_some()
                    && state
                        .goal_plans
                        .values()
                        .any(|plan| plan.steps.iter().any(|step| step == dependency_id))
            })
        })
    })
}

fn has_pending_cycle(state: &WorldState) -> bool {
    fn visit(id: &str, state: &WorldState, marks: &mut BTreeMap<String, u8>) -> bool {
        match marks.get(id).copied().unwrap_or(0) {
            1 => return true,
            2 => return false,
            _ => {}
        }
        marks.insert(id.to_string(), 1);
        if let Some(task) = state.scheduled_tasks.get(id) {
            for dependency_id in &task.dependency_ids {
                let source_task_id = if state.scheduled_tasks.contains_key(dependency_id) {
                    Some(dependency_id.as_str())
                } else {
                    planned_mind_source(state, dependency_id).map(|source| source.task_id.as_str())
                };
                if source_task_id.is_some_and(|source| visit(source, state, marks)) {
                    return true;
                }
            }
        }
        marks.insert(id.to_string(), 2);
        false
    }

    let mut marks = BTreeMap::new();
    state
        .scheduled_tasks
        .keys()
        .any(|id| visit(id, state, &mut marks))
}

pub(crate) fn scopes_overlap(left: &TaskRecord, right: &TaskRecord) -> bool {
    let a = &left.impact_envelope;
    let b = &right.impact_envelope;
    a.global_unknown
        || b.global_unknown
        || intersects(&a.entity_ids, &b.entity_ids)
        || intersects(&a.resource_ids, &b.resource_ids)
        || intersects(&a.location_ids, &b.location_ids)
        || intersects(&a.recipient_ids, &b.recipient_ids)
}

fn intersects(left: &[String], right: &[String]) -> bool {
    left.iter().any(|id| right.iter().any(|other| id == other))
}

fn pending_decision_frontier(state: &WorldState) -> Option<u64> {
    state
        .scheduled_tasks
        .values()
        .filter_map(|task| task.decision_barrier_time_ms)
        .min()
}

fn global_unknown_blocks(state: &WorldState, candidate: &TaskRecord, time: u64) -> bool {
    state.scheduled_tasks.values().any(|task| {
        let founded_downstream_completion = task.task_kind != "mock_decision"
            && task.due_sim_time_ms >= candidate.due_sim_time_ms
            && depends_transitively_on(state, task, &candidate.task_id);
        task.task_id != candidate.task_id
            && task.impact_envelope.global_unknown
            && task.earliest_effect_time_ms <= time
            && !founded_downstream_completion
            && !(candidate.impact_envelope.global_unknown
                && task.earliest_effect_time_ms == candidate.earliest_effect_time_ms
                && task.due_sim_time_ms == candidate.due_sim_time_ms
                && dependencies_ready(state, task))
    })
}

fn completion_allowed_at_frontier(
    state: &WorldState,
    candidate: &TaskRecord,
    time: u64,
    frontier: Option<u64>,
    unresolved_decisions: &[String],
) -> bool {
    let Some(frontier) = frontier else {
        return true;
    };
    if time > frontier {
        return false;
    }
    if time < frontier {
        return true;
    }
    !unresolved_decisions.iter().any(|id| {
        state.scheduled_tasks.get(id).is_some_and(|decision| {
            decision
                .decision_barrier_time_ms
                .is_some_and(|barrier| barrier <= time)
                && (decision.impact_envelope.global_unknown
                    || (candidate.task_kind != "action_wait"
                        && scopes_overlap(candidate, decision)))
        })
    })
}

fn same_time_decision_groups(state: &WorldState) -> Vec<Vec<String>> {
    let mut by_time: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for task in state.scheduled_tasks.values() {
        if let Some(time) = task.decision_barrier_time_ms {
            by_time.entry(time).or_default().push(task.task_id.clone());
        }
    }

    let mut groups = Vec::new();
    for (_, mut ids) in by_time {
        ids.sort();
        let mut unseen: BTreeSet<String> = ids.iter().cloned().collect();
        while let Some(first) = unseen.iter().next().cloned() {
            unseen.remove(&first);
            let mut group = vec![first.clone()];
            let mut frontier = vec![first];
            while let Some(current_id) = frontier.pop() {
                let current = &state.scheduled_tasks[&current_id];
                let connected: Vec<String> = unseen
                    .iter()
                    .filter(|other_id| scopes_overlap(current, &state.scheduled_tasks[*other_id]))
                    .cloned()
                    .collect();
                for id in connected {
                    unseen.remove(&id);
                    group.push(id.clone());
                    frontier.push(id);
                }
            }
            group.sort();
            groups.push(group);
        }
    }
    groups
}

fn choose_fair(
    state: &WorldState,
    candidates: &mut [String],
) -> (String, Option<u64>, Option<u64>) {
    candidates.sort();
    let highest_age = candidates
        .iter()
        .map(|id| state.scheduled_tasks[id].eligibility_counters)
        .max()
        .unwrap_or(0);
    let tied: Vec<String> = candidates
        .iter()
        .filter(|id| state.scheduled_tasks[*id].eligibility_counters == highest_age)
        .cloned()
        .collect();
    if tied.len() < 2 {
        return (tied[0].clone(), None, None);
    }
    let (draw, next_state) = splitmix64(state.rng_state.state);
    let selected = tied[(draw % tied.len() as u64) as usize].clone();
    (selected, Some(draw), Some(next_state))
}

pub(crate) fn splitmix64(state: u64) -> (u64, u64) {
    let next = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut mixed = next;
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (mixed ^ (mixed >> 31), next)
}

pub(crate) fn plan(state: &WorldState, control: &ControlState) -> Plan {
    if state.scheduled_tasks.is_empty() {
        return Plan::Idle;
    }
    if state
        .scheduled_tasks
        .values()
        .any(|task| task.due_sim_time_ms < state.sim_time_ms)
    {
        return Plan::Diagnostic("MISSED_TASK_DEADLINE");
    }
    if has_cancelled_dependency(state) {
        return Plan::Diagnostic("CANCELLED_DEPENDENCY");
    }
    if replan_required(state) {
        return Plan::Waiting("B_REPLAN_REQUIRED");
    }
    if missing_dependency(state) {
        return Plan::Diagnostic("MISSING_DEPENDENCY");
    }
    if has_pending_cycle(state) {
        return Plan::Diagnostic("DEPENDENCY_CYCLE");
    }

    let active_binding = (control.run_epoch, control.writer_generation);
    let mut ready_groups = Vec::new();
    let mut unresolved_decisions = Vec::new();
    for group in same_time_decision_groups(state) {
        let group_ids: BTreeSet<String> = group.iter().cloned().collect();
        let group_ready = group.iter().all(|id| {
            let task = &state.scheduled_tasks[id];
            let attempt = control.attempts.get(id);
            dependencies_ready_outside_group(state, task, &group_ids)
                && attempt.is_some_and(|attempt| {
                    (attempt.run_epoch, attempt.writer_generation) == active_binding
                        && attempt.status == "ready"
                        && attempt.result.is_some()
                })
        });
        if group_ready {
            ready_groups.push(group);
        } else {
            unresolved_decisions.extend(group);
        }
    }
    let frontier = unresolved_decisions
        .iter()
        .filter_map(|id| state.scheduled_tasks[id].decision_barrier_time_ms)
        .min();

    let mut completions = Vec::new();
    for task in state.scheduled_tasks.values() {
        if task.task_kind == "mock_decision"
            || response_barrier_blocks(state, &task.task_id)
            || !dependencies_ready(state, task)
        {
            continue;
        }
        let time = task.due_sim_time_ms;
        if !completion_allowed_at_frontier(state, task, time, frontier, &unresolved_decisions)
            || global_unknown_blocks(state, task, time)
        {
            continue;
        }
        completions.push((time, task.task_id.clone()));
    }

    let mut ready_decisions = Vec::new();
    for group in ready_groups {
        for id in group {
            let task = &state.scheduled_tasks[&id];
            let time = task.due_sim_time_ms;
            if dependencies_ready(state, task)
                && !response_barrier_blocks(state, &task.task_id)
                && completion_allowed_at_frontier(
                    state,
                    task,
                    time,
                    frontier,
                    &unresolved_decisions,
                )
            {
                ready_decisions.push((time, id));
            }
        }
    }

    let earliest_completion = completions.iter().map(|(time, _)| *time).min();
    let earliest_decision = ready_decisions.iter().map(|(time, _)| *time).min();
    let Some(time) = earliest_completion
        .into_iter()
        .chain(earliest_decision)
        .min()
    else {
        return Plan::Waiting("NECESSARY_DECISION");
    };

    // Founded completions are always adjudicated before undecided results at the same time.
    let mut candidates: Vec<String> = if completions
        .iter()
        .any(|(candidate_time, _)| *candidate_time == time)
    {
        completions
            .into_iter()
            .filter_map(|(candidate_time, id)| (candidate_time == time).then_some(id))
            .collect()
    } else {
        ready_decisions
            .into_iter()
            .filter_map(|(candidate_time, id)| (candidate_time == time).then_some(id))
            .collect()
    };

    // A global-unknown action fences every other action at or after its time. It is itself
    // eligible so it can be accepted and release the fence.
    candidates.retain(|id| {
        let candidate = &state.scheduled_tasks[id];
        !global_unknown_blocks(state, candidate, time)
    });
    if candidates.is_empty() {
        return Plan::Waiting("NECESSARY_DECISION");
    }

    let unknowns: Vec<String> = candidates
        .iter()
        .filter(|id| state.scheduled_tasks[*id].impact_envelope.global_unknown)
        .cloned()
        .collect();
    if !unknowns.is_empty() {
        candidates = unknowns;
    }

    let (task_id, rng_draw, rng_state_after) = choose_fair(state, &mut candidates);
    if state
        .scheduled_tasks
        .values()
        .any(|task| task.task_id != task_id && task.due_sim_time_ms < time)
    {
        return Plan::Diagnostic("MISSED_TASK_DEADLINE");
    }
    Plan::Action {
        task_id,
        candidate_ids: candidates,
        event_time_ms: time,
        rng_draw,
        rng_state_after,
    }
}

/// The direct legacy completion API uses this same temporal/scope fence as scheduler ticks.
pub(crate) fn direct_completion_allowed(state: &WorldState, candidate: &TaskRecord) -> bool {
    if response_barrier_blocks(state, &candidate.task_id)
        || !dependencies_ready(state, candidate)
        || candidate.due_sim_time_ms < state.sim_time_ms
        || state.scheduled_tasks.values().any(|task| {
            task.task_id != candidate.task_id && task.due_sim_time_ms < candidate.due_sim_time_ms
        })
    {
        return false;
    }
    let time = candidate.due_sim_time_ms;
    let unresolved: Vec<String> = state
        .scheduled_tasks
        .values()
        .filter(|task| task.decision_barrier_time_ms.is_some())
        .map(|task| task.task_id.clone())
        .collect();
    completion_allowed_at_frontier(
        state,
        candidate,
        time,
        pending_decision_frontier(state),
        &unresolved,
    ) && !global_unknown_blocks(state, candidate, time)
}

/// Apply the same frontier/barrier fence to an immediate A2 action that has
/// no scheduled TaskRecord of its own.
pub(crate) fn direct_action_allowed(
    state: &WorldState,
    actor_id: &str,
    impact: &ImpactEnvelope,
) -> bool {
    if state
        .scheduled_tasks
        .values()
        .any(|task| task.due_sim_time_ms < state.sim_time_ms)
    {
        return false;
    }
    let candidate = TaskRecord {
        task_id: format!("wp3a2-immediate-{actor_id}"),
        planned_mind_job_id: None,
        owner_id: actor_id.to_string(),
        goal_id: None,
        task_kind: "action_immediate".into(),
        status: "pending".into(),
        due_sim_time_ms: state.sim_time_ms,
        earliest_effect_time_ms: state.sim_time_ms,
        decision_barrier_time_ms: None,
        read_set: Vec::new(),
        may_write_set: Vec::new(),
        dependency_ids: Vec::new(),
        visibility_routes: Vec::new(),
        impact_envelope: impact.clone(),
        remaining_duration_ms: 0,
        scheduler_version: state.versions.scheduler_version.clone(),
        tie_break_policy_version: state.versions.tie_break_policy_version.clone(),
        eligibility_counters: 0,
        mock_effect: None,
        action_intent_id: None,
        action_step_id: None,
    };
    direct_completion_allowed(state, &candidate)
}

/// Apply per-task age changes for one accepted scheduler opportunity.
pub(crate) fn update_eligibility(
    state: &mut WorldState,
    candidate_ids: &[String],
    chosen_owner: &str,
) -> crate::Result<()> {
    for id in candidate_ids {
        let task = state
            .scheduled_tasks
            .get_mut(id)
            .ok_or_else(|| crate::Error::new("CORRUPT_STATE"))?;
        task.eligibility_counters = if task.owner_id == chosen_owner {
            0
        } else {
            task.eligibility_counters
                .checked_add(1)
                .ok_or_else(|| crate::Error::new("OVERFLOW"))?
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::splitmix64;

    #[test]
    fn splitmix64_matches_fixed_first_two_vectors() {
        let (first_draw, first_next) = splitmix64(0);
        assert_eq!(first_draw, 0xe220_a839_7b1d_cdaf);
        assert_eq!(first_next, 0x9e37_79b9_7f4a_7c15);

        let (second_draw, second_next) = splitmix64(first_next);
        assert_eq!(second_draw, 0x6e78_9e6a_a1b9_65f4);
        assert_eq!(second_next, 0x3c6e_f372_fe94_f82a);
    }
}
