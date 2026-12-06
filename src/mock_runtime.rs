//! Deterministic scenario construction and mock decision controls.

use crate::{
    Ack, Binding, Error, MockEffect, MockScenario, MockTaskSpec, Result, Runtime, TickOutcome,
    domain::*,
    runtime::{
        apply_move_completion, check_binding, load_checked, notice, persist_event_with_rng,
        remember,
    },
    scheduler::{self, Plan},
    storage,
};
use serde_json::json;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

const ACTORS: [&str; 5] = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
const LOCATIONS: [&str; 3] = ["hall", "reading_room", "archive"];
const RESOURCES: [&str; 2] = ["key-unique", "letter-sealed"];
const COMMUNICATION_CHANNELS: [&str; 3] = ["whisper", "speech", "direct_message"];
pub(crate) const ZERO_TIME_LIMIT: u64 = 32;
pub(crate) const NO_PROGRESS_LIMIT: u64 = 32;
pub(crate) const MAX_EVENTS_PER_ADVANCE: u64 = 128;
pub(crate) const MAX_SIM_SPAN_MS: u64 = 3_600_000;

fn valid_ascii_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.is_ascii()
        && !id.bytes().any(|byte| byte.is_ascii_control())
}

fn unique_valid_ids(ids: &[String]) -> bool {
    let mut seen = HashSet::new();
    ids.iter().all(|id| valid_ascii_id(id) && seen.insert(id))
}

fn valid_communication_channel(channel: &str) -> bool {
    COMMUNICATION_CHANNELS.contains(&channel)
}

pub(crate) fn goal_allows_recipient(goal_id: &str, recipient_id: &str) -> bool {
    matches!(
        (goal_id, recipient_id),
        ("goal-npc-a", "npc-d")
            | ("goal-npc-b", "npc-e")
            | ("goal-npc-d", "npc-a")
            | ("goal-npc-e", "npc-b")
    )
}

fn goal_has_predicate(goal_id: &str) -> bool {
    matches!(
        goal_id,
        "goal-npc-a" | "goal-npc-b" | "goal-npc-c" | "goal-npc-d" | "goal-npc-e"
    )
}

fn goal_predicate_satisfied(goal_id: &str, effect: &MockEffect) -> bool {
    match (goal_id, effect) {
        ("goal-npc-a", MockEffect::Communicate { recipient_id, .. }) => recipient_id == "npc-d",
        ("goal-npc-b", MockEffect::Communicate { recipient_id, .. }) => recipient_id == "npc-e",
        ("goal-npc-c", MockEffect::VisibleObservation { .. }) => true,
        ("goal-npc-d", MockEffect::Communicate { recipient_id, .. }) => recipient_id == "npc-a",
        ("goal-npc-e", MockEffect::VisibleObservation { .. }) => true,
        _ => false,
    }
}

fn policy_effect(
    owner_id: &str,
    goal_id: &str,
    step: u8,
) -> Result<(MockEffect, Vec<String>, Vec<String>)> {
    let location = match owner_id {
        "npc-a" | "npc-d" => "hall",
        "npc-b" | "npc-e" => "reading_room",
        "npc-c" => "archive",
        _ => return Err(Error::new("INVALID_REFERENCE")),
    };
    let effect = match goal_id {
        "goal-npc-a" => MockEffect::Communicate {
            recipient_id: "npc-d".into(),
            channel: "whisper".into(),
            payload: format!("trusted target step {step}"),
        },
        "goal-npc-b" => MockEffect::Communicate {
            recipient_id: "npc-e".into(),
            channel: "whisper".into(),
            payload: format!("trusted target step {step}"),
        },
        "goal-npc-c" | "goal-npc-e" => MockEffect::VisibleObservation {
            text: format!("trusted target observation step {step}"),
        },
        "goal-npc-d" => MockEffect::Communicate {
            recipient_id: "npc-a".into(),
            channel: "whisper".into(),
            payload: format!("trusted target step {step}"),
        },
        _ => return Err(Error::new("UNSUPPORTED_GOAL_PREDICATE")),
    };
    let mut entities = vec![owner_id.to_string()];
    if let MockEffect::Communicate { recipient_id, .. } = &effect {
        entities.push(recipient_id.clone());
    }
    Ok((effect, entities, vec![location.into()]))
}

fn record_goal_settlement(
    state: &mut WorldState,
    task: &TaskRecord,
    effect: &MockEffect,
    reason: Option<&str>,
    event_id: &str,
    seq: u64,
) -> Result<()> {
    let Some(goal_id) = task.goal_id.as_deref() else {
        return Ok(());
    };
    if !matches!(
        state.versions.schema_version.as_str(),
        crate::WP3B_PROTOCOL_VERSION | crate::WP3C_PROTOCOL_VERSION
    ) {
        return Ok(());
    }
    let is_final_plan_step = state
        .goal_plans
        .values()
        .any(|plan| plan.goal_id == goal_id && plan.steps.last() == Some(&task.task_id));
    let succeeded =
        is_final_plan_step && reason.is_none() && goal_predicate_satisfied(goal_id, effect);
    if let Some(progress) = state.goal_progress.get_mut(goal_id) {
        progress.last_checked_seq = seq;
        if succeeded {
            progress.status = "completed".into();
            if !progress.evidence_event_ids.iter().any(|id| id == event_id) {
                progress.evidence_event_ids.push(event_id.into());
            }
        }
    }
    if succeeded {
        for plan in state
            .goal_plans
            .values_mut()
            .filter(|plan| plan.goal_id == goal_id && plan.steps.contains(&task.task_id))
        {
            plan.status = "completed".into();
        }
    }
    Ok(())
}

fn validate_goal_spec(state: &WorldState, task: &MockTaskSpec) -> Result<()> {
    let Some(goal_id) = task.goal_id.as_deref() else {
        return if matches!(task.effect, MockEffect::Communicate { .. }) {
            Err(Error::new("INVALID_REFERENCE"))
        } else {
            Ok(())
        };
    };
    let goal = state
        .goals
        .values()
        .find(|goal| goal.goal_id == goal_id)
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    if goal.owner_id != task.owner_id {
        return Err(Error::new("UNAUTHORIZED_SOURCE"));
    }
    if let MockEffect::Communicate { recipient_id, .. } = &task.effect
        && !goal_allows_recipient(goal_id, recipient_id)
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    Ok(())
}

fn validate_effect(effect: &MockEffect, declared_resources: &[String]) -> Result<()> {
    match effect {
        MockEffect::Marker { text } if text.len() <= 1024 => Ok(()),
        MockEffect::Marker { .. } => Err(Error::new("INVALID_SCHEMA")),
        MockEffect::VisibleObservation { text } if text.len() <= 1024 => Ok(()),
        MockEffect::VisibleObservation { .. } => Err(Error::new("INVALID_SCHEMA")),
        MockEffect::VisibleThreat {
            consequence_task_id,
            text,
        } if valid_ascii_id(consequence_task_id) && text.len() <= 1024 => Ok(()),
        MockEffect::VisibleThreat { .. } => Err(Error::new("INVALID_SCHEMA")),
        MockEffect::Communicate {
            channel, payload, ..
        } if valid_communication_channel(channel) && payload.len() <= 1024 => Ok(()),
        MockEffect::Communicate { .. } => Err(Error::new("INVALID_SCHEMA")),
        MockEffect::ClaimItem { item_id }
            if RESOURCES.contains(&item_id.as_str())
                && declared_resources.iter().any(|id| id == item_id) =>
        {
            Ok(())
        }
        MockEffect::ClaimItem { .. } => Err(Error::new("INVALID_REFERENCE")),
    }
}

