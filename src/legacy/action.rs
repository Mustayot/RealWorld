//! Trusted, typed WP3-A2 action inputs and durable workflow records.

use crate::{
    AuthContext, Binding, Error, Result, Runtime,
    domain::{
        ActorRecord, AdmissionOrigin, AdmissionReadSnapshot, FactRecord, FrontierAdmissionRecord,
        ImpactEnvelope, InflightActionRecord, TaskRecord, WorldState,
    },
    runtime::{
        self, actor_of, check_binding, hash_value, load_checked, lookup, notice, persist_event,
        remember,
    },
    storage,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const MAX_ID_LEN: usize = 128;
const MAX_TEXT_LEN: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepOutcome {
    Accepted,
    Scheduled,
    Pending,
    Rejected,
    Noop,
}

impl StepOutcome {
    fn event_kind(self) -> &'static str {
        match self {
            Self::Accepted | Self::Noop => "ActionStepAccepted",
            Self::Scheduled => "ActionStepScheduled",
            Self::Pending => "ActionCandidateRegistered",
            Self::Rejected => "ActionStepRejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum Action {
    #[serde(rename = "MOVE")]
    Move { destination_id: String },
    #[serde(rename = "TRANSFER")]
    Transfer {
        item_id: String,
        to_actor_id: String,
    },
    #[serde(rename = "COMMUNICATE")]
    Communicate {
        recipient_ids: Vec<String>,
        channel: String,
        speech_text: String,
    },
    #[serde(rename = "WAIT")]
    Wait { duration_ms: u64 },
    #[serde(rename = "INTERACT")]
    Interact {
        target_id: String,
        affordance_id: String,
        #[serde(default)]
        arguments: BTreeMap<String, String>,
    },
    #[serde(rename = "CLARIFY")]
    Clarify { missing_fields: Vec<String> },
    #[serde(other)]
    Unknown,
}

impl Action {
    pub fn wait(duration_ms: u64) -> Self {
        Self::Wait { duration_ms }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::Move { destination_id } if valid_id(destination_id) => Ok(()),
            Self::Transfer {
                item_id,
                to_actor_id,
            } if valid_id(item_id) && valid_id(to_actor_id) => Ok(()),
            Self::Communicate {
                recipient_ids,
                channel,
                speech_text,
            } if !recipient_ids.is_empty()
                && recipient_ids.len() <= 16
                && unique_valid_ids(recipient_ids)
                && matches!(channel.as_str(), "whisper" | "speech" | "direct_message")
                && !speech_text.is_empty()
                && speech_text.len() <= MAX_TEXT_LEN =>
            {
                Ok(())
            }
            Self::Wait { duration_ms } if (1..=3_600_000).contains(duration_ms) => Ok(()),
            Self::Interact {
                target_id,
                affordance_id,
                arguments,
            } if valid_id(target_id)
                && valid_id(affordance_id)
                && arguments.len() <= 16
                && arguments
                    .iter()
                    .all(|(key, value)| valid_id(key) && value.len() <= MAX_TEXT_LEN) =>
            {
                Ok(())
            }
            Self::Clarify { missing_fields }
                if !missing_fields.is_empty()
                    && missing_fields.len() <= 16
                    && unique_valid_ids(missing_fields) =>
            {
                Ok(())
            }
            Self::Unknown => Ok(()),
            _ => Err(Error::new("INVALID_SCHEMA")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionStep {
    pub step_id: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReplanContext {
    pub actor_id: String,
    pub current_state_digest: String,
    pub accepted_step_ids: Vec<String>,
    pub rejected_step_id: String,
    pub rejection_code: String,
    pub remaining_goal: String,
    pub remaining_steps: Vec<ActionStep>,
}

pub(crate) trait ActionReplanner {
    fn propose(&self, context: &ReplanContext) -> Result<Option<Vec<ActionStep>>>;
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MockActionReplanner;

impl ActionReplanner for MockActionReplanner {
    fn propose(&self, context: &ReplanContext) -> Result<Option<Vec<ActionStep>>> {
        let _ = (
            &context.actor_id,
            &context.current_state_digest,
            &context.accepted_step_ids,
            &context.remaining_goal,
            &context.remaining_steps,
        );
        if context.rejected_step_id == "take-back"
            && context.rejection_code == "UNAUTHORIZED_TRANSFER"
        {
            return Ok(Some(vec![ActionStep {
                step_id: "replan-wait-1".into(),
                depends_on: Vec::new(),
                action: Action::wait(1),
            }]));
        }
        if context.rejected_step_id == "force-replan"
            || context.rejected_step_id.starts_with("mock-replan-")
        {
            let attempt = context
                .rejected_step_id
                .strip_prefix("mock-replan-")
                .and_then(|value| value.parse::<u8>().ok())
                .map_or(1, |value| value.saturating_add(1));
            return Ok(Some(vec![ActionStep {
                step_id: format!("mock-replan-{attempt}"),
                depends_on: Vec::new(),
                action: Action::Move {
                    destination_id: "replan-target-does-not-exist".into(),
                },
            }]));
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionIntent {
    pub intent_id: String,
    pub steps: Vec<ActionStep>,
}

impl ActionIntent {
    // A typed ActionIntent may carry a bounded neutral-opportunity window for the
    // Mock study runner (D2 uses 36 opportunities).  Workflow plans remain
    // separately bounded by their own four-step contract.
    pub(crate) const MAX_STEPS: usize = 64;

    pub fn new(steps: Vec<ActionStep>) -> Result<Self> {
        let body = serde_json::to_vec(&steps).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        let digest = Sha256::digest(&body);
        let intent_id = format!("intent-{:x}", base16ct::HexDisplay(&digest))[..23].to_string();
        Self::with_id(intent_id, steps)
    }

    pub fn with_id(intent_id: impl Into<String>, steps: Vec<ActionStep>) -> Result<Self> {
        let intent = Self {
            intent_id: intent_id.into(),
            steps,
        };
        intent.validate()?;
        Ok(intent)
    }

    pub fn validate(&self) -> Result<()> {
        if !valid_id(&self.intent_id) || self.steps.is_empty() || self.steps.len() > Self::MAX_STEPS
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let mut ids = BTreeSet::new();
        for step in &self.steps {
            if !valid_id(&step.step_id)
                || !ids.insert(step.step_id.as_str())
                || step.depends_on.len() > Self::MAX_STEPS
                || !unique_valid_ids(&step.depends_on)
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            step.action.validate()?;
        }
        for step in &self.steps {
            if step
                .depends_on
                .iter()
                .any(|dependency| !ids.contains(dependency.as_str()))
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        let mut indegree: BTreeMap<&str, usize> = self
            .steps
            .iter()
            .map(|step| (step.step_id.as_str(), step.depends_on.len()))
            .collect();
        let mut ready: BTreeSet<&str> = indegree
            .iter()
            .filter_map(|(id, count)| (*count == 0).then_some(*id))
            .collect();
        let mut visited = 0usize;
        while let Some(id) = ready.pop_first() {
            visited += 1;
            for child in self
                .steps
                .iter()
                .filter(|step| step.depends_on.iter().any(|parent| parent == id))
            {
                let count = indegree
                    .get_mut(child.step_id.as_str())
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                *count = count.saturating_sub(1);
                if *count == 0 {
                    ready.insert(child.step_id.as_str());
                }
            }
        }
        if visited != self.steps.len() {
            return Err(Error::new("DEPENDENCY_CYCLE"));
        }
        Ok(())
    }

    pub fn topological_order(&self) -> Vec<String> {
        let mut remaining: BTreeSet<&str> = self
            .steps
            .iter()
            .map(|step| step.step_id.as_str())
            .collect();
        let mut order = Vec::with_capacity(self.steps.len());
        while !remaining.is_empty() {
            let next = self
                .steps
                .iter()
                .filter(|step| remaining.contains(step.step_id.as_str()))
                .filter(|step| {
                    step.depends_on
                        .iter()
                        .all(|dependency| !remaining.contains(dependency.as_str()))
                })
                .map(|step| step.step_id.as_str())
                .min()
                .expect("validated action DAG must have a ready step");
            remaining.remove(next);
            order.push(next.to_string());
        }
        order
    }

    pub(crate) fn step(&self, step_id: &str) -> Option<&ActionStep> {
        self.steps.iter().find(|step| step.step_id == step_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    pub text: String,
}

impl Statement {
    pub fn new(text: impl Into<String>) -> Result<Self> {
        let statement = Self { text: text.into() };
        if statement.text.is_empty() || statement.text.len() > MAX_TEXT_LEN {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(statement)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionStepResult {
    pub step_id: String,
    pub status: String,
    pub reason_code: Option<String>,
    pub event_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionResult {
    pub intent_id: String,
    pub workflow_status: String,
    pub last_reason_code: Option<String>,
    pub remaining_steps: Vec<String>,
    pub step_results: Vec<ActionStepResult>,
}

impl ActionResult {
    pub fn status(&self) -> &str {
        &self.workflow_status
    }

    pub fn reason_code(&self) -> Option<&str> {
        self.last_reason_code.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionWorkflowRecord {
    pub intent_id: String,
    pub owner_id: String,
    pub intent: ActionIntent,
    pub workflow_status: String,
    pub last_reason_code: Option<String>,
    pub step_results: BTreeMap<String, ActionStepResult>,
    pub pending_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_candidate_id: Option<String>,
    pub base_seq: u64,
    pub run_epoch: u64,
    pub writer_generation: u64,
    pub read_set: Vec<String>,
    pub impact_envelope: ImpactEnvelope,
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id.is_ascii()
        && !id.bytes().any(|b| b.is_ascii_control())
}

fn scoped_key(kind: &str, state: &WorldState, actor_id: &str, request_id: &str) -> String {
    let mut digest = Sha256::new();
    for value in [
        kind,
        state.world_identity.world_id.as_str(),
        state.world_identity.branch_id.as_str(),
        actor_id,
        request_id,
    ] {
        digest.update(value.as_bytes());
        digest.update([0]);
    }
    format!("{kind}-{:x}", base16ct::HexDisplay(&digest.finalize()))
}

fn action_scope(state: &WorldState, actor_id: &str, operation: &str) -> String {
    let protocol_prefix = if crate::supports_frontier(&state.versions.schema_version) {
        "wp3a3"
    } else {
        "wp3a2"
    };
    scoped_key(
        &format!("{protocol_prefix}-{operation}"),
        state,
        actor_id,
        "scope",
    )
}

pub(crate) fn workflow_key(state: &WorldState, actor_id: &str, intent_id: &str) -> String {
    let protocol_prefix = if crate::supports_frontier(&state.versions.schema_version) {
        "wp3a3"
    } else {
        "wp3a2"
    };
    scoped_key(
        &format!("{protocol_prefix}-workflow"),
        state,
        actor_id,
        intent_id,
    )
}

fn find_workflow_key(state: &WorldState, actor_id: &str, intent_id: &str) -> Option<String> {
    let scoped = workflow_key(state, actor_id, intent_id);
    if state
        .action_workflows
        .get(&scoped)
        .is_some_and(|workflow| workflow.owner_id == actor_id && workflow.intent_id == intent_id)
    {
        return Some(scoped);
    }
    if state
        .action_workflows
        .get(intent_id)
        .is_some_and(|workflow| workflow.owner_id == actor_id && workflow.intent_id == intent_id)
    {
        return Some(intent_id.to_string());
    }
    None
}

fn any_workflow_key(state: &WorldState, intent_id: &str) -> Option<String> {
    state
        .action_workflows
        .iter()
        .find(|(_, workflow)| workflow.intent_id == intent_id)
        .map(|(key, _)| key.clone())
}

fn unique_valid_ids(ids: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    ids.iter()
        .all(|id| valid_id(id) && seen.insert(id.as_str()))
}

impl ActionWorkflowRecord {
    pub(crate) fn result(&self) -> ActionResult {
        let mut results: Vec<_> = self.step_results.values().cloned().collect();
        results.sort_by(|left, right| left.step_id.cmp(&right.step_id));
        let completed: BTreeSet<&str> = self
            .step_results
            .iter()
            .filter_map(|(step_id, result)| {
                (result.status != "started").then_some(step_id.as_str())
            })
            .collect();
        let remaining_steps = self
            .intent
            .topological_order()
            .into_iter()
            .filter(|id| !completed.contains(id.as_str()))
            .collect();
        ActionResult {
            intent_id: self.intent_id.clone(),
            workflow_status: self.workflow_status.clone(),
            last_reason_code: self.last_reason_code.clone(),
            remaining_steps,
            step_results: results,
        }
    }
}

pub(crate) fn validate_workflow_state(state: &WorldState) -> Result<()> {
    if !crate::supports_workflows(&state.versions.schema_version)
        && !crate::supports_frontier(&state.versions.schema_version)
        && !state.action_workflows.is_empty()
    {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    for (id, workflow) in &state.action_workflows {
        if !valid_id(id)
            || (id != &workflow.intent_id
                && id != &workflow_key(state, &workflow.owner_id, &workflow.intent_id))
            || !state.principals.contains_key(&workflow.owner_id)
            || workflow.intent.intent_id != workflow.intent_id
            || workflow.intent.validate().is_err()
            || !matches!(
                workflow.workflow_status.as_str(),
                "partial"
                    | "accepted"
                    | "rejected"
                    | "unsupported"
                    | "needs_clarification"
                    | "interrupted"
            )
            || workflow.step_results.keys().any(|step_id| {
                workflow.intent.step(step_id).is_none()
                    || !matches!(
                        workflow.step_results[step_id].status.as_str(),
                        "started" | "accepted" | "rejected"
                    )
            })
            || workflow.pending_task_id.as_ref().is_some_and(|task_id| {
                !state.scheduled_tasks.get(task_id).is_some_and(|task| {
                    task.action_intent_id.as_deref() == Some(id.as_str())
                        && task.action_step_id.is_some()
                        && task.owner_id == workflow.owner_id
                })
            })
            || workflow
                .pending_candidate_id
                .as_ref()
                .is_some_and(|candidate_id| {
                    !crate::supports_frontier(&state.versions.schema_version)
                        || !state
                            .frontier_admissions
                            .get(candidate_id)
                            .is_some_and(|candidate| {
                                candidate.owner_id == workflow.owner_id
                                    && candidate.workflow_id.as_deref() == Some(id.as_str())
                                    && matches!(candidate.status.as_str(), "admitted" | "ready")
                            })
                })
            || workflow
                .step_results
                .values()
                .any(|result| result.status == "rejected")
                && workflow.pending_task_id.is_some()
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    for task in state.scheduled_tasks.values() {
        if let Some(intent_id) = &task.action_intent_id {
            if !crate::supports_workflows(&state.versions.schema_version)
                && !crate::supports_frontier(&state.versions.schema_version)
                || task.action_step_id.is_none()
                || !state
                    .action_workflows
                    .get(intent_id)
                    .is_some_and(|workflow| {
                        workflow.owner_id == task.owner_id
                            && workflow.pending_task_id.as_deref() == Some(task.task_id.as_str())
                    })
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        } else if task.action_step_id.is_some() {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    Ok(())
}

fn actor<'a>(state: &'a WorldState, actor_id: &str) -> Result<&'a ActorRecord> {
    state
        .physical_state
        .actors
        .get(actor_id)
        .ok_or_else(|| Error::new("UNAUTHORIZED"))
}

fn action_envelope(
    state: &WorldState,
    actor_id: &str,
    action: &Action,
) -> Result<(Vec<String>, ImpactEnvelope)> {
    let location = actor(state, actor_id)?.location_id.clone();
    let mut entity_ids = vec![actor_id.to_string()];
    let mut resource_ids = Vec::new();
    let mut location_ids = vec![location.clone()];
    let mut recipient_ids = Vec::new();
    let earliest = match action {
        Action::Move { destination_id } => {
            location_ids.push(destination_id.clone());
            state
                .sim_time_ms
                .checked_add(60_000)
                .ok_or_else(|| Error::new("OVERFLOW"))?
        }
        Action::Transfer {
            item_id,
            to_actor_id,
        } => {
            resource_ids.push(item_id.clone());
            entity_ids.push(to_actor_id.clone());
            state.sim_time_ms
        }
        Action::Communicate {
            recipient_ids: ids, ..
        } => {
            recipient_ids.extend(ids.clone());
            entity_ids.extend(ids.clone());
            state.sim_time_ms
        }
        Action::Wait { duration_ms } => state
            .sim_time_ms
            .checked_add(*duration_ms)
            .ok_or_else(|| Error::new("OVERFLOW"))?,
        Action::Interact { target_id, .. } => {
            resource_ids.push(target_id.clone());
            state.sim_time_ms
        }
        Action::Clarify { .. } | Action::Unknown => state.sim_time_ms,
    };
    let mut read_set = Vec::new();
    read_set.extend(entity_ids.iter().map(|id| format!("entity:{id}")));
    read_set.extend(resource_ids.iter().map(|id| format!("resource:{id}")));
    read_set.extend(location_ids.iter().map(|id| format!("location:{id}")));
    read_set.extend(recipient_ids.iter().map(|id| format!("recipient:{id}")));
    read_set.sort();
    read_set.dedup();
    Ok((
        read_set,
        ImpactEnvelope {
            global_unknown: false,
            entity_ids,
            resource_ids,
            location_ids,
            recipient_ids,
            earliest_effect_time_ms: earliest,
        },
    ))
}

fn action_requires_admission(action: &Action) -> bool {
    matches!(action, Action::Transfer { .. } | Action::Interact { .. })
}

fn action_read_snapshot(
    state: &WorldState,
    actor_id: &str,
    action: &Action,
    read_set: &mut Vec<String>,
) -> Result<AdmissionReadSnapshot> {
    if let Action::Transfer {
        item_id,
        to_actor_id,
    } = action
    {
        read_set.extend([
            format!("item:{item_id}.owner_id"),
            format!("item:{item_id}.quantity"),
            format!("actor:{actor_id}.location_id"),
            format!("actor:{to_actor_id}.location_id"),
        ]);
    }
    read_set.sort();
    read_set.dedup();
    let mut values = BTreeMap::new();
    for key in read_set.iter() {
        let value = if let Some(actor_id) = key
            .strip_prefix("actor:")
            .and_then(|value| value.strip_suffix(".location_id"))
        {
            state
                .physical_state
                .actors
                .get(actor_id)
                .map(|actor| actor.location_id.clone())
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        } else if let Some(item_id) = key
            .strip_prefix("item:")
            .and_then(|value| value.strip_suffix(".owner_id"))
        {
            state
                .physical_state
                .items
                .get(item_id)
                .map(|item| item.owner_id.clone())
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        } else if let Some(item_id) = key
            .strip_prefix("item:")
            .and_then(|value| value.strip_suffix(".quantity"))
        {
            state
                .physical_state
                .items
                .get(item_id)
                .map(|item| item.quantity.to_string())
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        } else if let Some(actor_id) = key.strip_prefix("entity:") {
            state
                .physical_state
                .actors
                .get(actor_id)
                .map(|actor| actor.location_id.clone())
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        } else if let Some(item_id) = key.strip_prefix("resource:") {
            state
                .physical_state
                .items
                .get(item_id)
                .map(|item| item.owner_id.clone())
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        } else if let Some(location_id) = key.strip_prefix("location:") {
            state
                .physical_state
                .locations
                .contains_key(location_id)
                .to_string()
        } else if let Some(actor_id) = key.strip_prefix("recipient:") {
            state
                .physical_state
                .actors
                .get(actor_id)
                .map(|actor| actor.location_id.clone())
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        } else {
            return Err(Error::new("INCOMPLETE_READ_SET"));
        };
        values.insert(key.clone(), value);
    }
    Ok(AdmissionReadSnapshot { values })
}

#[allow(clippy::too_many_arguments)]
fn register_action_candidate(
    state: &mut WorldState,
    workflow_id: &str,
    workflow: &mut ActionWorkflowRecord,
    step: &ActionStep,
    actor_id: &str,
    run_epoch: u64,
    writer_generation: u64,
    event_id: &str,
) -> Result<StepOutcome> {
    let (mut read_set, impact) = action_envelope(state, actor_id, &step.action)?;
    let read_snapshot = action_read_snapshot(state, actor_id, &step.action, &mut read_set)?;
    let candidate_id = format!(
        "a3-action-{}",
        &hash_value(&json!({
            "actor_id": actor_id,
            "intent_id": workflow.intent_id,
            "step_id": step.step_id,
            "action": step.action,
        }))?[..32]
    );
    let write_keys = impact
        .resource_ids
        .iter()
        .map(|id| format!("item:{id}"))
        .chain(impact.entity_ids.iter().map(|id| format!("actor:{id}")))
        .collect();
    runtime::admit_candidate(
        state,
        FrontierAdmissionRecord {
            candidate_id: candidate_id.clone(),
            owner_id: actor_id.to_string(),
            origin: AdmissionOrigin::ActionStep,
            effect_time_ms: impact.earliest_effect_time_ms,
            causal_layer: 2,
            read_keys: read_set.clone(),
            write_keys,
            impact_envelope: impact.clone(),
            read_snapshot,
            task_id: None,
            workflow_id: Some(workflow_id.to_string()),
            action_step_id: Some(step.step_id.clone()),
            admitted_run_epoch: run_epoch,
            admitted_writer_generation: writer_generation,
            status: "admitted".into(),
            effect: None,
            result_reason: None,
            settled_event_id: None,
            frontier_id: None,
        },
    )?;
    workflow.read_set = read_set;
    workflow.impact_envelope = impact;
    workflow.pending_candidate_id = Some(candidate_id);
    record_step(workflow, &step.step_id, "started", None, event_id);
    workflow.workflow_status = "partial".into();
    Ok(StepOutcome::Pending)
}

fn register_deferred_candidate(
    state: &mut WorldState,
    workflow_id: &str,
    workflow: &mut ActionWorkflowRecord,
    step: &ActionStep,
    task_id: &str,
    actor_id: &str,
    event_id: &str,
) -> Result<()> {
    let task = state
        .scheduled_tasks
        .get(task_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let mut read_set = task.read_set.clone();
    read_set.sort();
    read_set.dedup();
    let read_snapshot = crate::runtime::capture_snapshot(state, &read_set)?;
    let candidate_id = format!(
        "a3-deferred-{}",
        &runtime::hash_value(&json!({
            "actor_id": actor_id,
            "workflow_id": workflow_id,
            "task_id": task_id,
            "step_id": step.step_id,
        }))?[..32]
    );
    let write_keys = task.may_write_set.clone();
    runtime::admit_candidate(
        state,
        FrontierAdmissionRecord {
            candidate_id: candidate_id.clone(),
            owner_id: actor_id.into(),
            origin: AdmissionOrigin::DeferredCompletion,
            effect_time_ms: task.earliest_effect_time_ms,
            causal_layer: 2,
            read_keys: read_set,
            write_keys,
            impact_envelope: task.impact_envelope.clone(),
            read_snapshot,
            task_id: Some(task_id.into()),
            workflow_id: Some(workflow_id.into()),
            action_step_id: Some(step.step_id.clone()),
            frontier_id: None,
            admitted_run_epoch: workflow.run_epoch,
            admitted_writer_generation: workflow.writer_generation,
            status: "admitted".into(),
            effect: None,
            result_reason: None,
            settled_event_id: None,
        },
    )?;
    workflow.pending_candidate_id = Some(candidate_id);
    workflow.last_reason_code = None;
    let _ = event_id;
    Ok(())
}

pub(crate) fn validate_action_at_state(
    state: &WorldState,
    actor_id: &str,
    action: &Action,
) -> Result<()> {
    action.validate()?;
    let source = actor(state, actor_id)?.location_id.as_str();
    match action {
        Action::Move { destination_id } => {
            let location = state
                .physical_state
                .locations
                .get(source)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            if !location.adjacent.iter().any(|id| id == destination_id)
                || state
                    .inflight_actions
                    .values()
                    .any(|item| item.owner_id == actor_id)
                || state.physical_state.archive_door_locked
                    && (source == "archive" || destination_id == "archive")
            {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
        }
        Action::Transfer {
            item_id,
            to_actor_id,
        } => {
            if state
                .inflight_actions
                .values()
                .any(|item| item.owner_id == actor_id)
            {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
            let recipient = state
                .physical_state
                .actors
                .get(to_actor_id)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            if recipient.location_id != source {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
            let item = state
                .physical_state
                .items
                .get(item_id)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            let can_pick_up = item.owner_id == source && to_actor_id == actor_id;
            let can_deliver = item.owner_id == actor_id;
            if !can_pick_up && !can_deliver {
                return Err(Error::new("RESOURCE_CONFLICT"));
            }
        }
        Action::Communicate { recipient_ids, .. } => {
            if state
                .inflight_actions
                .values()
                .any(|item| item.owner_id == actor_id)
            {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
            for recipient_id in recipient_ids {
                if recipient_id == actor_id
                    || !state
                        .physical_state
                        .actors
                        .get(recipient_id)
                        .is_some_and(|recipient| recipient.location_id == source)
                {
                    return Err(Error::new("PRECONDITION_FAILED"));
                }
            }
        }
        Action::Wait { .. } => {}
        Action::Interact {
            target_id,
            affordance_id,
            arguments,
        } => {
            if state
                .inflight_actions
                .values()
                .any(|item| item.owner_id == actor_id)
            {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
            if affordance_id != "inspect_letter"
                || target_id != "letter-sealed"
                || !arguments.is_empty()
            {
                return Err(Error::new("UNSUPPORTED_ACTION"));
            }
            if state
                .physical_state
                .items
                .get(target_id)
                .is_none_or(|item| item.owner_id != actor_id)
            {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
        }
        Action::Clarify { .. } => return Err(Error::new("NEEDS_CLARIFICATION")),
        Action::Unknown => return Err(Error::new("UNSUPPORTED_ACTION")),
    }
    Ok(())
}

pub(crate) fn validate_deferred_move(
    state: &WorldState,
    actor_id: &str,
    action: &InflightActionRecord,
) -> Result<()> {
    let source = actor(state, actor_id)?.location_id.as_str();
    if source != action.source_location_id
        || !state
            .physical_state
            .locations
            .get(&action.source_location_id)
            .is_some_and(|location| {
                location
                    .adjacent
                    .iter()
                    .any(|id| id == &action.destination_id)
            })
        || state.physical_state.archive_door_locked
            && (source == "archive" || action.destination_id == "archive")
    {
        return Err(Error::new("PRECONDITION_FAILED"));
    }
    Ok(())
}

fn next_ready_step(workflow: &ActionWorkflowRecord) -> Option<&ActionStep> {
    workflow
        .intent
        .topological_order()
        .into_iter()
        .filter_map(|id| workflow.intent.step(&id))
        .find(|step| {
            !workflow.step_results.contains_key(&step.step_id)
                && step.depends_on.iter().all(|dependency| {
                    workflow
                        .step_results
                        .get(dependency)
                        .is_some_and(|result| result.status == "accepted")
                })
        })
}

fn refresh_workflow_status(workflow: &mut ActionWorkflowRecord) {
    let has_rejected = workflow
        .step_results
        .values()
        .any(|result| result.status == "rejected");
    let has_accepted_prefix = workflow
        .step_results
        .values()
        .any(|result| result.status == "accepted");
    if has_rejected {
        if workflow.last_reason_code.as_deref() == Some("UNSUPPORTED_ACTION") {
            workflow.workflow_status = "unsupported".into();
        } else if workflow.last_reason_code.as_deref() == Some("NEEDS_CLARIFICATION") {
            workflow.workflow_status = "needs_clarification".into();
        } else if has_accepted_prefix {
            workflow.workflow_status = "partial".into();
        } else {
            workflow.workflow_status = "rejected".into();
        }
    } else if workflow.step_results.len() == workflow.intent.steps.len()
        && workflow
            .step_results
            .values()
            .all(|result| result.status == "accepted")
    {
        workflow.workflow_status = "accepted".into();
    } else {
        workflow.workflow_status = "partial".into();
    }
}

fn workflow_is_terminal(workflow: &ActionWorkflowRecord) -> bool {
    matches!(
        workflow.workflow_status.as_str(),
        "accepted" | "rejected" | "unsupported" | "needs_clarification" | "interrupted"
    ) || workflow
        .step_results
        .values()
        .any(|result| result.status == "rejected")
}

fn record_step(
    workflow: &mut ActionWorkflowRecord,
    step_id: &str,
    status: &str,
    reason_code: Option<&str>,
    event_id: &str,
) {
    workflow.step_results.insert(
        step_id.to_string(),
        ActionStepResult {
            step_id: step_id.to_string(),
            status: status.to_string(),
            reason_code: reason_code.map(str::to_string),
            event_id: Some(event_id.to_string()),
        },
    );
    workflow.last_reason_code = reason_code.map(str::to_string);
    refresh_workflow_status(workflow);
}

fn task_id_for(intent_id: &str, step_id: &str, seq: u64) -> String {
    format!("action-{seq}-{intent_id}-{step_id}")
}

fn schedule_deferred_step(
    state: &mut WorldState,
    workflow: &mut ActionWorkflowRecord,
    step: &ActionStep,
    actor_id: &str,
    seq: u64,
    event_id: &str,
) -> Result<StepOutcome> {
    let (read_set, impact) = action_envelope(state, actor_id, &step.action)?;
    if let Err(error) = validate_action_at_state(state, actor_id, &step.action) {
        record_step(
            workflow,
            &step.step_id,
            "rejected",
            Some(error.code()),
            event_id,
        );
        return Ok(StepOutcome::Rejected);
    }
    let due = impact.earliest_effect_time_ms;
    let task_id = task_id_for(&workflow.intent_id, &step.step_id, seq);
    if state.scheduled_tasks.contains_key(&task_id) {
        return Err(Error::new("IDEMPOTENCY_MISMATCH"));
    }
    state.scheduled_tasks.insert(
        task_id.clone(),
        TaskRecord {
            task_id: task_id.clone(),
            planned_mind_job_id: None,
            owner_id: actor_id.to_string(),
            goal_id: None,
            task_kind: match step.action {
                Action::Move { .. } => "move",
                Action::Wait { .. } => "action_wait",
                _ => return Err(Error::new("CORRUPT_STATE")),
            }
            .into(),
            status: "pending".into(),
            due_sim_time_ms: due,
            earliest_effect_time_ms: due,
            decision_barrier_time_ms: None,
            read_set,
            may_write_set: impact
                .entity_ids
                .iter()
                .map(|id| format!("entity:{id}"))
                .chain(
                    impact
                        .resource_ids
                        .iter()
                        .map(|id| format!("resource:{id}")),
                )
                .collect(),
            dependency_ids: Vec::new(),
            visibility_routes: Vec::new(),
            impact_envelope: impact.clone(),
            remaining_duration_ms: due.saturating_sub(state.sim_time_ms),
            scheduler_version: state.versions.scheduler_version.clone(),
            tie_break_policy_version: state.versions.tie_break_policy_version.clone(),
            eligibility_counters: 0,
            mock_effect: None,
            action_intent_id: Some(workflow_key(state, actor_id, &workflow.intent_id)),
            action_step_id: Some(step.step_id.clone()),
        },
    );
    if matches!(step.action, Action::Move { .. }) {
        let Action::Move { destination_id } = &step.action else {
            return Err(Error::new("CORRUPT_STATE"));
        };
        let source = actor(state, actor_id)?.location_id.clone();
        state.inflight_actions.insert(
            task_id.clone(),
            InflightActionRecord {
                action_id: task_id.clone(),
                owner_id: actor_id.to_string(),
                task_id: task_id.clone(),
                action_kind: "move".into(),
                destination_id: destination_id.clone(),
                source_location_id: source,
                start_event_id: event_id.to_string(),
                task_start_sim_time_ms: state.sim_time_ms,
            },
        );
    }
    workflow.read_set = state.scheduled_tasks[&task_id].read_set.clone();
    workflow.impact_envelope = state.scheduled_tasks[&task_id].impact_envelope.clone();
    workflow.pending_task_id = Some(task_id);
    if crate::supports_frontier(&state.versions.schema_version)
        && matches!(step.action, Action::Move { .. })
    {
        let task_id = workflow
            .pending_task_id
            .as_deref()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
            .to_string();
        register_deferred_candidate(
            state,
            &workflow_key(state, actor_id, &workflow.intent_id),
            workflow,
            step,
            &task_id,
            actor_id,
            event_id,
        )?;
    }
    record_step(workflow, &step.step_id, "started", None, event_id);
    workflow.workflow_status = "partial".into();
    Ok(StepOutcome::Scheduled)
}

fn apply_immediate_step(
    state: &mut WorldState,
    workflow: &mut ActionWorkflowRecord,
    step: &ActionStep,
    actor_id: &str,
    event_id: &str,
    seq: u64,
) -> Result<StepOutcome> {
    let (read_set, impact) = action_envelope(state, actor_id, &step.action)?;
    workflow.read_set = read_set;
    workflow.impact_envelope = impact;
    if !crate::scheduler::direct_action_allowed(state, actor_id, &workflow.impact_envelope) {
        record_step(
            workflow,
            &step.step_id,
            "rejected",
            Some("EARLIER_TASK_PENDING"),
            event_id,
        );
        return Ok(StepOutcome::Rejected);
    }
    if let Err(error) = validate_action_at_state(state, actor_id, &step.action) {
        record_step(
            workflow,
            &step.step_id,
            "rejected",
            Some(error.code()),
            event_id,
        );
        return Ok(StepOutcome::Rejected);
    }
    match &step.action {
        Action::Transfer {
            item_id,
            to_actor_id,
        } => {
            state
                .physical_state
                .items
                .get_mut(item_id)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = to_actor_id.clone();
        }
        Action::Communicate {
            recipient_ids,
            channel,
            speech_text,
        } => {
            for recipient_id in recipient_ids {
                let receipt_id = format!("receipt-{event_id}-{recipient_id}");
                state.perception_receipts.insert(
                    receipt_id.clone(),
                    crate::domain::ReceiptRecord {
                        receipt_id,
                        observer_id: recipient_id.clone(),
                        perceived_sim_time_ms: state.sim_time_ms,
                        channel: channel.clone(),
                        payload: speech_text.clone(),
                        source_event_ref: event_id.to_string(),
                    },
                );
            }
        }
        Action::Interact { target_id, .. } => {
            let fact_id = format!("action-fact-{seq}");
            state.world_facts.insert(
                fact_id.clone(),
                FactRecord {
                    fact_id,
                    text: format!("inspected:{target_id}"),
                    source_event: event_id.to_string(),
                },
            );
        }
        Action::Move { .. } | Action::Wait { .. } | Action::Clarify { .. } | Action::Unknown => {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    record_step(workflow, &step.step_id, "accepted", None, event_id);
    Ok(StepOutcome::Accepted)
}

fn execute_next_step(
    state: &mut WorldState,
    workflow_id: &str,
    actor_id: &str,
    seq: u64,
    event_id: &str,
) -> Result<StepOutcome> {
    let step = {
        let workflow = state
            .action_workflows
            .get(workflow_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        next_ready_step(workflow).cloned()
    };
    let Some(step) = step else {
        if let Some(workflow) = state.action_workflows.get_mut(workflow_id) {
            refresh_workflow_status(workflow);
        }
        return Ok(StepOutcome::Noop);
    };
    if matches!(step.action, Action::Move { .. } | Action::Wait { .. }) {
        let mut workflow = state
            .action_workflows
            .remove(workflow_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let result = schedule_deferred_step(state, &mut workflow, &step, actor_id, seq, event_id);
        state
            .action_workflows
            .insert(workflow_id.to_string(), workflow);
        result
    } else {
        let mut workflow = state
            .action_workflows
            .remove(workflow_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let result = if crate::supports_frontier(&state.versions.schema_version)
            && action_requires_admission(&step.action)
        {
            let run_epoch = workflow.run_epoch;
            let writer_generation = workflow.writer_generation;
            register_action_candidate(
                state,
                workflow_id,
                &mut workflow,
                &step,
                actor_id,
                run_epoch,
                writer_generation,
                event_id,
            )
        } else {
            apply_immediate_step(state, &mut workflow, &step, actor_id, event_id, seq)
        };
        state
            .action_workflows
            .insert(workflow_id.to_string(), workflow);
        result
    }
}

fn parent_ids(conn: &rusqlite::Connection, state: &WorldState) -> Result<Vec<String>> {
    Ok(storage::read_events(conn)?
        .last()
        .map(|event| vec![event.event_id.clone()])
        .unwrap_or_else(|| vec![state.world_identity.genesis_event_id.clone()]))
}

fn require_action_workflows(state: &WorldState) -> Result<()> {
    if crate::supports_workflows(&state.versions.schema_version)
        || crate::supports_frontier(&state.versions.schema_version)
    {
        Ok(())
    } else {
        Err(Error::new("UNSUPPORTED_VERSION"))
    }
}

fn result_for(state: &WorldState, intent_id: &str) -> Result<ActionResult> {
    state
        .action_workflows
        .get(intent_id)
        .map(ActionWorkflowRecord::result)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))
}

fn transient_result(intent_id: &str, status: &str, reason: &str) -> ActionResult {
    ActionResult {
        intent_id: intent_id.into(),
        workflow_status: status.into(),
        last_reason_code: Some(reason.into()),
        remaining_steps: Vec::new(),
        step_results: Vec::new(),
    }
}

pub(crate) fn complete_deferred_task(
    state: &mut WorldState,
    task: &TaskRecord,
    event_id: &str,
) -> Result<()> {
    let intent_id = task
        .action_intent_id
        .as_deref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let step_id = task
        .action_step_id
        .as_deref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let workflow = state
        .action_workflows
        .get_mut(intent_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if workflow.pending_task_id.as_deref() != Some(task.task_id.as_str()) {
        return Err(Error::new("CORRUPT_STATE"));
    }
    workflow.pending_task_id = None;
    record_step(workflow, step_id, "accepted", None, event_id);
    Ok(())
}

pub(crate) fn reject_deferred_task(
    state: &mut WorldState,
    task: &TaskRecord,
    reason_code: &str,
    event_id: &str,
) -> Result<()> {
    let workflow_id = task
        .action_intent_id
        .as_deref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let step_id = task
        .action_step_id
        .as_deref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let workflow = state
        .action_workflows
        .get_mut(workflow_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if workflow.pending_task_id.as_deref() != Some(task.task_id.as_str()) {
        return Err(Error::new("CORRUPT_STATE"));
    }
    workflow.pending_task_id = None;
    record_step(workflow, step_id, "rejected", Some(reason_code), event_id);
    state.scheduled_tasks.remove(&task.task_id);
    state.inflight_actions.remove(&task.task_id);
    Ok(())
}

pub(crate) fn settle_action_candidate(
    state: &mut WorldState,
    candidate_id: &str,
    accepted: bool,
    reason_code: Option<&str>,
    event_id: &str,
    seq: u64,
) -> Result<&'static str> {
    let candidate = state
        .frontier_admissions
        .get(candidate_id)
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let workflow_id = candidate
        .workflow_id
        .as_deref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let step_id = candidate
        .action_step_id
        .as_deref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let action = state
        .action_workflows
        .get(workflow_id)
        .and_then(|workflow| {
            workflow
                .intent
                .steps
                .iter()
                .find(|step| step.step_id == step_id)
                .map(|step| step.action.clone())
        })
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if accepted {
        match &action {
            Action::Transfer {
                item_id,
                to_actor_id,
            } => {
                state
                    .physical_state
                    .items
                    .get_mut(item_id)
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                    .owner_id = to_actor_id.clone();
            }
            Action::Interact { target_id, .. } => {
                let fact_id = format!("action-fact-{seq}");
                state.world_facts.insert(
                    fact_id.clone(),
                    FactRecord {
                        fact_id,
                        text: format!("inspected:{target_id}"),
                        source_event: event_id.to_string(),
                    },
                );
            }
            Action::Move { .. } => {
                let task_id = candidate
                    .task_id
                    .as_deref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let task = state
                    .scheduled_tasks
                    .get(task_id)
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let inflight = state
                    .inflight_actions
                    .get(task_id)
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                runtime::apply_move_completion(state, &task, &inflight)?;
            }
            _ => return Err(Error::new("CORRUPT_STATE")),
        }
    } else if let Some(task_id) = candidate.task_id.as_deref() {
        state.scheduled_tasks.remove(task_id);
        state.inflight_actions.remove(task_id);
    }
    let workflow = state
        .action_workflows
        .get_mut(workflow_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if workflow.pending_candidate_id.as_deref() != Some(candidate_id) {
        return Err(Error::new("CORRUPT_STATE"));
    }
    workflow.pending_candidate_id = None;
    if candidate.task_id.as_deref() == workflow.pending_task_id.as_deref() {
        workflow.pending_task_id = None;
    }
    record_step(
        workflow,
        step_id,
        if accepted { "accepted" } else { "rejected" },
        reason_code,
        event_id,
    );
    let admission = state
        .frontier_admissions
        .get_mut(candidate_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    admission.status = "settled".into();
    admission.effect = None;
    admission.result_reason = reason_code.map(str::to_string);
    admission.settled_event_id = Some(event_id.to_string());
    Ok(if accepted {
        "ActionStepAccepted"
    } else {
        "ActionStepRejected"
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_deferred_tick(
    conn: &rusqlite::Connection,
    control: &mut crate::domain::ControlState,
    state: WorldState,
    task: &TaskRecord,
    parents: Vec<String>,
    fault: Option<crate::FaultPoint>,
    rng_outcomes: Vec<String>,
) -> Result<crate::Ack> {
    let seq = control
        .head_seq
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let digest = hash_value(&json!({"task_id": task.task_id, "action": "deferred"}))?;
    let mut state = state;
    remember(
        &mut state,
        "scheduler:action",
        &task.task_id,
        digest,
        &task.owner_id,
        "ActionStepAccepted",
        seq,
        Some(task.task_id.clone()),
    );
    notice(&mut state, seq, &task.owner_id);
    let mut ack = runtime::persist_event_with_rng(
        conn,
        control,
        state,
        &task.owner_id,
        "ActionStepAccepted",
        parents,
        fault,
        rng_outcomes,
    )?;
    ack.task_id = Some(task.task_id.clone());
    Ok(ack)
}

impl Runtime {
    pub fn submit_statement(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        statement: Statement,
    ) -> Result<ActionResult> {
        let actor_id = actor_of(auth)?;
        let tx = self.begin_write()?;
        let (state, control) = load_checked(&tx)?;
        require_action_workflows(&state)?;
        check_binding(&control, binding)?;
        if statement.text.is_empty() || statement.text.len() > MAX_TEXT_LEN {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ActionResult {
            intent_id: format!("statement-{actor_id}"),
            workflow_status: "rejected".into(),
            last_reason_code: Some("STATEMENT_NO_EFFECT".into()),
            remaining_steps: Vec::new(),
            step_results: Vec::new(),
        })
    }

    pub fn submit_action(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        intent: ActionIntent,
    ) -> Result<ActionResult> {
        intent.validate()?;
        let actor_id = actor_of(auth)?;
        let digest = hash_value(&intent)?;
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        require_action_workflows(&state)?;
        check_binding(&control, binding)?;
        let scope = action_scope(&state, &actor_id, "ActionIntent");
        let legacy_scope = "world-r1-baseline:branch-baseline:ActionIntent";
        if let Some(ack) = lookup(&state, &scope, &intent.intent_id, &digest)? {
            let key = find_workflow_key(&state, &actor_id, &intent.intent_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let result = result_for(&state, &key)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            let _ = ack;
            return Ok(result);
        }
        if find_workflow_key(&state, &actor_id, &intent.intent_id).is_some() {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        if lookup(&state, legacy_scope, &intent.intent_id, &digest)?.is_some()
            && any_workflow_key(&state, &intent.intent_id)
                .is_some_and(|key| state.action_workflows[&key].owner_id == actor_id)
        {
            let key = find_workflow_key(&state, &actor_id, &intent.intent_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let result = result_for(&state, &key)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(result);
        }
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let event_id = format!("event-{seq}");
        let intent_id = intent.intent_id.clone();
        let workflow_id = workflow_key(&state, &actor_id, &intent_id);
        let (read_set, impact) = action_envelope(
            &state,
            &actor_id,
            &intent
                .steps
                .first()
                .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
                .action,
        )?;
        state.action_workflows.insert(
            workflow_id.clone(),
            ActionWorkflowRecord {
                intent_id: intent.intent_id.clone(),
                owner_id: actor_id.clone(),
                intent,
                workflow_status: "partial".into(),
                last_reason_code: None,
                step_results: BTreeMap::new(),
                pending_task_id: None,
                pending_candidate_id: None,
                base_seq: control.head_seq,
                run_epoch: control.run_epoch,
                writer_generation: control.writer_generation,
                read_set,
                impact_envelope: impact,
            },
        );
        let first_step = state
            .action_workflows
            .get(&workflow_id)
            .and_then(next_ready_step)
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let outcome = if crate::supports_frontier(&state.versions.schema_version)
            && action_requires_admission(&first_step.action)
        {
            let mut workflow = state
                .action_workflows
                .remove(&workflow_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let result = register_action_candidate(
                &mut state,
                &workflow_id,
                &mut workflow,
                &first_step,
                &actor_id,
                control.run_epoch,
                control.writer_generation,
                &event_id,
            );
            state.action_workflows.insert(workflow_id.clone(), workflow);
            result?
        } else {
            execute_next_step(&mut state, &workflow_id, &actor_id, seq, &event_id)?
        };
        let pending_task = state.action_workflows[&workflow_id].pending_task_id.clone();
        let result = result_for(&state, &workflow_id)?;
        let kind = outcome.event_kind();
        remember(
            &mut state,
            &scope,
            &intent_id,
            digest,
            &actor_id,
            kind,
            seq,
            pending_task,
        );
        notice(&mut state, seq, &actor_id);
        let parents = parent_ids(&tx, &storage::read_world_state(&tx)?)?;
        let ack = persist_event(&tx, &mut control, state, &actor_id, kind, parents, fault)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        let _ = ack;
        Ok(result)
    }

    pub fn continue_action(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        intent_id: &str,
    ) -> Result<ActionResult> {
        if !valid_id(intent_id) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let actor_id = actor_of(auth)?;
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        require_action_workflows(&state)?;
        check_binding(&control, binding)?;
        let workflow_id = find_workflow_key(&state, &actor_id, intent_id).or_else(|| {
            any_workflow_key(&state, intent_id).and_then(|key| {
                state.action_workflows[&key]
                    .owner_id
                    .ne(&actor_id)
                    .then_some(key)
            })
        });
        let Some(workflow_id) = workflow_id else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        let workflow = state
            .action_workflows
            .get(&workflow_id)
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if workflow.owner_id != actor_id {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if workflow_is_terminal(&workflow) {
            let result = workflow.result();
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(result);
        }
        if crate::supports_frontier(&state.versions.schema_version)
            && workflow.pending_candidate_id.is_some()
        {
            let result = workflow.result();
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(result);
        }
        let phase = if let Some(task_id) = workflow.pending_task_id.as_deref() {
            format!("complete:{task_id}")
        } else {
            let step_id = next_ready_step(&workflow)
                .map(|step| step.step_id.as_str())
                .ok_or_else(|| Error::new("PRECONDITION_FAILED"))?;
            format!("start:{step_id}")
        };
        let command_key = format!("{intent_id}:continue:{phase}");
        let command_digest = hash_value(&json!({"intent_id": intent_id, "phase": phase}))?;
        let scope = action_scope(&state, &actor_id, "ActionContinue");
        if let Some(_ack) = lookup(&state, &scope, &command_key, &command_digest)? {
            let result = workflow.result();
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(result);
        }
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let event_id = format!("event-{seq}");
        let outcome;
        if let Some(task_id) = workflow.pending_task_id.clone() {
            let task = state
                .scheduled_tasks
                .get(&task_id)
                .cloned()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if !crate::scheduler::direct_completion_allowed(&state, &task) {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                return Ok(transient_result(
                    intent_id,
                    "partial",
                    "PRECONDITION_FAILED",
                ));
            }
            if task.task_kind == "move" {
                let action = state
                    .inflight_actions
                    .get(&task_id)
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if let Err(error) = validate_deferred_move(&state, &actor_id, &action) {
                    reject_deferred_task(&mut state, &task, error.code(), &event_id)?;
                    outcome = StepOutcome::Rejected;
                } else {
                    runtime::apply_move_completion(&mut state, &task, &action)?;
                    outcome = StepOutcome::Accepted;
                }
            } else if task.task_kind == "action_wait" {
                let old_time = state.sim_time_ms;
                state.sim_time_ms = task.due_sim_time_ms;
                for pending in state.scheduled_tasks.values_mut() {
                    pending.remaining_duration_ms =
                        pending.due_sim_time_ms.saturating_sub(state.sim_time_ms);
                }
                state.rng_state.zero_time_steps = if old_time == state.sim_time_ms {
                    state.rng_state.zero_time_steps.saturating_add(1)
                } else {
                    0
                };
                state.scheduled_tasks.remove(&task_id);
                outcome = StepOutcome::Accepted;
            } else {
                return Err(Error::new("CORRUPT_STATE"));
            }
            if outcome != StepOutcome::Rejected {
                let workflow = state
                    .action_workflows
                    .get_mut(&workflow_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                workflow.pending_task_id = None;
                let step_id = task
                    .action_step_id
                    .as_deref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .to_string();
                record_step(workflow, &step_id, "accepted", None, &event_id);
            }
        } else {
            outcome = execute_next_step(&mut state, &workflow_id, &actor_id, seq, &event_id)?;
        }
        let pending_task = state.action_workflows[&workflow_id].pending_task_id.clone();
        let result = result_for(&state, &workflow_id)?;
        let event_kind = outcome.event_kind();
        remember(
            &mut state,
            &scope,
            &command_key,
            command_digest,
            &actor_id,
            event_kind,
            seq,
            pending_task,
        );
        notice(&mut state, seq, &actor_id);
        let parents = parent_ids(&tx, &storage::read_world_state(&tx)?)?;
        let ack = persist_event(
            &tx,
            &mut control,
            state,
            &actor_id,
            event_kind,
            parents,
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        let _ = ack;
        Ok(result)
    }

    pub fn interrupt_action(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        intent_id: &str,
    ) -> Result<ActionResult> {
        if !valid_id(intent_id) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let actor_id = actor_of(auth)?;
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        require_action_workflows(&state)?;
        check_binding(&control, binding)?;
        let workflow_id = find_workflow_key(&state, &actor_id, intent_id).or_else(|| {
            any_workflow_key(&state, intent_id).and_then(|key| {
                state.action_workflows[&key]
                    .owner_id
                    .ne(&actor_id)
                    .then_some(key)
            })
        });
        let Some(workflow_id) = workflow_id else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        let workflow = state
            .action_workflows
            .get(&workflow_id)
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if workflow.owner_id != actor_id {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if workflow_is_terminal(&workflow) {
            let result = workflow.result();
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(result);
        }
        let scope = action_scope(&state, &actor_id, "ActionInterrupt");
        let command_digest = hash_value(&json!({
            "intent_id": intent_id,
            "command": "interrupt"
        }))?;
        if lookup(&state, &scope, intent_id, &command_digest)?.is_some() {
            let result = result_for(&state, &workflow_id)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(result);
        }
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let pending_candidate_id = workflow.pending_candidate_id.clone();
        if let Some(task_id) = workflow.pending_task_id.as_deref() {
            state.scheduled_tasks.remove(task_id);
            state.inflight_actions.remove(task_id);
        }
        if crate::supports_frontier(&state.versions.schema_version)
            && let Some(candidate_id) = pending_candidate_id.as_deref()
            && let Some(candidate) = state.frontier_admissions.get_mut(candidate_id)
        {
            candidate.status = "cancelled".into();
            candidate.result_reason = Some("USER_INTERRUPTED".into());
        }
        let workflow = state
            .action_workflows
            .get_mut(&workflow_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        workflow.pending_task_id = None;
        workflow.pending_candidate_id = None;
        workflow.workflow_status = "interrupted".into();
        workflow.last_reason_code = Some("USER_INTERRUPTED".into());
        let result = workflow.result();
        remember(
            &mut state,
            &scope,
            intent_id,
            command_digest,
            &actor_id,
            "ActionInterrupted",
            seq,
            None,
        );
        notice(&mut state, seq, &actor_id);
        let parents = parent_ids(&tx, &storage::read_world_state(&tx)?)?;
        let _ack = persist_event(
            &tx,
            &mut control,
            state,
            &actor_id,
            "ActionInterrupted",
            parents,
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::validate_deferred_move;
    use crate::domain::{ImpactEnvelope, InflightActionRecord, TaskRecord};

    fn locked_archive_fixture() -> (crate::domain::WorldState, TaskRecord, InflightActionRecord) {
        let mut state = crate::genesis::state(211);
        state.versions.schema_version = crate::WP3A2_PROTOCOL_VERSION.into();
        let task = TaskRecord {
            task_id: "action-1-archive-move".into(),
            planned_mind_job_id: None,
            owner_id: "npc-c".into(),
            goal_id: None,
            task_kind: "move".into(),
            status: "pending".into(),
            due_sim_time_ms: 60_000,
            earliest_effect_time_ms: 60_000,
            decision_barrier_time_ms: None,
            read_set: vec!["entity:npc-c".into(), "location:reading_room".into()],
            may_write_set: vec!["entity:npc-c".into()],
            dependency_ids: Vec::new(),
            visibility_routes: Vec::new(),
            impact_envelope: ImpactEnvelope {
                global_unknown: false,
                entity_ids: vec!["npc-c".into()],
                resource_ids: Vec::new(),
                location_ids: vec!["archive".into(), "reading_room".into()],
                recipient_ids: Vec::new(),
                earliest_effect_time_ms: 60_000,
            },
            remaining_duration_ms: 60_000,
            scheduler_version: state.versions.scheduler_version.clone(),
            tie_break_policy_version: state.versions.tie_break_policy_version.clone(),
            eligibility_counters: 0,
            mock_effect: None,
            action_intent_id: Some("workflow-key".into()),
            action_step_id: Some("move".into()),
        };
        let action = InflightActionRecord {
            action_id: task.task_id.clone(),
            owner_id: task.owner_id.clone(),
            task_id: task.task_id.clone(),
            action_kind: "move".into(),
            destination_id: "reading_room".into(),
            source_location_id: "archive".into(),
            start_event_id: "event-1".into(),
            task_start_sim_time_ms: 0,
        };
        (state, task, action)
    }

    #[test]
    fn deferred_move_guard_is_shared_by_direct_and_scheduler_completion_seams() {
        let (mut state, task, action) = locked_archive_fixture();
        let before_location = state.physical_state.actors["npc-c"].location_id.clone();
        assert_eq!(
            validate_deferred_move(&state, "npc-c", &action)
                .expect_err("locked archive must reject completion")
                .code(),
            "PRECONDITION_FAILED"
        );
        assert_eq!(
            crate::runtime::apply_move_completion(&mut state, &task, &action)
                .expect_err("direct/scheduler shared completion guard")
                .code(),
            "PRECONDITION_FAILED"
        );
        assert_eq!(
            state.physical_state.actors["npc-c"].location_id,
            before_location
        );
        assert!(!state.scheduled_tasks.contains_key(&task.task_id));
    }
}