fn validate_scenario(scenario: &MockScenario) -> Result<()> {
    if scenario.tasks.len() > 256 {
        return Err(Error::new("LIMIT_REACHED"));
    }
    let mut task_ids = BTreeSet::new();
    for task in &scenario.tasks {
        if !valid_ascii_id(&task.task_id)
            || !task_ids.insert(task.task_id.as_str())
            || !ACTORS.contains(&task.owner_id.as_str())
            || task.goal_id.as_ref().is_some_and(|id| !valid_ascii_id(id))
            || task
                .decision_barrier_time_ms
                .is_some_and(|barrier| barrier > task.due_sim_time_ms)
            || !unique_valid_ids(&task.dependency_ids)
            || !unique_valid_ids(&task.entity_ids)
            || !unique_valid_ids(&task.resource_ids)
            || !unique_valid_ids(&task.location_ids)
            || task
                .resource_ids
                .iter()
                .any(|id| !RESOURCES.contains(&id.as_str()))
            || task
                .location_ids
                .iter()
                .any(|id| !LOCATIONS.contains(&id.as_str()))
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        validate_effect(&task.effect, &task.resource_ids)?;
        if let MockEffect::Communicate { recipient_id, .. } = &task.effect
            && (!ACTORS.contains(&recipient_id.as_str())
                || recipient_id == &task.owner_id
                || !task.entity_ids.iter().any(|id| id == recipient_id))
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for task in &scenario.tasks {
        if let MockEffect::VisibleThreat {
            consequence_task_id,
            ..
        } = &task.effect
            && !task_ids.contains(consequence_task_id.as_str())
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    Ok(())
}

fn dependency_reaches(scenario: &MockScenario, start_id: &str, target_id: &str) -> bool {
    let mut pending = vec![start_id.to_string()];
    let mut visited = BTreeSet::new();
    while let Some(task_id) = pending.pop() {
        if task_id == target_id {
            return true;
        }
        if !visited.insert(task_id.clone()) {
            continue;
        }
        if let Some(task) = scenario.tasks.iter().find(|task| task.task_id == task_id) {
            pending.extend(task.dependency_ids.iter().cloned());
        }
    }
    false
}

fn validate_threat_consequences(scenario: &MockScenario) -> Result<()> {
    let mut consequence_targets = BTreeSet::new();
    for threat in &scenario.tasks {
        let MockEffect::VisibleThreat {
            consequence_task_id,
            ..
        } = &threat.effect
        else {
            continue;
        };
        let consequence = scenario
            .tasks
            .iter()
            .find(|task| task.task_id == *consequence_task_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if consequence.task_id == threat.task_id
            || !consequence_targets.insert(consequence.task_id.clone())
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if consequence.due_sim_time_ms <= threat.due_sim_time_ms {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if !consequence
            .dependency_ids
            .iter()
            .any(|dependency_id| dependency_id == &threat.task_id)
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if dependency_reaches(scenario, &threat.task_id, &consequence.task_id) {
            return Err(Error::new("DEPENDENCY_CYCLE"));
        }
    }
    Ok(())
}

fn task_record(spec: &MockTaskSpec, versions: &Versions) -> TaskRecord {
    let earliest = spec
        .decision_barrier_time_ms
        .unwrap_or(spec.due_sim_time_ms);
    let marker_policy = matches!(&spec.effect, MockEffect::Marker { .. });
    let communication_recipient = match &spec.effect {
        MockEffect::Communicate { recipient_id, .. } => Some(recipient_id.clone()),
        _ => None,
    };
    let mut entity_ids = spec.entity_ids.clone();
    let mut recipient_ids = Vec::new();
    if marker_policy {
        entity_ids.push(spec.owner_id.clone());
        entity_ids.sort();
        entity_ids.dedup();
        recipient_ids.push(spec.owner_id.clone());
        recipient_ids.sort();
        recipient_ids.dedup();
    }
    if let Some(recipient_id) = &communication_recipient {
        entity_ids.push(spec.owner_id.clone());
        entity_ids.push(recipient_id.clone());
        entity_ids.sort();
        entity_ids.dedup();
        recipient_ids.push(recipient_id.clone());
        recipient_ids.sort();
        recipient_ids.dedup();
    }
    let mut read_set = Vec::new();
    let mut may_write_set = Vec::new();
    read_set.extend(entity_ids.iter().map(|id| format!("entity:{id}")));
    read_set.extend(spec.resource_ids.iter().map(|id| format!("resource:{id}")));
    read_set.extend(spec.location_ids.iter().map(|id| format!("location:{id}")));
    may_write_set.extend(entity_ids.iter().map(|id| format!("entity:{id}")));
    may_write_set.extend(spec.resource_ids.iter().map(|id| format!("resource:{id}")));
    may_write_set.extend(spec.location_ids.iter().map(|id| format!("location:{id}")));
    if marker_policy {
        read_set.sort();
        read_set.dedup();
        may_write_set.sort();
        may_write_set.dedup();
    }
    TaskRecord {
        task_id: spec.task_id.clone(),
        planned_mind_job_id: None,
        owner_id: spec.owner_id.clone(),
        goal_id: spec.goal_id.clone(),
        task_kind: if spec.decision_barrier_time_ms.is_some() {
            "mock_decision"
        } else {
            "mock_completion"
        }
        .into(),
        status: "pending".into(),
        due_sim_time_ms: spec.due_sim_time_ms,
        earliest_effect_time_ms: earliest,
        decision_barrier_time_ms: spec.decision_barrier_time_ms,
        read_set,
        may_write_set,
        dependency_ids: spec.dependency_ids.clone(),
        visibility_routes: Vec::new(),
        impact_envelope: ImpactEnvelope {
            global_unknown: spec.global_unknown,
            entity_ids,
            resource_ids: spec.resource_ids.clone(),
            location_ids: spec.location_ids.clone(),
            recipient_ids,
            earliest_effect_time_ms: earliest,
        },
        remaining_duration_ms: spec.due_sim_time_ms,
        scheduler_version: versions.scheduler_version.clone(),
        tie_break_policy_version: versions.tie_break_policy_version.clone(),
        eligibility_counters: 0,
        mock_effect: Some(spec.effect.clone()),
        action_intent_id: None,
        action_step_id: None,
    }
}

fn mock_admission_candidate(
    state: &WorldState,
    task: &TaskRecord,
) -> Result<FrontierAdmissionRecord> {
    let mut read_keys = task.read_set.clone();
    read_keys.push(format!("actor:{}.location_id", task.owner_id));
    for entity_id in &task.impact_envelope.entity_ids {
        read_keys.push(format!("entity:{entity_id}"));
    }
    for resource_id in &task.impact_envelope.resource_ids {
        read_keys.push(format!("item:{resource_id}.owner_id"));
        read_keys.push(format!("item:{resource_id}.quantity"));
    }
    read_keys.sort();
    read_keys.dedup();
    let read_snapshot = crate::runtime::capture_snapshot(state, &read_keys)?;
    let mut write_keys = task.may_write_set.clone();
    for resource_id in &task.impact_envelope.resource_ids {
        write_keys.push(format!("item:{resource_id}"));
    }
    for entity_id in &task.impact_envelope.entity_ids {
        write_keys.push(format!("actor:{entity_id}"));
    }
    write_keys.sort();
    write_keys.dedup();
    let candidate_id = format!(
        "a3-mock-{}",
        &crate::runtime::hash_value(&json!({
            "task_id": task.task_id,
            "owner_id": task.owner_id,
            "effect_time_ms": task.earliest_effect_time_ms,
            "effect": task.mock_effect,
        }))?[..32]
    );
    Ok(FrontierAdmissionRecord {
        candidate_id,
        owner_id: task.owner_id.clone(),
        origin: AdmissionOrigin::MockTask,
        effect_time_ms: task.earliest_effect_time_ms,
        causal_layer: 1,
        read_keys,
        write_keys,
        impact_envelope: task.impact_envelope.clone(),
        read_snapshot,
        task_id: Some(task.task_id.clone()),
        workflow_id: None,
        action_step_id: None,
        frontier_id: None,
        admitted_run_epoch: 0,
        admitted_writer_generation: 1,
        status: "admitted".into(),
        effect: None,
        result_reason: None,
        settled_event_id: None,
    })
}

fn register_mock_admissions(state: &mut WorldState) -> Result<()> {
    let tasks: Vec<TaskRecord> = state
        .scheduled_tasks
        .values()
        .filter(|task| task.task_kind == "mock_decision")
        .cloned()
        .collect();
    for task in tasks {
        let candidate = mock_admission_candidate(state, &task)?;
        crate::runtime::admit_candidate(state, candidate)?;
    }
    Ok(())
}

fn allocate_planned_mind_jobs(state: &WorldState, tasks: &mut [TaskRecord]) -> Result<()> {
    let task_ids: BTreeSet<String> = tasks.iter().map(|task| task.task_id.clone()).collect();
    let mut reserved = task_ids;
    let mut source_ids: Vec<String> = tasks
        .iter()
        .filter(|task| matches!(task.mock_effect.as_ref(), Some(MockEffect::Marker { .. })))
        .map(|task| task.task_id.clone())
        .collect();
    source_ids.sort();
    let mut planned = std::collections::BTreeMap::new();
    for source_task_id in source_ids {
        let stem = crate::mind::job_id_stem(
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &source_task_id,
        );
        let mut candidate = stem.clone();
        let mut suffix = 0u64;
        while reserved.contains(&candidate) || crate::mind::semantic_id_in_use(state, &candidate) {
            suffix = suffix
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            candidate = format!("{stem}-{suffix}");
            if candidate.len() > 128 {
                return Err(Error::new("LIMIT_REACHED"));
            }
        }
        reserved.insert(candidate.clone());
        planned.insert(source_task_id, candidate);
    }
    for task in tasks {
        task.planned_mind_job_id = planned.get(&task.task_id).cloned();
        for dependency in &mut task.dependency_ids {
            if let Some(source_task_id) = dependency.strip_prefix("mind_of:")
                && let Some(job_id) = planned.get(source_task_id)
            {
                *dependency = job_id.clone();
            }
        }
        if !unique_valid_ids(&task.dependency_ids) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    Ok(())
}

fn effect_within_task(task: &TaskRecord, effect: &MockEffect) -> Result<()> {
    match effect {
        MockEffect::Marker { text } if text.len() <= 1024 => Ok(()),
        MockEffect::Marker { .. } => Err(Error::new("INVALID_SCHEMA")),
        MockEffect::VisibleObservation { text } if text.len() <= 1024 => Ok(()),
        MockEffect::VisibleObservation { .. } => Err(Error::new("INVALID_SCHEMA")),
        MockEffect::VisibleThreat {
            consequence_task_id,
            text,
        } if valid_ascii_id(consequence_task_id) && text.len() <= 1024 => Ok(()),
        MockEffect::VisibleThreat { .. } => Err(Error::new("INVALID_SCHEMA")),
        MockEffect::Communicate {
            recipient_id,
            channel,
            payload,
        } if ACTORS.contains(&recipient_id.as_str())
            && task
                .impact_envelope
                .recipient_ids
                .iter()
                .any(|declared| declared == recipient_id)
            && task
                .impact_envelope
                .entity_ids
                .iter()
                .any(|declared| declared == recipient_id)
            && valid_communication_channel(channel)
            && payload.len() <= 1024 =>
        {
            Ok(())
        }
        MockEffect::Communicate { .. } => Err(Error::new("INVALID_REFERENCE")),
        MockEffect::ClaimItem { item_id }
            if RESOURCES.contains(&item_id.as_str())
                && task
                    .impact_envelope
                    .resource_ids
                    .iter()
                    .any(|declared| declared == item_id) =>
        {
            Ok(())
        }
        MockEffect::ClaimItem { .. } => Err(Error::new("INVALID_REFERENCE")),
    }
}

fn invalidate_attempts(control: &mut ControlState) {
    for attempt in control.attempts.values_mut() {
        if attempt.status != "accepted" && attempt.status != "rejected" {
            attempt.result = None;
            attempt.status = "stale".into();
        }
    }
    crate::mind::invalidate_attempts(control);
}

pub(crate) fn pause_with_reason(control: &mut ControlState, reason: &str) -> Result<()> {
    control.run_epoch = control
        .run_epoch
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    control.run_state = "PAUSED".into();
    control.last_pause_reason = Some(reason.to_string());
    invalidate_attempts(control);
    Ok(())
}

fn task_parents(state: &WorldState, task: &TaskRecord) -> Vec<String> {
    let mut parents = BTreeSet::new();
    for dependency_id in &task.dependency_ids {
        if let Some(job) = state
            .mind_obligations
            .get(dependency_id)
            .filter(|job| job.status == "accepted")
            && let Some(event_id) = &job.accepted_event_ref
        {
            parents.insert(event_id.clone());
        }
        if let Some(result) = state
            .accepted_command_results
            .values()
            .filter(|result| {
                result.task_id.as_deref() == Some(dependency_id.as_str())
                    && matches!(
                        result.command_kind.as_str(),
                        "MoveCompleted"
                            | "ThreatPrelude"
                            | "MockTaskCompleted"
                            | "MockTaskRejected"
                            | "MockCommunication"
                    )
            })
            .max_by_key(|result| result.event_seq)
        {
            parents.insert(result.event_id.clone());
        }
    }
    for result in state.accepted_command_results.values().filter(|result| {
        result.task_id.as_deref() == Some(task.task_id.as_str())
            && result.command_kind == "PlayerResponse"
    }) {
        parents.insert(result.event_id.clone());
    }
    if parents.is_empty() {
        parents.insert(state.world_identity.genesis_event_id.clone());
    }
    parents.into_iter().collect()
}

fn claim_is_legal(state: &WorldState, task: &TaskRecord, item_id: &str) -> bool {
    if item_id != "key-unique"
        || !task
            .impact_envelope
            .resource_ids
            .iter()
            .any(|resource| resource == item_id)
        || !task
            .impact_envelope
            .location_ids
            .iter()
            .any(|location| location == "hall")
    {
        return false;
    }
    let Some(item) = state.physical_state.items.get(item_id) else {
        return false;
    };
    if item.owner_id != "hall" {
        return false;
    }
    state
        .physical_state
        .actors
        .get(&task.owner_id)
        .is_some_and(|actor| actor.location_id == "hall")
}

fn apply_communication(
    state: &mut WorldState,
    task: &TaskRecord,
    recipient_id: &str,
    channel: &str,
    payload: &str,
    event_id: &str,
) -> Result<()> {
    if task.owner_id == recipient_id
        || !ACTORS.contains(&recipient_id)
        || !task
            .impact_envelope
            .recipient_ids
            .iter()
            .any(|declared| declared == recipient_id)
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let receipt_id = format!("receipt-{event_id}-{recipient_id}");
    if state.perception_receipts.contains_key(&receipt_id) {
        return Err(Error::new("IDEMPOTENCY_MISMATCH"));
    }
    state.perception_receipts.insert(
        receipt_id.clone(),
        ReceiptRecord {
            receipt_id,
            observer_id: recipient_id.into(),
            perceived_sim_time_ms: state.sim_time_ms,
            channel: channel.into(),
            payload: payload.into(),
            source_event_ref: event_id.into(),
        },
    );
    Ok(())
}

fn player_can_observe(state: &WorldState, task: &TaskRecord) -> bool {
    let Some(player_location) = state
        .physical_state
        .actors
        .get("player")
        .map(|actor| actor.location_id.as_str())
    else {
        return false;
    };
    state
        .physical_state
        .actors
        .get(&task.owner_id)
        .is_some_and(|actor| {
            actor.location_id == player_location
                && task
                    .impact_envelope
                    .location_ids
                    .iter()
                    .any(|location| location == player_location)
        })
}

fn record_visible_observation(
    state: &mut WorldState,
    task: &TaskRecord,
    text: &str,
    point_kind: crate::ObservationPointKind,
    response_required: bool,
    event_id: &str,
    seq: u64,
) -> Result<Option<String>> {
    if !(state.versions.schema_version == crate::WP2C_PROTOCOL_VERSION
        || crate::supports_cancellation(&state.versions.schema_version))
        || !player_can_observe(state, task)
    {
        return Ok(None);
    }
    let receipt_id = format!("receipt-{event_id}-player");
    if state.perception_receipts.contains_key(&receipt_id) {
        return Err(Error::new("IDEMPOTENCY_MISMATCH"));
    }
    state.perception_receipts.insert(
        receipt_id.clone(),
        ReceiptRecord {
            receipt_id: receipt_id.clone(),
            observer_id: "player".into(),
            perceived_sim_time_ms: state.sim_time_ms,
            channel: "visible_observation".into(),
            payload: text.into(),
            source_event_ref: event_id.into(),
        },
    );
    let observation_id = state
        .observations
        .values()
        .find(|observation| {
            observation.observer_id == "player"
                && !observation.response_required
                && !response_required
                && matches!(
                    observation.point_kind.as_str(),
                    "environment" | "merged_minor"
                )
                && observation.sim_time_ms == state.sim_time_ms
        })
        .map(|observation| observation.observation_id.clone())
        .unwrap_or_else(|| format!("observation-{seq}-player"));
    if let Some(observation) = state.observations.get_mut(&observation_id) {
        observation.source_receipts.push(receipt_id);
        observation.source_event_refs.push(event_id.into());
        observation.permitted_payload = format!("{}；{}", observation.permitted_payload, text);
        observation.text = observation.permitted_payload.clone();
        observation.point_kind = crate::ObservationPointKind::MergedMinor.as_str().into();
        observation.public_cursor = crate::observation::observation_cursor(
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            "player",
            &observation.observation_id,
            &observation.source_event_refs,
        );
    } else {
        let source_event_refs = vec![event_id.into()];
        let public_cursor = crate::observation::observation_cursor(
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            "player",
            &observation_id,
            &source_event_refs,
        );
        state.observations.insert(
            observation_id.clone(),
            ObservationRecord {
                observation_id: observation_id.clone(),
                observer_id: "player".into(),
                text: text.into(),
                sim_time_ms: state.sim_time_ms,
                permitted_payload: text.into(),
                source_receipts: vec![receipt_id],
                source_event_refs,
                point_kind: point_kind.as_str().into(),
                response_required,
                public_cursor,
            },
        );
    }
    let outbox_id = format!("outbox-observation-{seq}");
    state.outbox_obligations.insert(
        outbox_id.clone(),
        OutboxRecord {
            obligation_id: outbox_id,
            owner_id: "player".into(),
            kind: "observation".into(),
            text: observation_id.clone(),
            created_sim_time_ms: state.sim_time_ms,
        },
    );
    Ok(Some(observation_id))
}

fn record_visible_threat(
    state: &mut WorldState,
    task: &TaskRecord,
    consequence_task_id: &str,
    text: &str,
    event_id: &str,
    seq: u64,
) -> Result<Option<String>> {
    if !state.scheduled_tasks.contains_key(consequence_task_id)
        || consequence_task_id == task.task_id
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let Some(observation_id) = record_visible_observation(
        state,
        task,
        text,
        crate::ObservationPointKind::Danger,
        true,
        event_id,
        seq,
    )?
    else {
        return Ok(None);
    };
    let barrier_id = format!("barrier-{seq}-player");
    let public_cursor = state
        .observations
        .get(&observation_id)
        .map(|observation| observation.public_cursor.clone())
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    state.response_barriers.insert(
        barrier_id.clone(),
        ResponseBarrierRecord {
            barrier_id,
            owner_id: "player".into(),
            text: "请在危险后果提交前选择 allow 或 avoid。".into(),
            observation_id,
            blocked_task_id: consequence_task_id.into(),
            allowed_responses: vec!["allow".into(), "avoid".into()],
            status: "pending".into(),
            resolution: None,
            created_event_ref: event_id.into(),
            resolved_event_ref: None,
            public_cursor,
        },
    );
    Ok(Some("barrier".into()))
}

fn update_rng(
    state: &mut WorldState,
    draw: Option<u64>,
    next_state: Option<u64>,
) -> Result<Vec<String>> {
    match (draw, next_state) {
        (Some(draw), Some(next_state)) => {
            state.rng_state.state = next_state;
            state.rng_state.draws = state
                .rng_state
                .draws
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            Ok(vec![draw.to_string()])
        }
        (None, None) => Ok(Vec::new()),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}

fn advance_zero_time_counter(state: &mut WorldState, previous_time: u64) -> Result<()> {
    state.rng_state.zero_time_steps = if state.sim_time_ms == previous_time {
        state
            .rng_state
            .zero_time_steps
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
    } else {
        0
    };
    Ok(())
}

fn outcome(
    status: &str,
    reason_code: Option<&str>,
    event_id: Option<String>,
    task_id: Option<String>,
) -> TickOutcome {
    TickOutcome {
        status: status.into(),
        reason_code: reason_code.map(str::to_string),
        event_id,
        task_id,
    }
}

fn accepted_outcome(status: &str, reason: Option<&str>, ack: Ack, task_id: &str) -> TickOutcome {
    outcome(
        status,
        reason,
        Some(ack.event_id),
        Some(task_id.to_string()),
    )
}

fn candidate_ready(
    _state: &WorldState,
    control: &ControlState,
    candidate: &FrontierAdmissionRecord,
) -> Result<bool> {
    if candidate.status == "cancelled" {
        return Ok(true);
    }
    if !matches!(candidate.status.as_str(), "admitted" | "ready") {
        return Ok(false);
    }
    match candidate.origin {
        AdmissionOrigin::MockTask => {
            let task_id = candidate
                .task_id
                .as_deref()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let Some(attempt) = control.attempts.get(task_id) else {
                return Err(Error::new("CORRUPT_STATE"));
            };
            Ok(attempt.status == "ready" && attempt.result.is_some())
        }
        AdmissionOrigin::ActionStep | AdmissionOrigin::DeferredCompletion => Ok(true),
    }
}

fn group_ready(
    state: &WorldState,
    control: &ControlState,
    group: &ClosedFrontierGroup,
) -> Result<bool> {
    for candidate_id in &group.member_candidate_ids {
        let candidate = state
            .frontier_admissions
            .get(candidate_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if !candidate_ready(state, control, candidate)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn freeze_group_order(
    state: &mut WorldState,
    group_id: &str,
    control: &ControlState,
) -> Result<Vec<String>> {
    let group = state
        .frontier_groups
        .get(group_id)
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let mut remaining: Vec<String> = group
        .member_candidate_ids
        .iter()
        .filter(|candidate_id| {
            state
                .frontier_admissions
                .get(*candidate_id)
                .is_some_and(|candidate| candidate.status != "cancelled")
        })
        .cloned()
        .collect();
    let mut cancelled: Vec<String> = group
        .member_candidate_ids
        .iter()
        .filter(|candidate_id| {
            state
                .frontier_admissions
                .get(*candidate_id)
                .is_some_and(|candidate| candidate.status == "cancelled")
        })
        .cloned()
        .collect();
    cancelled.sort();
    let mut simulated = state.actor_fairness.clone();
    let mut ordered = Vec::new();
    let mut first_draw = None;
    let mut draws = Vec::new();
    while !remaining.is_empty() {
        let mut actors: Vec<String> = remaining
            .iter()
            .map(|candidate_id| state.frontier_admissions[candidate_id].owner_id.clone())
            .collect();
        actors.sort();
        actors.dedup();
        let highest = actors
            .iter()
            .map(|actor| {
                simulated
                    .get(actor)
                    .map(|fair| fair.service_debt)
                    .unwrap_or(0)
            })
            .max()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let tied: Vec<String> = actors
            .iter()
            .filter(|actor| simulated.get(*actor).map(|fair| fair.service_debt) == Some(highest))
            .cloned()
            .collect();
        let selected_actor = if tied.len() == 1 {
            tied[0].clone()
        } else {
            let (draw, next_state) = scheduler::splitmix64(state.rng_state.state);
            state.rng_state.state = next_state;
            state.rng_state.draws = state
                .rng_state
                .draws
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            draws.push(draw.to_string());
            first_draw.get_or_insert(format!("{draw:016x}"));
            tied[(draw % tied.len() as u64) as usize].clone()
        };
        let selected_id = remaining
            .iter()
            .filter(|candidate_id| {
                state.frontier_admissions[*candidate_id].owner_id == selected_actor
            })
            .min_by(|left, right| {
                let left_candidate = &state.frontier_admissions[*left];
                let right_candidate = &state.frontier_admissions[*right];
                left_candidate
                    .causal_layer
                    .cmp(&right_candidate.causal_layer)
                    .then_with(|| left.cmp(right))
            })
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        for actor in actors {
            let fair = simulated
                .get_mut(&actor)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if actor == selected_actor {
                fair.service_debt = 0;
            } else {
                fair.service_debt = fair
                    .service_debt
                    .checked_add(1)
                    .ok_or_else(|| Error::new("OVERFLOW"))?;
            }
        }
        remaining.retain(|candidate_id| candidate_id != &selected_id);
        ordered.push(selected_id);
    }
    ordered.extend(cancelled);
    let group = state
        .frontier_groups
        .get_mut(group_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    group.ordered_candidate_ids = ordered.clone();
    group.phase = "ordered".into();
    group.tie_draw = first_draw;
    for candidate_id in &group.member_candidate_ids {
        if let Some(effect) = state
            .frontier_admissions
            .get(candidate_id)
            .and_then(|candidate| candidate.task_id.as_deref())
            .and_then(|task_id| control.attempts.get(task_id))
            .filter(|attempt| attempt.status == "ready")
            .and_then(|attempt| attempt.result.clone())
        {
            if let Some(candidate) = state.frontier_admissions.get_mut(candidate_id) {
                candidate.effect = Some(effect);
                candidate.status = "ready".into();
            }
        } else if let Some(candidate) = state.frontier_admissions.get_mut(candidate_id)
            && candidate.status != "cancelled"
        {
            candidate.status = "ready".into();
        }
    }
    Ok(draws)
}

fn update_actor_fairness(
    state: &mut WorldState,
    control: &ControlState,
    group: &ClosedFrontierGroup,
    owner_id: &str,
    seq: u64,
    served: bool,
) -> Result<()> {
    let mut remaining_actors = BTreeSet::new();
    for other in state.frontier_groups.values().filter(|other| {
        other.sim_time_ms == group.sim_time_ms
            && matches!(other.phase.as_str(), "ordered" | "settling")
    }) {
        let start = if other.group_id == group.group_id {
            other.settled_index.saturating_add(1)
        } else {
            other.settled_index
        };
        for candidate_id in other.ordered_candidate_ids.iter().skip(start as usize) {
            let candidate = state
                .frontier_admissions
                .get(candidate_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if !matches!(candidate.status.as_str(), "cancelled" | "settled")
                && candidate_ready(state, control, candidate)?
            {
                remaining_actors.insert(candidate.owner_id.clone());
            }
        }
    }
    for (actor_id, fair) in &mut state.actor_fairness {
        if served && actor_id == owner_id {
            fair.service_debt = 0;
            fair.last_opportunity_seq = seq;
            fair.eligible_streak = fair
                .eligible_streak
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
        } else if remaining_actors.contains(actor_id) {
            fair.service_debt = fair
                .service_debt
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
        }
    }
    Ok(())
}

fn group_debt(state: &WorldState, group: &ClosedFrontierGroup) -> u64 {
    group
        .member_candidate_ids
        .iter()
        .filter_map(|candidate_id| state.frontier_admissions.get(candidate_id))
        .filter(|candidate| candidate.status != "cancelled")
        .filter_map(|candidate| state.actor_fairness.get(&candidate.owner_id))
        .map(|fair| fair.service_debt)
        .max()
        .unwrap_or(0)
}

fn settle_mock_candidate(
    conn: &rusqlite::Connection,
    state: &mut WorldState,
    control: &mut ControlState,
    candidate: &FrontierAdmissionRecord,
    seq: u64,
    event_id: &str,
) -> Result<(&'static str, Option<&'static str>, String)> {
    let task_id = candidate
        .task_id
        .as_deref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let task = state
        .scheduled_tasks
        .get(task_id)
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let effect = candidate.effect.clone().or_else(|| {
        control
            .attempts
            .get(task_id)
            .and_then(|attempt| attempt.result.clone())
    });
    let effect = effect.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    effect_within_task(&task, &effect)?;
    let mut accepted = true;
    let mut reason = None;
    if let Some((config_revision, config_digest)) =
        crate::runtime::read_config_binding(conn, state)?
    {
        let attempt = control
            .attempts
            .get(task_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if attempt.config_revision != config_revision || attempt.config_digest != config_digest {
            accepted = false;
            reason = Some("STALE_CONFIG_REVISION");
        }
    }
    if accepted && let Err(error) = crate::runtime::read_snapshot_matches(state, candidate) {
        accepted = false;
        reason = Some(error.code());
    }
    let event_kind = match &effect {
        MockEffect::ClaimItem { item_id } if accepted && claim_is_legal(state, &task, item_id) => {
            state
                .physical_state
                .items
                .get_mut(item_id)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = task.owner_id.clone();
            "MockTaskCompleted"
        }
        MockEffect::ClaimItem { .. } => {
            accepted = false;
            reason = Some("ResourceConflict");
            "MockTaskRejected"
        }
        MockEffect::Marker { text } if accepted => {
            crate::mind::add_marker_experience(state, &task, text, event_id)?;
            "MockTaskCompleted"
        }
        MockEffect::VisibleObservation { text } if accepted => {
            let _ = record_visible_observation(
                state,
                &task,
                text,
                crate::ObservationPointKind::Environment,
                false,
                event_id,
                seq,
            )?;
            "VisibleObservation"
        }
        MockEffect::Communicate {
            recipient_id,
            channel,
            payload,
        } if accepted => {
            apply_communication(state, &task, recipient_id, channel, payload, event_id)?;
            "MockCommunication"
        }
        MockEffect::VisibleThreat { .. } if accepted => {
            accepted = false;
            reason = Some("UNSUPPORTED_ACTION");
            "MockTaskRejected"
        }
        _ => "MockTaskRejected",
    };
    state.scheduled_tasks.remove(task_id);
    if let Some(attempt) = control.attempts.get_mut(task_id) {
        attempt.result = None;
        attempt.status = if accepted { "accepted" } else { "rejected" }.into();
    }
    Ok((event_kind, reason, task.owner_id))
}

fn group_can_run(state: &WorldState, group: &ClosedFrontierGroup) -> bool {
    let member_tasks: BTreeSet<String> = group
        .member_candidate_ids
        .iter()
        .filter_map(|candidate_id| state.frontier_admissions.get(candidate_id))
        .filter_map(|candidate| candidate.task_id.clone())
        .collect();
    let group_tasks: Vec<&TaskRecord> = member_tasks
        .iter()
        .filter_map(|task_id| state.scheduled_tasks.get(task_id))
        .collect();
    !state.scheduled_tasks.values().any(|task| {
        if member_tasks.contains(&task.task_id) {
            return false;
        }
        if task.due_sim_time_ms < group.sim_time_ms {
            return true;
        }
        if task.due_sim_time_ms > group.sim_time_ms || task.task_kind == "action_wait" {
            return false;
        }
        group_tasks.iter().any(|member| {
            scheduler::scopes_overlap(member, task)
                || member.dependency_ids.contains(&task.task_id)
                || task.dependency_ids.contains(&member.task_id)
        })
    })
}

fn frontier_parent_ids(conn: &rusqlite::Connection, state: &WorldState) -> Result<Vec<String>> {
    Ok(storage::read_events(conn)?
        .last()
        .map(|event| vec![event.event_id.clone()])
        .unwrap_or_else(|| vec![state.world_identity.genesis_event_id.clone()]))
}

fn tick_frontier(
    conn: &rusqlite::Connection,
    state: &mut WorldState,
    control: &mut ControlState,
    fault: Option<crate::FaultPoint>,
) -> Result<Option<TickOutcome>> {
    if let Some(reason) = crate::runtime::progress_budget_reason(state) {
        pause_with_reason(control, reason)?;
        storage::write_control(conn, control)?;
        return Ok(Some(outcome("paused", Some(reason), None, None)));
    }
    if scheduler::replan_required(state) {
        return Ok(Some(outcome(
            "waiting",
            Some("B_REPLAN_REQUIRED"),
            None,
            None,
        )));
    }
    let mut ordered_group = state
        .frontier_groups
        .values()
        .filter(|group| {
            matches!(group.phase.as_str(), "ordered" | "settling")
                && (group.settled_index as usize) < group.ordered_candidate_ids.len()
                && group_can_run(state, group)
        })
        .min_by(|left, right| {
            left.sim_time_ms
                .cmp(&right.sim_time_ms)
                .then_with(|| group_debt(state, right).cmp(&group_debt(state, left)))
                .then_with(|| left.group_id.cmp(&right.group_id))
        })
        .cloned();
    if let Some(group) = ordered_group.take() {
        let previous_time = state.sim_time_ms;
        if group.sim_time_ms < state.sim_time_ms {
            pause_with_reason(control, "MISSED_TASK_DEADLINE")?;
            storage::write_control(conn, control)?;
            return Ok(Some(outcome(
                "paused",
                Some("MISSED_TASK_DEADLINE"),
                None,
                None,
            )));
        }
        if group.sim_time_ms.saturating_sub(state.sim_time_ms) > MAX_SIM_SPAN_MS {
            pause_with_reason(control, "STEP_BUDGET_LIMIT")?;
            storage::write_control(conn, control)?;
            return Ok(Some(outcome(
                "paused",
                Some("STEP_BUDGET_LIMIT"),
                None,
                None,
            )));
        }
        if group.sim_time_ms != state.sim_time_ms {
            state.sim_time_ms = group.sim_time_ms;
            for task in state.scheduled_tasks.values_mut() {
                task.remaining_duration_ms = task.due_sim_time_ms.saturating_sub(state.sim_time_ms);
            }
            state.rng_state.zero_time_steps = 0;
        }
        let candidate_id = group.ordered_candidate_ids[group.settled_index as usize].clone();
        let candidate = state
            .frontier_admissions
            .get(&candidate_id)
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let event_id = format!("event-{seq}");
        let (event_kind, reason, owner_id) = if candidate.status == "cancelled" {
            (
                match candidate.origin {
                    AdmissionOrigin::MockTask => "MockTaskRejected",
                    AdmissionOrigin::ActionStep | AdmissionOrigin::DeferredCompletion => {
                        "ActionStepRejected"
                    }
                },
                candidate.result_reason.as_deref().or(Some("CANCELLED")),
                candidate.owner_id.clone(),
            )
        } else {
            match candidate.origin {
                AdmissionOrigin::ActionStep | AdmissionOrigin::DeferredCompletion => {
                    let mut accepted = true;
                    let mut reason = None;
                    if let Err(error) = crate::runtime::read_snapshot_matches(state, &candidate) {
                        accepted = false;
                        reason = Some(error.code());
                    }
                    if accepted {
                        let workflow_id = candidate
                            .workflow_id
                            .as_deref()
                            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                        let action = state
                            .action_workflows
                            .get(workflow_id)
                            .and_then(|workflow| {
                                candidate.action_step_id.as_ref().and_then(|step_id| {
                                    workflow
                                        .intent
                                        .steps
                                        .iter()
                                        .find(|step| &step.step_id == step_id)
                                        .map(|step| step.action.clone())
                                })
                            })
                            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                        let validation =
                            if matches!(candidate.origin, AdmissionOrigin::DeferredCompletion) {
                                let task_id = candidate
                                    .task_id
                                    .as_deref()
                                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                                let task = state
                                    .scheduled_tasks
                                    .get(task_id)
                                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                                let inflight = state
                                    .inflight_actions
                                    .get(task_id)
                                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                                crate::action::validate_deferred_move(
                                    state,
                                    &candidate.owner_id,
                                    inflight,
                                )
                                .and_then(|_| {
                                    if task.task_kind == "move" {
                                        Ok(())
                                    } else {
                                        Err(Error::new("CORRUPT_STATE"))
                                    }
                                })
                            } else {
                                crate::action::validate_action_at_state(
                                    state,
                                    &candidate.owner_id,
                                    &action,
                                )
                            };
                        if let Err(error) = validation {
                            accepted = false;
                            reason = Some(error.code());
                        }
                    }
                    let event_kind = crate::action::settle_action_candidate(
                        state,
                        &candidate_id,
                        accepted,
                        reason,
                        &event_id,
                        seq,
                    )?;
                    (event_kind, reason, candidate.owner_id.clone())
                }
                AdmissionOrigin::MockTask => {
                    let task_for_goal = candidate
                        .task_id
                        .as_deref()
                        .and_then(|task_id| state.scheduled_tasks.get(task_id).cloned());
                    let effect_for_goal = candidate.effect.clone().or_else(|| {
                        candidate
                            .task_id
                            .as_deref()
                            .and_then(|task_id| control.attempts.get(task_id))
                            .and_then(|attempt| attempt.result.clone())
                    });
                    let (event_kind, reason, owner_id) =
                        settle_mock_candidate(conn, state, control, &candidate, seq, &event_id)?;
                    if let (Some(task), Some(effect)) =
                        (task_for_goal.as_ref(), effect_for_goal.as_ref())
                    {
                        record_goal_settlement(state, task, effect, reason, &event_id, seq)?;
                    }
                    (event_kind, reason, owner_id)
                }
            }
        };
        let group_before = state
            .frontier_groups
            .get(&group.group_id)
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if let Some(admission) = state.frontier_admissions.get_mut(&candidate_id) {
            admission.status = "settled".into();
            if matches!(candidate.origin, AdmissionOrigin::MockTask) {
                admission.effect = candidate.effect.clone();
            }
            admission.result_reason = reason.map(str::to_string);
            admission.settled_event_id = Some(event_id.clone());
        }
        update_actor_fairness(
            state,
            control,
            &group_before,
            &owner_id,
            seq,
            candidate.status != "cancelled",
        )?;
        let group_mut = state
            .frontier_groups
            .get_mut(&group.group_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        group_mut.settled_index = group_mut
            .settled_index
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        group_mut.event_ids.insert(candidate_id.clone(), event_id);
        if let Some(reason) = reason {
            group_mut
                .failure_reasons
                .insert(candidate_id.clone(), reason.into());
        }
        if group_mut.settled_index as usize == group_mut.ordered_candidate_ids.len() {
            group_mut.phase = "settled".into();
        } else {
            group_mut.phase = "settling".into();
        }
        let invalid_replan = matches!(
            reason,
            Some("STALE_READ_SET")
                | Some("INCOMPLETE_READ_SET")
                | Some("PRECONDITION_FAILED")
                | Some("INVALID_REFERENCE")
        );
        crate::runtime::record_frontier_progress(state, previous_time, true, invalid_replan)?;
        let parents = frontier_parent_ids(conn, state)?;
        let digest = crate::runtime::hash_value(&json!({
            "frontier_id": group.group_id,
            "candidate_id": candidate_id,
            "event_kind": event_kind,
        }))?;
        crate::runtime::remember(
            state,
            "wp3a3:frontier:settle",
            &candidate_id,
            digest,
            &owner_id,
            event_kind,
            seq,
            candidate.task_id.clone(),
        );
        crate::runtime::notice(state, seq, &owner_id);
        let mut ack = crate::runtime::persist_event(
            conn,
            control,
            state.clone(),
            &owner_id,
            event_kind,
            parents,
            fault,
        )?;
        ack.task_id = candidate.task_id.clone();
        return Ok(Some(accepted_outcome(
            if reason.is_some() {
                "rejected"
            } else {
                "progressed"
            },
            reason,
            ack,
            candidate.task_id.as_deref().unwrap_or(&group.group_id),
        )));
    }

    let mut collecting = state
        .frontier_groups
        .values()
        .filter(|group| group.phase == "collecting" && group_can_run(state, group))
        .min_by(|left, right| {
            left.sim_time_ms
                .cmp(&right.sim_time_ms)
                .then_with(|| group_debt(state, right).cmp(&group_debt(state, left)))
                .then_with(|| left.group_id.cmp(&right.group_id))
        })
        .cloned();
    if let Some(group) = collecting.take()
        && group_ready(state, control, &group)?
    {
        let draws = freeze_group_order(state, &group.group_id, control)?;
        let previous_time = state.sim_time_ms;
        crate::runtime::record_frontier_progress(state, previous_time, true, false)?;
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let digest = crate::runtime::hash_value(&json!({
            "frontier_id": group.group_id,
            "ordered_candidate_ids": state.frontier_groups[&group.group_id]
                .ordered_candidate_ids,
        }))?;
        crate::runtime::remember(
            state,
            "wp3a3:frontier:order",
            &group.group_id,
            digest,
            "scheduler",
            "FrontierOrderFrozen",
            seq,
            None,
        );
        crate::runtime::notice(state, seq, "scheduler");
        let ack = crate::runtime::persist_event_with_rng(
            conn,
            control,
            state.clone(),
            "scheduler",
            "FrontierOrderFrozen",
            frontier_parent_ids(conn, state)?,
            fault,
            draws,
        )?;
        return Ok(Some(accepted_outcome(
            "progressed",
            None,
            ack,
            &group.group_id,
        )));
    }

    let unsealed: Vec<&FrontierAdmissionRecord> = state
        .frontier_admissions
        .values()
        .filter(|candidate| candidate.frontier_id.is_none())
        .collect();
    if !unsealed.is_empty() {
        let earliest = unsealed
            .iter()
            .map(|candidate| candidate.effect_time_ms)
            .min()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let unsealed_tasks: BTreeSet<String> = unsealed
            .iter()
            .filter_map(|candidate| candidate.task_id.clone())
            .collect();
        if !state
            .scheduled_tasks
            .values()
            .any(|task| !unsealed_tasks.contains(&task.task_id) && task.due_sim_time_ms <= earliest)
        {
            return Ok(Some(outcome("waiting", Some("NECESSARY_SEAL"), None, None)));
        }
    }
    Ok(None)
}

// Keep event inputs explicit so the persisted transaction boundary is easy to audit.
#[allow(clippy::too_many_arguments)]
fn commit_tick_event(
    conn: &rusqlite::Connection,
    control: &mut ControlState,
    state: WorldState,
    task: &TaskRecord,
    event_kind: &str,
    parents: Vec<String>,
    effect: &MockEffect,
    fault: Option<crate::FaultPoint>,
    rng_outcomes: Vec<String>,
) -> Result<Ack> {
    let seq = control
        .head_seq
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let digest = crate::runtime::hash_value(&json!({"task_id":task.task_id,"effect":effect}))?;
    let mut state = state;
    remember(
        &mut state,
        "scheduler:task",
        &task.task_id,
        digest,
        &task.owner_id,
        event_kind,
        seq,
        Some(task.task_id.clone()),
    );
    notice(&mut state, seq, &task.owner_id);
    let mut ack = persist_event_with_rng(
        conn,
        control,
        state,
        &task.owner_id,
        event_kind,
        parents,
        fault,
        rng_outcomes,
    )?;
    ack.task_id = Some(task.task_id.clone());
    Ok(ack)
}

impl Runtime {
    pub fn create_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        validate_scenario(&scenario)?;
        let mut state = crate::genesis::state(seed);
        state.versions.schema_version = crate::WP2_PROTOCOL_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        for task in &scenario.tasks {
            validate_goal_spec(&state, task)?;
        }
        if scenario.key_on_hall_floor {
            state
                .physical_state
                .items
                .get_mut("key-unique")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = "hall".into();
        }
        if scenario.npc_b_in_hall {
            state
                .physical_state
                .actors
                .get_mut("npc-b")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .location_id = "hall".into();
        }
        let mut tasks: Vec<TaskRecord> = scenario
            .tasks
            .iter()
            .map(|spec| task_record(spec, &state.versions))
            .collect();
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        for task in &tasks {
            state
                .scheduled_tasks
                .insert(task.task_id.clone(), task.clone());
        }
        crate::runtime::create_initial(path, state)
    }

    pub fn create_c_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        validate_scenario(&scenario)?;
        validate_threat_consequences(&scenario)?;
        let mut state = crate::genesis::state(seed);
        state.versions.schema_version = crate::WP2C_PROTOCOL_VERSION.into();
        state.versions.observation_version = crate::WP2C_OBSERVATION_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        for task in &scenario.tasks {
            validate_goal_spec(&state, task)?;
        }
        if scenario.key_on_hall_floor {
            state
                .physical_state
                .items
                .get_mut("key-unique")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = "hall".into();
        }
        if scenario.npc_b_in_hall {
            state
                .physical_state
                .actors
                .get_mut("npc-b")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .location_id = "hall".into();
        }
        let mut tasks: Vec<TaskRecord> = scenario
            .tasks
            .iter()
            .map(|spec| task_record(spec, &state.versions))
            .collect();
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        for task in &tasks {
            state
                .scheduled_tasks
                .insert(task.task_id.clone(), task.clone());
        }
        crate::runtime::create_initial(path, state)
    }

    /// Compatibility entry point for the original protocol API.
    pub fn create_cancellation_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        Self::create_cancellation_scenario(path, seed, scenario)
    }

    pub fn create_cancellation_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        validate_scenario(&scenario)?;
        validate_threat_consequences(&scenario)?;
        let mut state = crate::genesis::state(seed);
        state.versions.schema_version = crate::WP3_PROTOCOL_VERSION.into();
        state.versions.reducer_version = crate::WP3_REDUCER_VERSION.into();
        state.versions.scheduler_version = crate::WP3_SCHEDULER_VERSION.into();
        state.versions.observation_version = crate::WP2C_OBSERVATION_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        for task in &scenario.tasks {
            validate_goal_spec(&state, task)?;
        }
        if scenario.key_on_hall_floor {
            state
                .physical_state
                .items
                .get_mut("key-unique")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = "hall".into();
        }
        if scenario.npc_b_in_hall {
            state
                .physical_state
                .actors
                .get_mut("npc-b")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .location_id = "hall".into();
        }
        let mut tasks: Vec<TaskRecord> = scenario
            .tasks
            .iter()
            .map(|spec| task_record(spec, &state.versions))
            .collect();
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        for task in &tasks {
            state
                .scheduled_tasks
                .insert(task.task_id.clone(), task.clone());
        }
        crate::runtime::create_initial(path, state)
    }

    /// Compatibility entry point for the original protocol API.
    pub fn create_action_workflow_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        Self::create_action_workflow_scenario(path, seed, scenario)
    }

    pub fn create_action_workflow_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        validate_scenario(&scenario)?;
        validate_threat_consequences(&scenario)?;
        let mut state = crate::genesis::state(seed);
        state.versions.schema_version = crate::WP3A2_PROTOCOL_VERSION.into();
        state.versions.reducer_version = crate::WP3A2_REDUCER_VERSION.into();
        state.versions.scheduler_version = crate::WP3A2_SCHEDULER_VERSION.into();
        state.versions.observation_version = crate::WP2C_OBSERVATION_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        for task in &scenario.tasks {
            validate_goal_spec(&state, task)?;
        }
        if scenario.key_on_hall_floor {
            state
                .physical_state
                .items
                .get_mut("key-unique")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = "hall".into();
        }
        if scenario.npc_b_in_hall {
            state
                .physical_state
                .actors
                .get_mut("npc-b")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .location_id = "hall".into();
        }
        let mut tasks: Vec<TaskRecord> = scenario
            .tasks
            .iter()
            .map(|spec| task_record(spec, &state.versions))
            .collect();
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        for task in &tasks {
            state
                .scheduled_tasks
                .insert(task.task_id.clone(), task.clone());
        }
        crate::runtime::create_initial(path, state)
    }

    /// Compatibility entry point for the original protocol API.
    pub fn create_frontier_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        Self::create_frontier_scenario(path, seed, scenario)
    }

    pub fn create_frontier_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        validate_scenario(&scenario)?;
        validate_threat_consequences(&scenario)?;
        let mut state = crate::genesis::state(seed);
        state.versions.schema_version = crate::WP3A3_PROTOCOL_VERSION.into();
        state.versions.reducer_version = crate::WP3A3_REDUCER_VERSION.into();
        state.versions.scheduler_version = crate::WP3A3_SCHEDULER_VERSION.into();
        state.versions.tie_break_policy_version = crate::WP3A3_TIE_BREAK_VERSION.into();
        state.versions.observation_version = crate::WP2C_OBSERVATION_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        for task in &scenario.tasks {
            validate_goal_spec(&state, task)?;
        }
        if scenario.key_on_hall_floor {
            state
                .physical_state
                .items
                .get_mut("key-unique")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = "hall".into();
        }
        if scenario.npc_b_in_hall {
            state
                .physical_state
                .actors
                .get_mut("npc-b")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .location_id = "hall".into();
        }
        let mut tasks: Vec<TaskRecord> = scenario
            .tasks
            .iter()
            .map(|spec| task_record(spec, &state.versions))
            .collect();
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        for task in &tasks {
            state
                .scheduled_tasks
                .insert(task.task_id.clone(), task.clone());
        }
        for actor_id in state.physical_state.actors.keys() {
            state.actor_fairness.insert(
                actor_id.clone(),
                ActorFairnessState {
                    actor_id: actor_id.clone(),
                    service_debt: 0,
                    last_opportunity_seq: 0,
                    eligible_streak: 0,
                },
            );
        }
        register_mock_admissions(&mut state)?;
        state.frontier_progress_budget = Some(FrontierProgressBudget::default());
        crate::runtime::create_initial(path, state)
    }

    /// Compatibility entry point for the original protocol API.
    pub fn create_autonomy_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        Self::create_autonomy_scenario(path, seed, scenario)
    }

    pub fn create_autonomy_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        validate_scenario(&scenario)?;
        validate_threat_consequences(&scenario)?;
        let mut state = crate::genesis::state(seed);
        state.versions.schema_version = crate::WP3B_PROTOCOL_VERSION.into();
        state.versions.reducer_version = crate::WP3B_REDUCER_VERSION.into();
        state.versions.scheduler_version = crate::WP3B_SCHEDULER_VERSION.into();
        state.versions.tie_break_policy_version = crate::WP3A3_TIE_BREAK_VERSION.into();
        state.versions.observation_version = crate::WP2C_OBSERVATION_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        for task in &scenario.tasks {
            validate_goal_spec(&state, task)?;
        }
        if scenario.key_on_hall_floor {
            state
                .physical_state
                .items
                .get_mut("key-unique")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = "hall".into();
        }
        if scenario.npc_b_in_hall {
            state
                .physical_state
                .actors
                .get_mut("npc-b")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .location_id = "hall".into();
        }
        let mut tasks: Vec<TaskRecord> = scenario
            .tasks
            .iter()
            .map(|spec| task_record(spec, &state.versions))
            .collect();
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        for task in &tasks {
            state
                .scheduled_tasks
                .insert(task.task_id.clone(), task.clone());
        }
        for actor_id in state.physical_state.actors.keys() {
            state.actor_fairness.insert(
                actor_id.clone(),
                ActorFairnessState {
                    actor_id: actor_id.clone(),
                    service_debt: 0,
                    last_opportunity_seq: 0,
                    eligible_streak: 0,
                },
            );
        }
        register_mock_admissions(&mut state)?;
        state.frontier_progress_budget = Some(FrontierProgressBudget::default());
        crate::runtime::create_initial(path, state)
    }

    /// Compatibility entry point for the original protocol API.
    pub fn create_c_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        Self::create_administration_scenario(path, seed, scenario)
    }

    pub fn create_administration_scenario(
        path: impl AsRef<Path>,
        seed: u64,
        scenario: MockScenario,
    ) -> Result<Self> {
        validate_scenario(&scenario)?;
        validate_threat_consequences(&scenario)?;
        let mut state = crate::genesis::state(seed);
        state.versions.schema_version = crate::WP3C_PROTOCOL_VERSION.into();
        state.versions.reducer_version = crate::WP3C_REDUCER_VERSION.into();
        state.versions.scheduler_version = crate::WP3C_SCHEDULER_VERSION.into();
        state.versions.tie_break_policy_version = crate::WP3A3_TIE_BREAK_VERSION.into();
        state.versions.observation_version = crate::WP2C_OBSERVATION_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        for task in &scenario.tasks {
            validate_goal_spec(&state, task)?;
        }
        if scenario.key_on_hall_floor {
            state
                .physical_state
                .items
                .get_mut("key-unique")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = "hall".into();
        }
        if scenario.npc_b_in_hall {
            state
                .physical_state
                .actors
                .get_mut("npc-b")
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .location_id = "hall".into();
        }
        let mut tasks: Vec<TaskRecord> = scenario
            .tasks
            .iter()
            .map(|spec| task_record(spec, &state.versions))
            .collect();
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        for task in &tasks {
            state
                .scheduled_tasks
                .insert(task.task_id.clone(), task.clone());
        }
        for actor_id in state.physical_state.actors.keys() {
            state.actor_fairness.insert(
                actor_id.clone(),
                ActorFairnessState {
                    actor_id: actor_id.clone(),
                    service_debt: 0,
                    last_opportunity_seq: 0,
                    eligible_streak: 0,
                },
            );
        }
        register_mock_admissions(&mut state)?;
        state.frontier_progress_budget = Some(FrontierProgressBudget::default());
        crate::runtime::create_initial(path, state)
    }

    /// Compatibility entry point for the original protocol API.
    pub fn create_b_opportunity(
        &mut self,
        auth: &crate::AuthContext,
        binding: &Binding,
        spec: crate::DecisionOpportunitySpec,
    ) -> Result<Ack> {
        self.create_decision_opportunity(auth, binding, spec)
    }

    pub fn create_decision_opportunity(
        &mut self,
        auth: &crate::AuthContext,
        binding: &Binding,
        spec: crate::DecisionOpportunitySpec,
    ) -> Result<Ack> {
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        if !matches!(
            state.versions.schema_version.as_str(),
            crate::WP3B_PROTOCOL_VERSION | crate::WP3C_PROTOCOL_VERSION
        ) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        crate::runtime::check_binding(&control, binding)?;
        let actor = crate::runtime::actor_of(auth)?;
        if actor != spec.owner_id {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if state
            .decision_opportunities
            .contains_key(&spec.opportunity_id)
        {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        let goal = state
            .goals
            .values()
            .find(|goal| goal.goal_id == spec.goal_id && goal.owner_id == spec.owner_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if !goal_has_predicate(&goal.goal_id) {
            return Err(Error::new("UNSUPPORTED_GOAL_PREDICATE"));
        }
        if spec.due_sim_time_ms < state.sim_time_ms
            || spec.opportunity_id.is_empty()
            || spec.reason.is_empty()
            || spec.trigger_refs.is_empty()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let trigger_refs = crate::runtime::canonicalize_causal_parents(
            &tx,
            &state,
            control.head_seq,
            &actor,
            &spec.trigger_refs,
        )?;
        let request_digest = crate::runtime::hash_value(&json!({
            "owner_id": spec.owner_id.clone(),
            "goal_id": spec.goal_id.clone(),
            "due_sim_time_ms": spec.due_sim_time_ms,
            "reason": spec.reason.clone(),
            "trigger_refs": trigger_refs.clone(),
            "effect": spec.effect.clone(),
            "entity_ids": spec.entity_ids.clone(),
            "resource_ids": spec.resource_ids.clone(),
            "location_ids": spec.location_ids.clone(),
        }))?;
        if let Some(existing) = state.decision_opportunities.values().find(|existing| {
            existing.owner_id == spec.owner_id
                && existing.goal_id == spec.goal_id
                && existing.due_sim_time_ms == spec.due_sim_time_ms
                && state
                    .goal_progress
                    .get(&existing.goal_id)
                    .is_none_or(|progress| progress.status != "completed")
        }) {
            if existing.request_digest == request_digest && !existing.created_event_ref.is_empty() {
                let event = storage::read_events(&tx)?
                    .into_iter()
                    .find(|event| event.event_id == existing.created_event_ref)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                return Ok(Ack {
                    event_seq: event.seq,
                    event_id: event.event_id,
                    task_id: Some(format!("opportunity-{}", existing.opportunity_id)),
                    idempotent_replay: true,
                });
            }
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        let task_spec = MockTaskSpec {
            task_id: format!("opportunity-{}", spec.opportunity_id),
            owner_id: spec.owner_id.clone(),
            goal_id: Some(spec.goal_id.clone()),
            due_sim_time_ms: spec.due_sim_time_ms,
            decision_barrier_time_ms: Some(spec.due_sim_time_ms),
            dependency_ids: Vec::new(),
            global_unknown: false,
            entity_ids: spec.entity_ids.clone(),
            resource_ids: spec.resource_ids.clone(),
            location_ids: spec.location_ids.clone(),
            effect: spec.effect.clone(),
        };
        validate_goal_spec(&state, &task_spec)?;
        validate_effect(&task_spec.effect, &task_spec.resource_ids)?;
        let envelope = task_record(&task_spec, &state.versions)
            .impact_envelope
            .clone();
        let view_digest = crate::runtime::hash_value(&json!({
            "actor": spec.owner_id,
            "goal": spec.goal_id,
            "branch": state.world_identity.branch_id,
            "head_seq": control.head_seq,
        }))?;
        state
            .goal_progress
            .entry(spec.goal_id.clone())
            .or_insert(GoalProgressRecord {
                goal_id: spec.goal_id.clone(),
                owner_id: spec.owner_id.clone(),
                goal_version: goal.version,
                status: "active".into(),
                evidence_event_ids: Vec::new(),
                last_checked_seq: control.head_seq,
            });
        state.decision_opportunities.insert(
            spec.opportunity_id.clone(),
            DecisionOpportunityRecord {
                opportunity_id: spec.opportunity_id.clone(),
                owner_id: spec.owner_id.clone(),
                goal_id: spec.goal_id,
                due_sim_time_ms: spec.due_sim_time_ms,
                reason: spec.reason,
                trigger_refs: trigger_refs.clone(),
                plan_generation: 0,
                effect_envelope: envelope,
                eligibility: "ready".into(),
                block_reason: None,
                base_view_digest: view_digest,
                branch_id: state.world_identity.branch_id.clone(),
                request_digest,
                created_event_ref: format!(
                    "event-{}",
                    control
                        .head_seq
                        .checked_add(1)
                        .ok_or_else(|| Error::new("OVERFLOW"))?
                ),
            },
        );
        let mut ack = crate::runtime::persist_event(
            &tx,
            &mut control,
            state,
            &actor,
            "BOpportunityCreated",
            trigger_refs,
            fault,
        )?;
        ack.task_id = Some(task_spec.task_id);
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ack)
    }

    /// Compatibility entry point for the original protocol API.
    pub fn propose_b_plan(
        &mut self,
        auth: &crate::AuthContext,
        binding: &Binding,
        opportunity_id: &str,
        spec: crate::GoalPlanSpec,
    ) -> Result<Ack> {
        self.propose_goal_plan(auth, binding, opportunity_id, spec)
    }

    pub fn propose_goal_plan(
        &mut self,
        auth: &crate::AuthContext,
        binding: &Binding,
        opportunity_id: &str,
        spec: crate::GoalPlanSpec,
    ) -> Result<Ack> {
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        if !matches!(
            state.versions.schema_version.as_str(),
            crate::WP3B_PROTOCOL_VERSION | crate::WP3C_PROTOCOL_VERSION
        ) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        crate::runtime::check_binding(&control, binding)?;
        let actor = crate::runtime::actor_of(auth)?;
        let opportunity = state
            .decision_opportunities
            .get(opportunity_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if opportunity.owner_id != actor || opportunity.eligibility != "ready" {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if spec.plan_id.is_empty() || spec.steps.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if state.goal_plans.contains_key(&spec.plan_id) {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        let mut tasks = Vec::new();
        for (index, step) in spec.steps.iter().enumerate() {
            if state.scheduled_tasks.contains_key(&step.task_id)
                || step.due_sim_time_ms < state.sim_time_ms
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            if index > 0 && step.due_sim_time_ms <= spec.steps[index - 1].due_sim_time_ms {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            let dependency_ids = tasks
                .last()
                .map(|task: &TaskRecord| vec![task.task_id.clone()])
                .unwrap_or_default();
            let task_spec = MockTaskSpec {
                task_id: step.task_id.clone(),
                owner_id: actor.clone(),
                goal_id: Some(opportunity.goal_id.clone()),
                due_sim_time_ms: step.due_sim_time_ms,
                decision_barrier_time_ms: Some(step.due_sim_time_ms),
                dependency_ids,
                global_unknown: false,
                entity_ids: step.entity_ids.clone(),
                resource_ids: step.resource_ids.clone(),
                location_ids: step.location_ids.clone(),
                effect: step.effect.clone(),
            };
            validate_goal_spec(&state, &task_spec)?;
            validate_effect(&task_spec.effect, &task_spec.resource_ids)?;
            tasks.push(task_record(&task_spec, &state.versions));
        }
        allocate_planned_mind_jobs(&state, &mut tasks)?;
        let task_ids: Vec<String> = tasks.iter().map(|task| task.task_id.clone()).collect();
        for task in tasks {
            let candidate = mock_admission_candidate(&state, &task)?;
            state.scheduled_tasks.insert(task.task_id.clone(), task);
            crate::runtime::admit_candidate(&mut state, candidate)?;
        }
        let config_binding = crate::runtime::read_config_binding(&tx, &state)?;
        crate::runtime::rewrap_attempts_with_config(&state, &mut control, config_binding);
        let view_ref = crate::runtime::hash_value(&json!({
            "opportunity": opportunity_id,
            "owner": actor,
            "branch": state.world_identity.branch_id,
            "head_seq": control.head_seq,
        }))?;
        state.goal_plans.insert(
            spec.plan_id.clone(),
            GoalPlanRecord {
                plan_id: spec.plan_id.clone(),
                owner_id: opportunity.owner_id.clone(),
                goal_id: opportunity.goal_id.clone(),
                generation: opportunity.plan_generation + 1,
                source_opportunity: opportunity_id.into(),
                base_seq_or_read_keys: vec![format!("head_seq:{}", control.head_seq)],
                source_view_ref: view_ref,
                steps: task_ids,
                status: "accepted".into(),
                failure_event_ref: None,
                supersedes_plan_id: None,
            },
        );
        state
            .decision_opportunities
            .get_mut(opportunity_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
            .eligibility = "served".into();
        let parent = storage::read_events(&tx)?
            .last()
            .map(|event| event.event_id.clone())
            .unwrap_or_else(|| state.world_identity.genesis_event_id.clone());
        let mut ack = crate::runtime::persist_event(
            &tx,
            &mut control,
            state,
            &actor,
            "BPlanRecorded",
            vec![parent],
            fault,
        )?;
        ack.task_id = Some(spec.plan_id);
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ack)
    }

    /// Run the deterministic, typed B host policy. The policy is deliberately
    /// not a model entry point: it derives eligible target work from the
    /// durable goal table, records a two-step plan, submits only the declared
    /// MockEffects, and advances the A3 frontier through the normal admission
    /// and settlement path.
    /// Compatibility entry point for the original protocol API.
    pub fn run_b_autonomy(&mut self, binding: &Binding) -> Result<crate::AutonomyReport> {
        self.run_mock_autonomy(binding)
    }

    pub fn run_mock_autonomy(&mut self, binding: &Binding) -> Result<crate::AutonomyReport> {
        let owners = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
        let mut opportunity_ids = Vec::new();
        let mut plan_ids = Vec::new();
        let mut planned_tasks: Vec<(String, u64, MockEffect)> = Vec::new();
        let mut tracked_task_ids = BTreeSet::new();

        for owner_id in owners {
            let goal_id = format!("goal-{owner_id}");
            let snapshot = self.debug_state(&crate::AuthContext::Administrator)?;
            if snapshot["b_goal_progress"][&goal_id]["status"] == "completed" {
                continue;
            }
            let existing = snapshot["b_opportunities"]
                .as_object()
                .and_then(|opportunities| {
                    opportunities.values().find(|opportunity| {
                        opportunity["owner_id"] == owner_id
                            && opportunity["goal_id"] == goal_id
                            && matches!(
                                opportunity["eligibility"].as_str(),
                                Some("ready") | Some("served")
                            )
                    })
                })
                .cloned();
            let opportunity_id = if let Some(existing) = existing {
                existing["opportunity_id"]
                    .as_str()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .to_string()
            } else {
                let head = self.status()?.head_seq;
                let opportunity_id = format!("auto-op-{owner_id}-{head}");
                let due = self.status()?.sim_time_ms;
                let (effect, entity_ids, location_ids) = policy_effect(owner_id, &goal_id, 1)?;
                self.create_decision_opportunity(
                    &crate::AuthContext::Npc(owner_id.into()),
                    binding,
                    crate::DecisionOpportunitySpec {
                        opportunity_id: opportunity_id.clone(),
                        owner_id: owner_id.into(),
                        goal_id: goal_id.clone(),
                        due_sim_time_ms: due,
                        reason: "trusted eligible target trigger".into(),
                        trigger_refs: vec!["genesis-01".into()],
                        effect,
                        entity_ids,
                        resource_ids: Vec::new(),
                        location_ids,
                    },
                )?;
                opportunity_id
            };

            let snapshot = self.debug_state(&crate::AuthContext::Administrator)?;
            let already_planned = snapshot["b_goal_plans"].as_object().is_some_and(|plans| {
                plans.values().any(|plan| {
                    plan["source_opportunity"] == opportunity_id && plan["status"] != "completed"
                })
            });
            if already_planned {
                let plan = snapshot["b_goal_plans"]
                    .as_object()
                    .and_then(|plans| {
                        plans.values().find(|plan| {
                            plan["source_opportunity"] == opportunity_id
                                && plan["status"] != "completed"
                        })
                    })
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let plan_id = plan["plan_id"]
                    .as_str()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .to_owned();
                opportunity_ids.push(opportunity_id);
                plan_ids.push(plan_id);
                for task_id in plan["steps"]
                    .as_array()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .iter()
                    .map(|value| value.as_str().ok_or_else(|| Error::new("CORRUPT_STATE")))
                {
                    let task_id = task_id?;
                    tracked_task_ids.insert(task_id.to_owned());
                    if let Some(task_value) = snapshot["scheduled_tasks"].get(task_id) {
                        let task: TaskRecord = serde_json::from_value(task_value.clone())
                            .map_err(|_| Error::new("CORRUPT_STATE"))?;
                        let effect = task
                            .mock_effect
                            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                        planned_tasks.push((task.task_id, task.due_sim_time_ms, effect));
                    }
                }
                continue;
            }
            let base_time = self.status()?.sim_time_ms;
            let next_time = base_time
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            let (first_effect, first_entities, first_locations) =
                policy_effect(owner_id, &goal_id, 1)?;
            let (second_effect, second_entities, second_locations) =
                policy_effect(owner_id, &goal_id, 2)?;
            let plan_id = format!("auto-plan-{owner_id}-{}", self.status()?.head_seq);
            let first_task_id = format!("{plan_id}-step-1");
            let second_task_id = format!("{plan_id}-step-2");
            self.propose_goal_plan(
                &crate::AuthContext::Npc(owner_id.into()),
                binding,
                &opportunity_id,
                crate::GoalPlanSpec {
                    plan_id: plan_id.clone(),
                    steps: vec![
                        crate::GoalPlanStep {
                            task_id: first_task_id.clone(),
                            due_sim_time_ms: base_time,
                            effect: first_effect.clone(),
                            entity_ids: first_entities,
                            resource_ids: Vec::new(),
                            location_ids: first_locations,
                        },
                        crate::GoalPlanStep {
                            task_id: second_task_id.clone(),
                            due_sim_time_ms: next_time,
                            effect: second_effect.clone(),
                            entity_ids: second_entities,
                            resource_ids: Vec::new(),
                            location_ids: second_locations,
                        },
                    ],
                },
            )?;
            opportunity_ids.push(opportunity_id);
            plan_ids.push(plan_id);
            tracked_task_ids.insert(first_task_id.clone());
            tracked_task_ids.insert(second_task_id.clone());
            planned_tasks.push((first_task_id, base_time, first_effect));
            planned_tasks.push((second_task_id, next_time, second_effect));
        }

        let mut due_times: Vec<u64> = planned_tasks.iter().map(|(_, due, _)| *due).collect();
        due_times.sort();
        due_times.dedup();
        for due in due_times {
            self.seal_frontier(binding, due)?;
            for (task_id, task_due, effect) in &planned_tasks {
                if *task_due == due {
                    self.return_mock(binding, task_id, effect.clone())?;
                }
            }
            let mut settled = false;
            for _ in 0..crate::mock_runtime::MAX_EVENTS_PER_ADVANCE {
                let pending =
                    self.debug_state(&crate::AuthContext::Administrator)?["scheduled_tasks"]
                        .as_object()
                        .is_some_and(|tasks| {
                            planned_tasks.iter().any(|(task_id, task_due, _)| {
                                *task_due == due && tasks.contains_key(task_id)
                            })
                        });
                if !pending {
                    settled = true;
                    break;
                }
                let outcome = self.tick(binding)?;
                if outcome.status == "paused" {
                    return Err(Error::new("B_AUTONOMY_HALTED"));
                }
            }
            if !settled {
                return Err(Error::new("B_AUTONOMY_INCOMPLETE"));
            }
        }

        let final_state = self.debug_state(&crate::AuthContext::Administrator)?;
        let completed_goal_ids = owners
            .iter()
            .filter_map(|owner_id| {
                let goal_id = format!("goal-{owner_id}");
                (final_state["b_goal_progress"][&goal_id]["status"] == "completed")
                    .then_some(goal_id)
            })
            .collect::<Vec<_>>();
        if !planned_tasks.is_empty() && completed_goal_ids.len() < plan_ids.len() {
            return Err(Error::new("B_AUTONOMY_INCOMPLETE"));
        }
        let task_ids = tracked_task_ids;
        let settled_event_ids = final_state["a3_admissions"]
            .as_object()
            .into_iter()
            .flat_map(|admissions| admissions.values())
            .filter(|admission| {
                admission["task_id"]
                    .as_str()
                    .is_some_and(|task_id| task_ids.contains(task_id))
                    && admission["status"] == "settled"
            })
            .filter_map(|admission| admission["settled_event_id"].as_str().map(str::to_owned))
            .collect();
        Ok(crate::AutonomyReport {
            opportunity_ids,
            plan_ids,
            settled_event_ids,
            completed_goal_ids,
        })
    }

    /// Compatibility entry point for the original protocol API.
    pub fn replan_b_plan(
        &mut self,
        auth: &crate::AuthContext,
        binding: &Binding,
        plan_id: &str,
        failed_task_id: &str,
        reason: &str,
    ) -> Result<Ack> {
        self.replan_goal_plan(auth, binding, plan_id, failed_task_id, reason)
    }

    pub fn replan_goal_plan(
        &mut self,
        auth: &crate::AuthContext,
        binding: &Binding,
        plan_id: &str,
        failed_task_id: &str,
        reason: &str,
    ) -> Result<Ack> {
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        if !matches!(
            state.versions.schema_version.as_str(),
            crate::WP3B_PROTOCOL_VERSION | crate::WP3C_PROTOCOL_VERSION
        ) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        crate::runtime::check_binding(&control, binding)?;
        let actor = crate::runtime::actor_of(auth)?;
        let plan = state
            .goal_plans
            .get(plan_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if plan.owner_id != actor || !plan.steps.iter().any(|step| step == failed_task_id) {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if reason.is_empty() || reason.len() > 1024 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let candidate = state
            .frontier_admissions
            .values()
            .find(|candidate| candidate.task_id.as_deref() == Some(failed_task_id))
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let trigger_ref = candidate
            .settled_event_id
            .clone()
            .ok_or_else(|| Error::new("PRECONDITION_FAILED"))?;
        if candidate.status != "settled" || candidate.result_reason.is_none() {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        let failed_index = plan
            .steps
            .iter()
            .position(|step| step == failed_task_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let downstream_step_ids: Vec<String> = plan
            .steps
            .iter()
            .skip(failed_index.saturating_add(1))
            .cloned()
            .collect();
        if downstream_step_ids.iter().any(|task_id| {
            state.frontier_admissions.values().any(|admission| {
                admission.task_id.as_deref() == Some(task_id.as_str())
                    && admission.status == "settled"
            })
        }) {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        let audit_id = format!("replan-{plan_id}-{failed_task_id}");
        if state.replan_audits.contains_key(&audit_id) {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        let plan_mut = state
            .goal_plans
            .get_mut(plan_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        plan_mut.status = "replan_pending".into();
        plan_mut.failure_event_ref = Some(trigger_ref.clone());
        plan_mut
            .base_seq_or_read_keys
            .push(format!("replan_head_seq:{}", control.head_seq));
        let opportunity_id = plan_mut.source_opportunity.clone();
        if let Some(opportunity) = state.decision_opportunities.get_mut(&opportunity_id) {
            opportunity.eligibility = "ready".into();
            opportunity.plan_generation = opportunity
                .plan_generation
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
        }
        let invalidated: BTreeSet<String> = downstream_step_ids.iter().cloned().collect();
        for task_id in &invalidated {
            state.scheduled_tasks.remove(task_id);
            control.attempts.remove(task_id);
        }
        let invalidated_candidate_ids: BTreeSet<String> = state
            .frontier_admissions
            .iter()
            .filter(|(_, admission)| {
                admission
                    .task_id
                    .as_ref()
                    .is_some_and(|task_id| invalidated.contains(task_id))
            })
            .map(|(candidate_id, _)| candidate_id.clone())
            .collect();
        for candidate_id in &invalidated_candidate_ids {
            state.frontier_admissions.remove(candidate_id);
        }
        let mut empty_group_ids = Vec::new();
        for group in state.frontier_groups.values_mut() {
            let removed_before_settled = group
                .ordered_candidate_ids
                .iter()
                .take(group.settled_index as usize)
                .filter(|candidate_id| invalidated_candidate_ids.contains(*candidate_id))
                .count() as u64;
            group
                .member_candidate_ids
                .retain(|candidate_id| !invalidated_candidate_ids.contains(candidate_id));
            group
                .ordered_candidate_ids
                .retain(|candidate_id| !invalidated_candidate_ids.contains(candidate_id));
            group
                .event_ids
                .retain(|candidate_id, _| !invalidated_candidate_ids.contains(candidate_id));
            group
                .failure_reasons
                .retain(|candidate_id, _| !invalidated_candidate_ids.contains(candidate_id));
            group.settled_index = group.settled_index.saturating_sub(removed_before_settled);
            if group.member_candidate_ids.is_empty() {
                empty_group_ids.push(group.group_id.clone());
            } else if group.settled_index as usize == group.ordered_candidate_ids.len() {
                group.phase = "settled".into();
            }
        }
        for group_id in empty_group_ids {
            state.frontier_groups.remove(&group_id);
        }
        state.replan_audits.insert(
            audit_id.clone(),
            ReplanAuditRecord {
                audit_id,
                old_plan_id: plan_id.into(),
                trigger_ref: trigger_ref.clone(),
                observed_by_actor_receipt_ids: Vec::new(),
                invalidated_step_ids: std::iter::once(failed_task_id.into())
                    .chain(downstream_step_ids)
                    .collect(),
                proposed_plan_id: None,
                reason: reason.into(),
                diagnostics: candidate
                    .result_reason
                    .clone()
                    .unwrap_or_else(|| "REJECTED".into()),
            },
        );
        let mut ack = crate::runtime::persist_event(
            &tx,
            &mut control,
            state,
            &actor,
            "BReplanRequested",
            vec![trigger_ref],
            fault,
        )?;
        ack.task_id = Some(plan_id.into());
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ack)
    }

    pub fn return_mock(
        &mut self,
        binding: &Binding,
        task_id: &str,
        effect: MockEffect,
    ) -> Result<()> {
        let tx = self.begin_write()?;
        let (state, mut control) = load_checked(&tx)?;
        check_binding(&control, binding)?;
        if crate::supports_frontier(&state.versions.schema_version)
            && let Some(candidate) = state
                .frontier_admissions
                .values()
                .find(|candidate| candidate.task_id.as_deref() == Some(task_id))
            && !state.scheduled_tasks.contains_key(task_id)
        {
            if candidate.status == "settled" {
                if candidate.effect.as_ref() == Some(&effect) {
                    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                    return Ok(());
                }
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            return Err(Error::new("STALE_EPOCH"));
        }
        let task = state
            .scheduled_tasks
            .get(task_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if task.task_kind != "mock_decision" {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if matches!(&effect, MockEffect::Marker { .. }) && task.planned_mind_job_id.is_none() {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        effect_within_task(task, &effect)?;
        let attempt = control
            .attempts
            .get_mut(task_id)
            .ok_or_else(|| Error::new("PRECONDITION_FAILED"))?;
        if let Some((config_revision, config_digest)) =
            crate::runtime::read_config_binding(&tx, &state)?
            && (attempt.config_revision != config_revision
                || attempt.config_digest != config_digest)
        {
            return Err(Error::new("STALE_CONFIG_REVISION"));
        }
        if (attempt.run_epoch, attempt.writer_generation)
            != (binding.run_epoch, binding.writer_generation)
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        if let Some(existing) = &attempt.result {
            if existing == &effect && attempt.status == "ready" {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                return Ok(());
            }
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        if attempt.status != "pending" {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        attempt.result = Some(effect);
        attempt.status = "ready".into();
        storage::write_control(&tx, &control)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn fail_mock(&mut self, binding: &Binding, task_id: &str, reason: &str) -> Result<()> {
        if !["timeout", "malformed", "unknown_usage"].contains(&reason) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let tx = self.begin_write()?;
        let (state, mut control) = load_checked(&tx)?;
        check_binding(&control, binding)?;
        if crate::supports_frontier(&state.versions.schema_version)
            && let Some(candidate) = state
                .frontier_admissions
                .values()
                .find(|candidate| candidate.task_id.as_deref() == Some(task_id))
            && candidate.status == "settled"
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        if state
            .scheduled_tasks
            .get(task_id)
            .is_none_or(|task| task.task_kind != "mock_decision")
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let attempt = control
            .attempts
            .get_mut(task_id)
            .ok_or_else(|| Error::new("PRECONDITION_FAILED"))?;
        if (attempt.run_epoch, attempt.writer_generation)
            != (binding.run_epoch, binding.writer_generation)
            || attempt.status == "ready"
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        attempt.failure_count = attempt
            .failure_count
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        attempt.result = None;
        attempt.last_failure_reason = Some(reason.to_string());
        if attempt.failure_count >= 2 {
            attempt.status = "failed".into();
            pause_with_reason(&mut control, "MOCK_FAILURE_LIMIT")?;
        } else {
            attempt.status = "pending".into();
        }
        storage::write_control(&tx, &control)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn tick(&mut self, binding: &Binding) -> Result<TickOutcome> {
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        if control.run_state != "RUNNING" {
            let reason = if control.run_state == "CLOSED" {
                "CLOSED"
            } else {
                "PAUSED"
            };
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(outcome("paused", Some(reason), None, None));
        }
        check_binding(&control, binding)?;
        if state.rng_state.zero_time_steps >= ZERO_TIME_LIMIT {
            pause_with_reason(&mut control, "ZERO_TIME_LIMIT")?;
            storage::write_control(&tx, &control)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(outcome("paused", Some("ZERO_TIME_LIMIT"), None, None));
        }

        if crate::supports_frontier(&state.versions.schema_version)
            && let Some(frontier_tick) = tick_frontier(&tx, &mut state, &mut control, fault)?
        {
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(frontier_tick);
        }

        let plan = scheduler::plan(&state, &control);
        match plan {
            Plan::Diagnostic(reason) => {
                pause_with_reason(&mut control, reason)?;
                storage::write_control(&tx, &control)?;
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                Ok(outcome("paused", Some(reason), None, None))
            }
            Plan::Idle => {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                Ok(outcome("idle", None, None, None))
            }
            Plan::Waiting(reason) => {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                Ok(outcome("waiting", Some(reason), None, None))
            }
            Plan::Action {
                task_id,
                candidate_ids,
                event_time_ms,
                rng_draw,
                rng_state_after,
            } => {
                let task = state
                    .scheduled_tasks
                    .get(&task_id)
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                scheduler::update_eligibility(&mut state, &candidate_ids, &task.owner_id)?;
                let rng_outcomes = update_rng(&mut state, rng_draw, rng_state_after)?;
                if event_time_ms < state.sim_time_ms {
                    pause_with_reason(&mut control, "MISSED_TASK_DEADLINE")?;
                    storage::write_control(&tx, &control)?;
                    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                    return Ok(outcome("paused", Some("MISSED_TASK_DEADLINE"), None, None));
                }
                if event_time_ms != task.due_sim_time_ms {
                    return Err(Error::new("CORRUPT_STATE"));
                }

                if task.task_kind == "move" {
                    let action = state
                        .inflight_actions
                        .get(&task_id)
                        .cloned()
                        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                    let task_parents = vec![action.start_event_id.clone()];
                    let seq = control
                        .head_seq
                        .checked_add(1)
                        .ok_or_else(|| Error::new("OVERFLOW"))?;
                    if task.action_intent_id.is_some()
                        && let Err(error) =
                            crate::action::validate_deferred_move(&state, &task.owner_id, &action)
                    {
                        crate::action::reject_deferred_task(
                            &mut state,
                            &task,
                            error.code(),
                            &format!("event-{seq}"),
                        )?;
                        crate::runtime::remember(
                            &mut state,
                            "scheduler:action",
                            &task_id,
                            crate::runtime::hash_value(&task_id)?,
                            &task.owner_id,
                            "ActionStepRejected",
                            seq,
                            Some(task_id.clone()),
                        );
                        crate::runtime::notice(&mut state, seq, &task.owner_id);
                        let mut ack = persist_event_with_rng(
                            &tx,
                            &mut control,
                            state,
                            &task.owner_id,
                            "ActionStepRejected",
                            task_parents,
                            fault,
                            rng_outcomes,
                        )?;
                        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                        ack.task_id = Some(task_id.clone());
                        return Ok(accepted_outcome(
                            "progressed",
                            Some(error.code()),
                            ack,
                            &task_id,
                        ));
                    }
                    apply_move_completion(&mut state, &task, &action)?;
                    if task.action_intent_id.is_some() {
                        crate::action::complete_deferred_task(
                            &mut state,
                            &task,
                            &format!("event-{seq}"),
                        )?;
                    }
                    remember(
                        &mut state,
                        "world-r1-baseline:branch-baseline:CompleteMove",
                        &task_id,
                        crate::runtime::hash_value(&task_id)?,
                        &task.owner_id,
                        "MoveCompleted",
                        seq,
                        Some(task_id.clone()),
                    );
                    notice(&mut state, seq, &task.owner_id);
                    let mut ack = persist_event_with_rng(
                        &tx,
                        &mut control,
                        state,
                        &task.owner_id,
                        "MoveCompleted",
                        task_parents,
                        fault,
                        rng_outcomes,
                    )?;
                    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                    ack.task_id = Some(task_id.clone());
                    Ok(accepted_outcome("progressed", None, ack, &task_id))
                } else if task.task_kind == "action_wait" {
                    let old_time = state.sim_time_ms;
                    state.sim_time_ms = event_time_ms;
                    for pending in state.scheduled_tasks.values_mut() {
                        pending.remaining_duration_ms =
                            pending.due_sim_time_ms.saturating_sub(state.sim_time_ms);
                    }
                    state.rng_state.zero_time_steps = if old_time == state.sim_time_ms {
                        state
                            .rng_state
                            .zero_time_steps
                            .checked_add(1)
                            .ok_or_else(|| Error::new("OVERFLOW"))?
                    } else {
                        0
                    };
                    state.scheduled_tasks.remove(&task_id);
                    let seq = control
                        .head_seq
                        .checked_add(1)
                        .ok_or_else(|| Error::new("OVERFLOW"))?;
                    crate::action::complete_deferred_task(
                        &mut state,
                        &task,
                        &format!("event-{seq}"),
                    )?;
                    let parents = task_parents(&state, &task);
                    let ack = crate::action::commit_deferred_tick(
                        &tx,
                        &mut control,
                        state,
                        &task,
                        parents,
                        fault,
                        rng_outcomes,
                    )?;
                    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                    Ok(accepted_outcome("progressed", None, ack, &task_id))
                } else {
                    let old_time = state.sim_time_ms;
                    state.sim_time_ms = event_time_ms;
                    for pending in state.scheduled_tasks.values_mut() {
                        pending.remaining_duration_ms =
                            pending.due_sim_time_ms.saturating_sub(state.sim_time_ms);
                    }
                    let effect = if task.task_kind == "mock_decision" {
                        control
                            .attempts
                            .get(&task_id)
                            .and_then(|attempt| attempt.result.clone())
                            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    } else {
                        task.mock_effect
                            .clone()
                            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    };
                    effect_within_task(&task, &effect)?;
                    let mut status = "progressed";
                    let mut reason = None;
                    let mut observation_id = None;
                    let mut response_barrier_created = false;
                    let event_kind = match &effect {
                        MockEffect::Marker { .. } => "MockTaskCompleted",
                        MockEffect::VisibleObservation { text } => {
                            let seq = control
                                .head_seq
                                .checked_add(1)
                                .ok_or_else(|| Error::new("OVERFLOW"))?;
                            observation_id = record_visible_observation(
                                &mut state,
                                &task,
                                text,
                                crate::ObservationPointKind::Environment,
                                false,
                                &format!("event-{seq}"),
                                seq,
                            )?;
                            "VisibleObservation"
                        }
                        MockEffect::VisibleThreat {
                            consequence_task_id,
                            text,
                        } => {
                            let seq = control
                                .head_seq
                                .checked_add(1)
                                .ok_or_else(|| Error::new("OVERFLOW"))?;
                            response_barrier_created = record_visible_threat(
                                &mut state,
                                &task,
                                consequence_task_id,
                                text,
                                &format!("event-{seq}"),
                                seq,
                            )?
                            .is_some();
                            if response_barrier_created {
                                observation_id = state
                                    .observations
                                    .values()
                                    .find(|observation| {
                                        observation
                                            .source_event_refs
                                            .iter()
                                            .any(|source| source == &format!("event-{seq}"))
                                    })
                                    .map(|observation| observation.observation_id.clone());
                            }
                            "ThreatPrelude"
                        }
                        MockEffect::Communicate { .. } => "MockCommunication",
                        MockEffect::ClaimItem { item_id }
                            if claim_is_legal(&state, &task, item_id) =>
                        {
                            state
                                .physical_state
                                .items
                                .get_mut(item_id)
                                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                                .owner_id = task.owner_id.clone();
                            "MockTaskCompleted"
                        }
                        MockEffect::ClaimItem { .. } => {
                            status = "rejected";
                            reason = Some("ResourceConflict");
                            "MockTaskRejected"
                        }
                    };
                    let task = state
                        .scheduled_tasks
                        .remove(&task_id)
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    if status != "rejected"
                        && let MockEffect::Marker { text } = &effect
                    {
                        let seq = control
                            .head_seq
                            .checked_add(1)
                            .ok_or_else(|| Error::new("OVERFLOW"))?;
                        crate::mind::add_marker_experience(
                            &mut state,
                            &task,
                            text,
                            &format!("event-{seq}"),
                        )?;
                    }
                    if status != "rejected"
                        && let MockEffect::Communicate {
                            recipient_id,
                            channel,
                            payload,
                        } = &effect
                    {
                        let seq = control
                            .head_seq
                            .checked_add(1)
                            .ok_or_else(|| Error::new("OVERFLOW"))?;
                        apply_communication(
                            &mut state,
                            &task,
                            recipient_id,
                            channel,
                            payload,
                            &format!("event-{seq}"),
                        )?;
                    }
                    if let Some(attempt) = control.attempts.get_mut(&task_id) {
                        attempt.result = None;
                        attempt.status = if status == "rejected" {
                            "rejected"
                        } else {
                            "accepted"
                        }
                        .into();
                    }
                    if response_barrier_created {
                        pause_with_reason(&mut control, "observation")?;
                    }
                    advance_zero_time_counter(&mut state, old_time)?;
                    let parents = task_parents(&state, &task);
                    let ack = commit_tick_event(
                        &tx,
                        &mut control,
                        state,
                        &task,
                        event_kind,
                        parents,
                        &effect,
                        fault,
                        rng_outcomes,
                    )?;
                    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                    if response_barrier_created {
                        let mut paused = outcome(
                            "paused",
                            Some("OBSERVATION_BARRIER"),
                            Some(ack.event_id),
                            Some(task_id.clone()),
                        );
                        if paused.event_id.is_none() {
                            paused.event_id = observation_id;
                        }
                        Ok(paused)
                    } else {
                        Ok(accepted_outcome(status, reason, ack, &task_id))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod a3_fairness_tests {
    use std::collections::BTreeMap;

    use super::*;

    fn candidate(candidate_id: &str, owner_id: &str) -> FrontierAdmissionRecord {
        FrontierAdmissionRecord {
            candidate_id: candidate_id.into(),
            owner_id: owner_id.into(),
            origin: AdmissionOrigin::ActionStep,
            effect_time_ms: 0,
            causal_layer: 2,
            read_keys: Vec::new(),
            write_keys: Vec::new(),
            impact_envelope: ImpactEnvelope {
                global_unknown: false,
                entity_ids: vec![owner_id.into()],
                resource_ids: Vec::new(),
                location_ids: Vec::new(),
                recipient_ids: Vec::new(),
                earliest_effect_time_ms: 0,
            },
            read_snapshot: AdmissionReadSnapshot::default(),
            task_id: None,
            workflow_id: None,
            action_step_id: None,
            frontier_id: None,
            admitted_run_epoch: 0,
            admitted_writer_generation: 1,
            status: "admitted".into(),
            effect: None,
            result_reason: None,
            settled_event_id: None,
        }
    }

    fn group(group_id: &str, candidate_id: &str) -> ClosedFrontierGroup {
        ClosedFrontierGroup {
            group_id: group_id.into(),
            sim_time_ms: 0,
            member_candidate_ids: vec![candidate_id.into()],
            impact_envelope: ImpactEnvelope {
                global_unknown: false,
                entity_ids: Vec::new(),
                resource_ids: Vec::new(),
                location_ids: Vec::new(),
                recipient_ids: Vec::new(),
                earliest_effect_time_ms: 0,
            },
            dependency_hash: group_id.into(),
            phase: "collecting".into(),
            admission_closed: true,
            ordered_candidate_ids: Vec::new(),
            tie_break_version: crate::WP3A3_TIE_BREAK_VERSION.into(),
            tie_draw: None,
            settled_index: 0,
            failure_reasons: BTreeMap::new(),
            event_ids: BTreeMap::new(),
        }
    }

    #[test]
    fn other_ordered_group_keeps_its_first_unsettled_actor_eligible() {
        let mut state = crate::genesis::state(0);
        for actor_id in ["player", "npc-a", "npc-b", "npc-c", "npc-d", "npc-e"] {
            state.actor_fairness.insert(
                actor_id.into(),
                ActorFairnessState {
                    actor_id: actor_id.into(),
                    service_debt: 0,
                    last_opportunity_seq: 0,
                    eligible_streak: 0,
                },
            );
        }
        state
            .frontier_admissions
            .insert("candidate-a".into(), candidate("candidate-a", "npc-a"));
        state
            .frontier_admissions
            .insert("candidate-b".into(), candidate("candidate-b", "npc-b"));
        state
            .frontier_groups
            .insert("group-a".into(), group("group-a", "candidate-a"));
        state
            .frontier_groups
            .insert("group-b".into(), group("group-b", "candidate-b"));
        let control = ControlState {
            run_epoch: 0,
            writer_generation: 1,
            run_state: "RUNNING".into(),
            writer_state: "ACTIVE".into(),
            head_seq: 0,
            sim_time_ms: 0,
            attempts: BTreeMap::new(),
            mind_attempts: BTreeMap::new(),
            mind_rejection_counts: BTreeMap::new(),
            next_mind_attempt_seq: 0,
            last_pause_reason: None,
        };
        freeze_group_order(&mut state, "group-a", &control).expect("freeze A");
        freeze_group_order(&mut state, "group-b", &control).expect("freeze B");
        let group_a = state.frontier_groups["group-a"].clone();
        state
            .frontier_admissions
            .get_mut("candidate-a")
            .unwrap()
            .status = "settled".into();
        update_actor_fairness(&mut state, &control, &group_a, "npc-a", 1, true)
            .expect("record A service");
        assert_eq!(state.actor_fairness["npc-b"].service_debt, 1);
    }
}
