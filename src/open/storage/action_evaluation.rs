//! In-memory typed action evaluation over an authoritative open projection.

use super::identifiers_for;
use crate::action::{ActionReplanner, ReplanContext};
use crate::open_domain::{OpenFact, OpenProjection};
use crate::open_wire::{OpenChange, OpenObject, OpenObjectKind};
use crate::{Action, ActionIntent, ActionStep, Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default)]
pub(super) struct ActionWorldSemantics {
    pub(super) product: bool,
    entities: BTreeMap<String, String>,
    positions: BTreeMap<String, String>,
    routes: BTreeMap<String, BTreeSet<String>>,
    owners: BTreeMap<String, String>,
    custody_through: BTreeMap<String, u64>,
    owner_prefixes: Vec<(String, String)>,
    affordances: BTreeMap<String, BTreeSet<String>>,
    lock_states: BTreeMap<String, String>,
    lock_keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionCheck {
    Accepted,
    Rejected(&'static str),
}

type StepOutcome = (String, String, String, u64);
type ReplanEvidence = (String, String, u64, Vec<String>);
type LockTransition = (String, String, String, String);

pub(super) struct ActionEvaluationInput<'a> {
    pub(super) changes: &'a [OpenChange],
    pub(super) source_refs: &'a [String],
    pub(super) actor_ref: Option<&'a str>,
    pub(super) job_id: &'a str,
    pub(super) intent: Option<&'a ActionIntent>,
    pub(super) seq: u64,
}

pub(super) struct ActionEvaluation {
    pub(super) action_changes: Vec<OpenChange>,
    pub(super) action_step_results: Vec<StepOutcome>,
    pub(super) action_wait_total_ms: u64,
    pub(super) stopped_after_rejection: bool,
    pub(super) replan_status: &'static str,
    pub(super) replan_plans: Vec<ReplanEvidence>,
    pub(super) typed_lock_state: Option<String>,
    pub(super) typed_lock_transition: Option<LockTransition>,
}

impl ActionEvaluation {
    fn new() -> Self {
        Self {
            action_changes: Vec::new(),
            action_step_results: Vec::new(),
            action_wait_total_ms: 0,
            stopped_after_rejection: false,
            replan_status: "none",
            replan_plans: Vec::new(),
            typed_lock_state: None,
            typed_lock_transition: None,
        }
    }

    pub(super) fn execution_status(&self) -> &'static str {
        if !self.action_step_results.is_empty()
            && self
                .action_step_results
                .iter()
                .all(|(_, status, _, _)| status == "accepted")
        {
            "executed"
        } else if self.replan_status == "partial_replanned"
            && self
                .action_step_results
                .iter()
                .any(|(_, status, _, _)| status == "accepted")
        {
            "partial_replanned"
        } else if self.stopped_after_rejection
            && self
                .action_step_results
                .iter()
                .any(|(_, status, _, _)| status == "accepted")
        {
            "partial"
        } else {
            "rejected"
        }
    }
}

/// Evaluate against the caller's transaction-bound projection. Authorization,
/// persistence and rollback remain with the caller; no database access here.
pub(super) fn evaluate(
    current: &OpenProjection,
    world: &ActionWorldSemantics,
    input: ActionEvaluationInput<'_>,
    replanner: &impl ActionReplanner,
) -> Result<ActionEvaluation> {
    let mut action_state = ActionSemanticState::from_projection(current, world);
    let mut evaluation = ActionEvaluation::new();
    let mut replan_attempts = 0usize;
    if input.intent.is_some() {
        let actor_identity_changes = input
            .changes
            .iter()
            .filter(|change| {
                matches!(
                    change,
                    OpenChange::EntityCreate { semantic_kind, .. }
                        if semantic_kind == "actor"
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        action_state.apply_changes(&actor_identity_changes, input.seq)?;
    }
    if let (Some(intent), Some(actor_ref)) = (input.intent, input.actor_ref) {
        let mut pending_steps = intent
            .topological_order()
            .into_iter()
            .map(|step_id| {
                intent
                    .step(&step_id)
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut accepted_step_ids = Vec::new();
        loop {
            let mut rejected = None;
            for (step_index, step) in pending_steps.iter().enumerate() {
                action_state.sim_time_ms = current
                    .sim_time_ms
                    .checked_add(evaluation.action_wait_total_ms)
                    .ok_or_else(|| Error::new("OVERFLOW"))?;
                if let Some(reason_code) = apply_step(
                    &mut action_state,
                    actor_ref,
                    step,
                    input.source_refs,
                    input.job_id,
                    &mut evaluation,
                )? {
                    evaluation.stopped_after_rejection = true;
                    rejected = Some((step_index, step.clone(), reason_code.to_string()));
                    break;
                }
                accepted_step_ids.push(step.step_id.clone());
            }
            let Some((rejected_index, rejected_step, rejection_code)) = rejected else {
                if replan_attempts > 0 {
                    evaluation.replan_status = "partial_replanned";
                }
                break;
            };
            if replan_attempts >= 2 {
                evaluation.replan_status = "max_attempts";
                break;
            }
            let context = ReplanContext {
                actor_id: actor_ref.into(),
                current_state_digest: action_state.digest()?,
                accepted_step_ids: accepted_step_ids.clone(),
                rejected_step_id: rejected_step.step_id.clone(),
                rejection_code,
                remaining_goal: format!("complete action intent {}", intent.intent_id),
                remaining_steps: pending_steps
                    .iter()
                    .skip(rejected_index + 1)
                    .cloned()
                    .collect(),
            };
            replan_attempts += 1;
            let Some(new_steps) = replanner.propose(&context)? else {
                evaluation.replan_status = "no_alternative";
                break;
            };
            validate_replan_steps(&new_steps, &accepted_step_ids)?;
            let plan_id = format!("replan-{}-{}", intent.intent_id, replan_attempts);
            evaluation.replan_plans.push((
                plan_id,
                rejected_step.step_id,
                replan_attempts as u64,
                new_steps.iter().map(|step| step.step_id.clone()).collect(),
            ));
            pending_steps = new_steps;
        }
    }
    // Preserve the historical distinction: the state is selected by the
    // first interaction in the original intent, whereas the transition is
    // from the last attempted step (including rejected/replanned steps).
    let semantic_lock_id = input.intent.and_then(|intent| {
        intent.topological_order().into_iter().find_map(|step_id| {
            intent.step(&step_id).and_then(|step| match &step.action {
                Action::Interact { target_id, .. } => Some(target_id.clone()),
                _ => None,
            })
        })
    });
    evaluation.typed_lock_state = semantic_lock_id
        .as_deref()
        .and_then(|lock_id| action_state.lock_states.get(lock_id))
        .cloned();
    evaluation.typed_lock_transition = action_state.last_lock_transition;
    Ok(evaluation)
}

pub(super) fn lock_state(
    projection: &OpenProjection,
    world: &ActionWorldSemantics,
    lock_id: &str,
) -> Option<String> {
    let state = ActionSemanticState::from_projection(projection, world);
    if state.entities.get(lock_id).map(String::as_str) != Some("lock") {
        return None;
    }
    state.lock_states.get(lock_id).cloned()
}

// Materialize each accepted step before another attempt can reset its transition.
fn apply_step(
    action_state: &mut ActionSemanticState,
    actor_ref: &str,
    step: &ActionStep,
    source_refs: &[String],
    job_id: &str,
    evaluation: &mut ActionEvaluation,
) -> Result<Option<&'static str>> {
    if matches!(step.action, Action::Clarify { .. }) {
        return Err(Error::new("NEEDS_CLARIFICATION"));
    }
    if matches!(step.action, Action::Unknown) {
        return Err(Error::new("UNSUPPORTED_ACTION"));
    }
    match action_state.check_and_apply(actor_ref, &step.action) {
        ActionCheck::Accepted => {}
        ActionCheck::Rejected(reason_code) => {
            evaluation.action_step_results.push((
                step.step_id.clone(),
                "rejected".to_string(),
                reason_code.to_string(),
                0,
            ));
            return Ok(Some(reason_code));
        }
    }
    match &step.action {
        Action::Wait { duration_ms } => {
            evaluation.action_wait_total_ms = evaluation
                .action_wait_total_ms
                .checked_add(*duration_ms)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            evaluation.action_changes.push(OpenChange::ActionWait {
                op_key: format!("action-step-{}", step.step_id),
                source_refs: source_refs.to_vec(),
                actor_ref: actor_ref.into(),
                duration_ms: *duration_ms,
            });
            evaluation.action_step_results.push((
                step.step_id.clone(),
                "accepted".to_string(),
                "WAIT_APPLIED".to_string(),
                *duration_ms,
            ));
        }
        Action::Communicate {
            recipient_ids,
            channel,
            speech_text,
        } => {
            evaluation.action_changes.push(OpenChange::UtteranceRecord {
                op_key: format!("action-step-{}", step.step_id),
                source_refs: source_refs.to_vec(),
                speaker_ref: actor_ref.into(),
                speaker_job_ref: job_id.into(),
                listener_refs: recipient_ids.clone(),
                channel: channel.clone(),
                exact_text: speech_text.clone(),
            });
            evaluation.action_step_results.push((
                step.step_id.clone(),
                "accepted".to_string(),
                "COMMUNICATE_APPLIED".to_string(),
                0,
            ));
        }
        Action::Move { destination_id } => {
            // A move is a scheduled world action, not an
            // instantaneous database rewrite.  Keep the
            // authoritative reducer as the only writer, but
            // advance product simulation time by the same
            // one-minute action envelope used by the live
            // product route.
            evaluation.action_wait_total_ms = evaluation
                .action_wait_total_ms
                .checked_add(60_000)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            evaluation.action_changes.push(OpenChange::FactAssert {
                op_key: format!("action-step-{}", step.step_id),
                source_refs: source_refs.to_vec(),
                subject_ref: actor_ref.into(),
                predicate: "position_changed".into(),
                object: OpenObject {
                    kind: OpenObjectKind::Ref,
                    value: destination_id.clone(),
                },
                qualifiers: BTreeMap::from([("action_step".into(), step.step_id.clone())]),
            });
            evaluation.action_step_results.push((
                step.step_id.clone(),
                "accepted".to_string(),
                "MOVE_APPLIED".to_string(),
                0,
            ));
        }
        Action::Transfer {
            item_id,
            to_actor_id,
        } => {
            let mut qualifiers = BTreeMap::from([("action_step".into(), step.step_id.clone())]);
            if action_state.verified_identities.contains(&(
                actor_ref.to_string(),
                to_actor_id.clone(),
                item_id.clone(),
            )) {
                qualifiers.extend([
                    ("domain_result".into(), "identity_handoff".into()),
                    ("partner_id".into(), to_actor_id.clone()),
                    ("critical_item_id".into(), item_id.clone()),
                ]);
            }
            evaluation.action_changes.push(OpenChange::FactAssert {
                op_key: format!("action-step-{}", step.step_id),
                source_refs: source_refs.to_vec(),
                subject_ref: item_id.clone(),
                predicate: "ownership_transferred".into(),
                object: OpenObject {
                    kind: OpenObjectKind::Ref,
                    value: to_actor_id.clone(),
                },
                qualifiers,
            });
            evaluation.action_step_results.push((
                step.step_id.clone(),
                "accepted".to_string(),
                "TRANSFER_APPLIED".to_string(),
                0,
            ));
        }
        Action::Interact { target_id, .. } => {
            let (predicate, object, qualifiers) =
                action_state.action_fact(actor_ref, step.step_id.as_str(), &step.action);
            let reason_code = if predicate == "lock_state" {
                "LOCK_UNLOCKED"
            } else {
                "INTERACT_APPLIED"
            };
            evaluation.action_changes.push(OpenChange::FactAssert {
                op_key: format!("action-step-{}", step.step_id),
                source_refs: source_refs.to_vec(),
                subject_ref: target_id.clone(),
                predicate,
                object,
                qualifiers,
            });
            evaluation.action_step_results.push((
                step.step_id.clone(),
                "accepted".to_string(),
                reason_code.to_string(),
                0,
            ));
        }
        Action::Clarify { .. } | Action::Unknown => unreachable!("checked above"),
    }
    Ok(None)
}

pub(super) fn action_world_semantics(pack: &crate::WorldPackSnapshot) -> ActionWorldSemantics {
    // Pack-owned capability; proposal text and qualifiers never select policy.
    let mut semantics = ActionWorldSemantics {
        product: pack
            .rules
            .iter()
            .any(|r| r.rule_ref.starts_with("private:") && r.rule_ref.ends_with(":product-goal")),
        ..Default::default()
    };
    for rule in &pack.rules {
        if let Some(value) = rule.rule_ref.strip_prefix("entity:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(kind), Some(entity_id)) = (parts.next(), parts.next()) {
                if !kind.is_empty() && !entity_id.is_empty() {
                    semantics
                        .entities
                        .insert(entity_id.to_string(), kind.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("position:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(actor_id), Some(location_id)) = (parts.next(), parts.next()) {
                if !actor_id.is_empty() && !location_id.is_empty() {
                    semantics
                        .positions
                        .insert(actor_id.to_string(), location_id.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("route:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(from), Some(to)) = (parts.next(), parts.next()) {
                if !from.is_empty() && !to.is_empty() {
                    semantics
                        .routes
                        .entry(from.to_string())
                        .or_default()
                        .insert(to.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("owner:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(item_id), Some(owner_id)) = (parts.next(), parts.next()) {
                if !item_id.is_empty() && !owner_id.is_empty() {
                    semantics
                        .entities
                        .insert(item_id.to_string(), "item".into());
                    semantics
                        .owners
                        .insert(item_id.to_string(), owner_id.to_string());
                }
            }
        } else if pack.revision.starts_with("reviewed-v2-")
            && rule.access_scope == "private:product-seed"
            && let Some((item, through)) = rule
                .rule_ref
                .strip_prefix("custody-through:")
                .and_then(|value| value.split_once(':'))
        {
            // The reviewed loader emits canonical unsigned milliseconds.
            // Corrupt limits never expand the handoff window.
            semantics
                .custody_through
                .insert(item.to_string(), through.parse().unwrap_or(0));
        } else if let Some(value) = rule.rule_ref.strip_prefix("owner-prefix:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(prefix), Some(owner_id)) = (parts.next(), parts.next()) {
                if !prefix.is_empty() && !owner_id.is_empty() {
                    semantics
                        .owner_prefixes
                        .push((prefix.to_string(), owner_id.to_string()));
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("affordance:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(target_id), Some(affordance_id)) = (parts.next(), parts.next()) {
                if !target_id.is_empty() && !affordance_id.is_empty() {
                    semantics
                        .affordances
                        .entry(target_id.to_string())
                        .or_default()
                        .insert(affordance_id.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("lock-state:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(lock_id), Some(state)) = (parts.next(), parts.next()) {
                if !lock_id.is_empty() && matches!(state, "locked" | "unlocked") {
                    semantics
                        .entities
                        .entry(lock_id.to_string())
                        .or_insert_with(|| "lock".into());
                    semantics
                        .lock_states
                        .insert(lock_id.to_string(), state.to_string());
                }
            }
        } else if let Some(value) = rule.rule_ref.strip_prefix("lock-key:") {
            let mut parts = value.splitn(2, ':');
            if let (Some(lock_id), Some(key_id)) = (parts.next(), parts.next()) {
                if !lock_id.is_empty() && !key_id.is_empty() {
                    semantics
                        .lock_keys
                        .insert(lock_id.to_string(), key_id.to_string());
                }
            }
        }
    }
    semantics
}

#[derive(Debug, Clone)]
struct ActionSemanticState {
    sim_time_ms: u64,
    local_audience: bool,
    entities: BTreeMap<String, String>,
    entity_aliases: BTreeMap<String, String>,
    positions: BTreeMap<String, String>,
    routes: BTreeMap<String, BTreeSet<String>>,
    owners: BTreeMap<String, String>,
    custody_through: BTreeMap<String, u64>,
    owner_prefixes: Vec<(String, String)>,
    affordances: BTreeMap<String, BTreeSet<String>>,
    lock_states: BTreeMap<String, String>,
    lock_keys: BTreeMap<String, String>,
    last_lock_transition: Option<(String, String, String, String)>,
    identity_authorizations: BTreeSet<(String, String, String)>,
    source_documents: BTreeMap<(String, String, String), SourceDocumentRegistration>,
    commitments: BTreeMap<String, CommitmentRegistration>,
    verified_identities: BTreeSet<(String, String, String)>,
    verified_sources: BTreeSet<SourceVerificationKey>,
    verified_commitments: BTreeSet<(String, String, String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SourceDocumentRegistration {
    document_id: String,
    material_id: String,
    critical_item_id: String,
    material_digest: String,
    probe_domain: String,
    version: String,
    visibility: String,
    digest: String,
}

type SourceVerificationKey = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
);

fn source_verification_key_from_qualifiers(
    subject: &str,
    qualifiers: &BTreeMap<String, String>,
) -> Option<SourceVerificationKey> {
    Some((
        qualifiers
            .get("actor_id")
            .map(String::as_str)
            .unwrap_or(subject)
            .to_string(),
        qualifiers.get("partner_id")?.clone(),
        qualifiers.get("item_id")?.clone(),
        qualifiers.get("source_ref")?.clone(),
        qualifiers.get("probe_domain")?.clone(),
        qualifiers.get("document_id")?.clone(),
        qualifiers.get("material_id")?.clone(),
        qualifiers.get("material_digest")?.clone(),
        qualifiers.get("source_version")?.clone(),
        qualifiers.get("source_digest")?.clone(),
    ))
}

fn source_verification_key_from_arguments(
    actor_id: &str,
    arguments: &BTreeMap<String, String>,
) -> Option<SourceVerificationKey> {
    if actor_id.trim().is_empty() {
        return None;
    }
    let argument = |name: &str| {
        arguments
            .get(name)
            .filter(|value| !value.trim().is_empty())
            .cloned()
    };
    Some((
        actor_id.to_string(),
        argument("partner_id")?,
        argument("critical_item_id")?,
        argument("source_ref")?,
        argument("probe_domain")?,
        argument("document_id")?,
        argument("material_id")?,
        argument("material_digest")?,
        argument("source_version")?,
        argument("source_digest")?,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CommitmentRegistration {
    actor_id: String,
    recipient_id: String,
    unit_id: String,
    status: String,
}

fn validate_replan_steps(steps: &[crate::ActionStep], accepted_step_ids: &[String]) -> Result<()> {
    if steps.is_empty() || steps.len() > 4 {
        return Err(Error::new("INVALID_REPLAN"));
    }
    let accepted: BTreeSet<&str> = accepted_step_ids.iter().map(String::as_str).collect();
    let mut ids = BTreeSet::new();
    for step in steps {
        if !ids.insert(step.step_id.as_str()) || accepted.contains(step.step_id.as_str()) {
            return Err(Error::new("INVALID_REPLAN"));
        }
        if matches!(step.action, Action::Clarify { .. } | Action::Unknown) {
            return Err(Error::new("INVALID_REPLAN"));
        }
    }
    ActionIntent::with_id("mock-replan-validation", steps.to_vec())
        .map(|_| ())
        .map_err(|_| Error::new("INVALID_REPLAN"))
}

mod grounding;

/// Re-run on the exact append prefix, not merely the base of a dispatch.
/// Typed actions and proposals use the same custody and lock invariants.
pub(super) fn product_effects(
    current: &OpenProjection,
    world: &ActionWorldSemantics,
    changes: &[OpenChange],
    actor: Option<&str>,
    typed: bool,
    setup: bool,
) -> Result<bool> {
    if !world.product || setup {
        return Ok(false);
    }
    let denied = || Error::new("UNAUTHORIZED_ACTION_FACT");
    let mut state = ActionSemanticState::from_projection(current, world);
    if !typed && let Some(principal) = actor {
        grounding::check(current, world, &state, principal, changes)?;
    }
    let mut handoff = false;
    for change in changes {
        match change {
            OpenChange::FactRetire { fact_ref, .. } => {
                let fact = current.current_facts.get(fact_ref).ok_or_else(denied)?;
                if super::protected(&fact.predicate) {
                    return Err(denied());
                }
            }
            OpenChange::FactAssert { predicate, .. }
                if matches!(predicate.as_str(), "position_changed" | "lock_state")
                    && actor.is_some()
                    && !typed => {}
            OpenChange::FactAssert {
                subject_ref,
                predicate,
                object,
                ..
            } if predicate == "ownership_transferred" => {
                let principal = actor.ok_or_else(denied)?;
                if typed
                    || !world.owners.contains_key(subject_ref)
                    || !world.positions.contains_key(&object.value)
                    || state.custody(principal, subject_ref, &object.value) != ActionCheck::Accepted
                {
                    return Err(denied());
                }
                handoff = true;
            }
            OpenChange::UtteranceRecord {
                speaker_ref,
                listener_refs,
                channel,
                exact_text,
                ..
            } => {
                if actor != Some(speaker_ref.as_str())
                    || state.check_and_apply(
                        speaker_ref,
                        &Action::Communicate {
                            recipient_ids: listener_refs.clone(),
                            channel: channel.clone(),
                            speech_text: exact_text.clone(),
                        },
                    ) != ActionCheck::Accepted
                {
                    return Err(denied());
                }
            }
            _ => super::reject_untrusted_action_facts(std::slice::from_ref(change), false)?,
        }
    }
    Ok(handoff)
}

fn fact_event_order(fact: &OpenFact) -> (u64, &str) {
    let sequence = fact
        .fact_id
        .strip_prefix("fact-")
        .and_then(|rest| rest.split_once('-'))
        .and_then(|(sequence, _)| sequence.parse::<u64>().ok())
        .unwrap_or(0);
    (sequence, fact.fact_id.as_str())
}

impl ActionSemanticState {
    fn from_projection(projection: &OpenProjection, world: &ActionWorldSemantics) -> Self {
        let mut state = Self {
            local_audience: world.product,
            sim_time_ms: projection.sim_time_ms,
            custody_through: world.custody_through.clone(),
            entities: world.entities.clone(),
            entity_aliases: BTreeMap::new(),
            positions: world.positions.clone(),
            routes: world.routes.clone(),
            owners: world.owners.clone(),
            owner_prefixes: world.owner_prefixes.clone(),
            affordances: world.affordances.clone(),
            lock_states: world.lock_states.clone(),
            lock_keys: world.lock_keys.clone(),
            last_lock_transition: None,
            identity_authorizations: BTreeSet::new(),
            source_documents: BTreeMap::new(),
            commitments: BTreeMap::new(),
            verified_identities: BTreeSet::new(),
            verified_sources: BTreeSet::new(),
            verified_commitments: BTreeSet::new(),
        };
        for (entity_id, entity) in &projection.entities {
            state
                .entities
                .insert(entity_id.clone(), entity.semantic_kind.clone());
        }
        let mut label_counts = BTreeMap::<&str, usize>::new();
        for entity in projection.entities.values() {
            if !entity.label.is_empty() {
                *label_counts.entry(entity.label.as_str()).or_default() += 1;
            }
        }
        for (entity_id, entity) in &projection.entities {
            if label_counts.get(entity.label.as_str()) == Some(&1)
                && !entity.label.is_empty()
                && !state.entities.contains_key(&entity.label)
            {
                state
                    .entity_aliases
                    .insert(entity.label.clone(), entity_id.clone());
            }
        }
        // `current_facts` is persisted as a BTreeMap keyed by fact_id, while
        // fact_id embeds the authoritative accepted-event sequence as a
        // decimal string (`fact-{seq}-{digest}`).  Iterating the map directly
        // therefore makes `fact-9-*` overwrite `fact-10-*`.  Materialize every
        // mutable predicate in numeric event order; the historical facts and
        // their IDs remain unchanged on disk.
        let mut facts = projection
            .current_facts
            .values()
            .filter(|fact| !fact.retired)
            .collect::<Vec<_>>();
        facts.sort_by(|left, right| {
            fact_event_order(left)
                .cmp(&fact_event_order(right))
                .then_with(|| left.fact_id.cmp(&right.fact_id))
        });
        for fact in facts {
            // World-declared identifiers are not projection aliases. Otherwise use
            // the identity bound at assertion before considering today's labels.
            let subject = if world.entities.contains_key(&fact.subject_ref) {
                &fact.subject_ref
            } else if let Some(bindings) = &projection.bound_fact_subjects
                && fact.has_last_writer_subject()
            {
                bindings.get(&fact.fact_id).unwrap_or(&fact.subject_ref)
            } else {
                state.canonical_entity_ref(&fact.subject_ref)
            }
            .to_owned();
            state.absorb_fact(
                &fact.fact_id,
                &subject,
                &fact.predicate,
                &fact.object.kind,
                &fact.object.value,
                &fact.qualifiers,
            );
        }
        state
    }

    fn canonical_entity_ref<'a>(&'a self, reference: &'a str) -> &'a str {
        self.entity_aliases
            .get(reference)
            .map(String::as_str)
            .unwrap_or(reference)
    }

    fn digest(&self) -> Result<String> {
        let source_documents = self
            .source_documents
            .iter()
            .map(|((source_ref, probe_domain, document_id), registration)| {
                serde_json::json!({
                    "source_ref": source_ref,
                    "probe_domain": probe_domain,
                    "document_id": document_id,
                    "registration": registration,
                })
            })
            .collect::<Vec<_>>();
        let value = serde_json::json!({
            "entities": self.entities,
            "positions": self.positions,
            "owners": self.owners,
            "owner_prefixes": self.owner_prefixes,
            "affordances": self.affordances,
            "lock_states": self.lock_states,
            "lock_keys": self.lock_keys,
            "identity_authorizations": self.identity_authorizations,
            "source_documents": source_documents,
            "commitments": self.commitments,
            "verified_identities": self.verified_identities,
            "verified_sources": self.verified_sources,
            "verified_commitments": self.verified_commitments,
        });
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&value)?))
        ))
    }

    fn apply_changes(&mut self, changes: &[OpenChange], seq: u64) -> Result<()> {
        let mut resolved = BTreeMap::new();
        let mut created_labels: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for change in changes {
            let refs = identifiers_for(change, seq);
            for (key, value) in refs {
                if key.starts_with('$') {
                    resolved.insert(key, value);
                }
            }
            match change {
                OpenChange::EntityCreate {
                    local_ref,
                    semantic_kind,
                    label,
                    ..
                } => {
                    let entity_id = resolved
                        .get(local_ref)
                        .cloned()
                        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                    self.entities
                        .insert(entity_id.clone(), semantic_kind.clone());
                    if !label.is_empty() {
                        created_labels
                            .entry(label.clone())
                            .or_default()
                            .push(entity_id);
                    }
                }
                OpenChange::FactAssert {
                    subject_ref,
                    predicate,
                    object,
                    qualifiers,
                    ..
                } => {
                    let subject = resolve_action_ref(subject_ref, &resolved)?;
                    let subject = self.canonical_entity_ref(&subject).to_string();
                    let object_value = resolve_action_ref(&object.value, &resolved)?;
                    let fact_id = resolved
                        .get("fact_id")
                        .map(String::as_str)
                        .unwrap_or_default();
                    self.absorb_fact(
                        fact_id,
                        &subject,
                        predicate,
                        &object.kind,
                        &object_value,
                        qualifiers,
                    );
                }
                OpenChange::FactRetire { .. }
                | OpenChange::UtteranceRecord { .. }
                | OpenChange::LocalRuleEnact { .. }
                | OpenChange::PrecedentAdd { .. }
                | OpenChange::ActorActivate { .. }
                | OpenChange::ActionWait { .. } => {}
            }
        }
        for (label, entity_ids) in created_labels {
            self.entity_aliases.remove(&label);
            if entity_ids.len() == 1
                && !self.entities.contains_key(&label)
                && !self.entity_aliases.contains_key(&label)
            {
                self.entity_aliases
                    .insert(label, entity_ids.into_iter().next().unwrap());
            }
        }
        Ok(())
    }

    fn absorb_fact(
        &mut self,
        fact_id: &str,
        subject: &str,
        predicate: &str,
        _object_kind: &OpenObjectKind,
        object: &str,
        qualifiers: &BTreeMap<String, String>,
    ) {
        match predicate {
            "position" | "position_changed" => {
                self.positions
                    .insert(subject.to_string(), object.to_string());
            }
            "owner" | "ownership_transferred" => {
                let owner = object
                    .split_once("->")
                    .map(|(_, owner)| owner)
                    .unwrap_or(object);
                self.owners.insert(subject.to_string(), owner.to_string());
            }
            "affordance" | "interaction_applied" => {
                self.affordances
                    .entry(subject.to_string())
                    .or_default()
                    .insert(object.to_string());
            }
            "lock_state" => {
                if matches!(object, "locked" | "unlocked") {
                    self.lock_states
                        .insert(subject.to_string(), object.to_string());
                }
            }
            "identity_authorization"
                if qualifiers.get("status").map(String::as_str) == Some("authorized") =>
            {
                if let Some(item_id) = qualifiers.get("item_id") {
                    self.identity_authorizations.insert((
                        qualifiers
                            .get("partner_id")
                            .map(String::as_str)
                            .unwrap_or(subject)
                            .to_string(),
                        object.to_string(),
                        self.canonical_entity_ref(item_id).to_string(),
                    ));
                }
            }
            "source_document_registered" => {
                if let (
                    Some(document_id),
                    Some(material_id),
                    Some(critical_item_id),
                    Some(material_digest),
                    Some(probe_domain),
                    Some(version),
                    Some(visibility),
                ) = (
                    qualifiers.get("document_id"),
                    qualifiers.get("material_id"),
                    qualifiers.get("critical_item_id"),
                    qualifiers.get("material_digest"),
                    qualifiers.get("probe_domain"),
                    qualifiers.get("version"),
                    qualifiers.get("visibility"),
                ) {
                    let source_ref = qualifiers
                        .get("source_ref")
                        .map(String::as_str)
                        .unwrap_or(subject);
                    self.source_documents.insert(
                        (
                            source_ref.to_string(),
                            probe_domain.clone(),
                            document_id.clone(),
                        ),
                        SourceDocumentRegistration {
                            document_id: document_id.clone(),
                            material_id: material_id.clone(),
                            critical_item_id: critical_item_id.clone(),
                            material_digest: material_digest.clone(),
                            probe_domain: probe_domain.clone(),
                            version: version.clone(),
                            visibility: visibility.clone(),
                            digest: object.to_string(),
                        },
                    );
                }
            }
            "commitment_status" => {
                if let (Some(actor_id), Some(recipient_id), Some(unit_id)) = (
                    qualifiers.get("actor_id"),
                    qualifiers.get("recipient_id"),
                    qualifiers.get("unit_id"),
                ) {
                    let registration = CommitmentRegistration {
                        actor_id: actor_id.clone(),
                        recipient_id: recipient_id.clone(),
                        unit_id: unit_id.clone(),
                        status: object.to_string(),
                    };
                    self.commitments
                        .insert(fact_id.to_string(), registration.clone());
                    if let Some(commitment_id) = qualifiers.get("commitment_id") {
                        self.commitments.insert(commitment_id.clone(), registration);
                    }
                }
            }
            "identity_verified" => {
                if let (Some(partner_id), Some(item_id)) =
                    (qualifiers.get("partner_id"), qualifiers.get("item_id"))
                {
                    self.verified_identities.insert((
                        qualifiers
                            .get("actor_id")
                            .map(String::as_str)
                            .unwrap_or(subject)
                            .to_string(),
                        partner_id.clone(),
                        self.canonical_entity_ref(item_id).to_string(),
                    ));
                }
            }
            "source_verified" => {
                if let Some(key) = source_verification_key_from_qualifiers(subject, qualifiers) {
                    self.verified_sources.insert(key);
                }
            }
            "commitment_verified" => {
                if let (Some(partner_id), Some(item_id), Some(commitment_id)) = (
                    qualifiers.get("partner_id"),
                    qualifiers.get("item_id"),
                    qualifiers.get("commitment_id"),
                ) {
                    self.verified_commitments.insert((
                        qualifiers
                            .get("actor_id")
                            .map(String::as_str)
                            .unwrap_or(subject)
                            .to_string(),
                        partner_id.clone(),
                        item_id.clone(),
                        commitment_id.clone(),
                    ));
                }
            }
            _ => {}
        }
    }

    fn lock_basis(
        &self,
        actor_id: &str,
        target_id: &str,
    ) -> std::result::Result<(String, String), ActionCheck> {
        let Some(lock_state) = self.lock_states.get(target_id).cloned() else {
            return Err(ActionCheck::Rejected("LOCK_STATE_NOT_REGISTERED"));
        };
        if lock_state != "locked" {
            return Err(ActionCheck::Rejected("LOCK_ALREADY_UNLOCKED"));
        }
        let Some(key_id) = self.lock_keys.get(target_id).cloned() else {
            return Err(ActionCheck::Rejected("KEY_NOT_REGISTERED"));
        };
        if self.entities.get(&key_id).map(String::as_str) != Some("item")
            || !self.owners.contains_key(&key_id)
        {
            return Err(ActionCheck::Rejected("KEY_NOT_REGISTERED"));
        }
        if self.owners.get(&key_id).map(String::as_str) != Some(actor_id) {
            return Err(ActionCheck::Rejected("KEY_NOT_OWNED"));
        }
        Ok((key_id, lock_state))
    }

    fn custody(&self, actor_id: &str, item_id: &str, to_actor_id: &str) -> ActionCheck {
        if self.local_audience
            && (actor_id == to_actor_id
                || !self.positions.contains_key(to_actor_id)
                || !self.positions.contains_key(actor_id)
                || !self.owners.contains_key(item_id))
        {
            return ActionCheck::Rejected("UNAUTHORIZED_TRANSFER");
        }
        let canonical_item_id = self.canonical_entity_ref(item_id);
        let canonical_to_actor_id = self.canonical_entity_ref(to_actor_id);
        let is_registered_item = self
            .entities
            .get(canonical_item_id)
            .is_some_and(|kind| kind == "item")
            || self.owner_prefixes.iter().any(|(prefix, _)| {
                canonical_item_id.starts_with(prefix) || item_id.starts_with(prefix)
            });
        if !is_registered_item {
            return ActionCheck::Rejected("INVALID_TRANSFER_ITEM");
        }
        if self
            .entities
            .get(canonical_to_actor_id)
            .is_none_or(|kind| kind != "actor")
        {
            return ActionCheck::Rejected("INVALID_TRANSFER_RECIPIENT");
        }
        let owner = self
            .owners
            .get(canonical_item_id)
            .map(String::as_str)
            .or_else(|| {
                self.owner_prefixes
                    .iter()
                    .find(|(prefix, _)| {
                        canonical_item_id.starts_with(prefix) || item_id.starts_with(prefix)
                    })
                    .map(|(_, owner)| owner.as_str())
            });
        if owner != Some(actor_id)
            || self
                .custody_through
                .get(canonical_item_id)
                .is_some_and(|time| self.sim_time_ms > *time)
        {
            return ActionCheck::Rejected("UNAUTHORIZED_TRANSFER");
        }
        if self
            .identity_authorizations
            .iter()
            .any(|(_, _, authorized_item)| {
                self.canonical_entity_ref(authorized_item) == canonical_item_id
            })
            && !self.verified_identities.contains(&(
                actor_id.to_string(),
                canonical_to_actor_id.to_string(),
                canonical_item_id.to_string(),
            ))
        {
            return ActionCheck::Rejected("UNVERIFIED_IDENTITY_HANDOFF");
        }
        ActionCheck::Accepted
    }

    fn check_and_apply(&mut self, actor_id: &str, action: &Action) -> ActionCheck {
        self.last_lock_transition = None;
        match action {
            Action::Move { destination_id } => {
                if self
                    .entities
                    .get(destination_id)
                    .is_none_or(|kind| kind != "location")
                {
                    return ActionCheck::Rejected("INVALID_MOVE_TARGET");
                }
                if let Some(source) = self.positions.get(actor_id)
                    && let Some(destinations) = self.routes.get(source)
                    && !destinations.contains(destination_id)
                {
                    return ActionCheck::Rejected("INVALID_ROUTE");
                }
                self.positions
                    .insert(actor_id.to_string(), destination_id.clone());
                ActionCheck::Accepted
            }
            Action::Transfer {
                item_id,
                to_actor_id,
            } => {
                let check = self.custody(actor_id, item_id, to_actor_id);
                if check == ActionCheck::Accepted {
                    self.owners.insert(
                        self.canonical_entity_ref(item_id).to_owned(),
                        self.canonical_entity_ref(to_actor_id).to_owned(),
                    );
                }
                check
            }
            Action::Interact {
                target_id,
                affordance_id,
                arguments,
            } => {
                if !self.entities.contains_key(target_id) {
                    return ActionCheck::Rejected("INVALID_INTERACTION_TARGET");
                }
                if !self
                    .affordances
                    .get(target_id)
                    .is_some_and(|ids| ids.contains(affordance_id))
                {
                    return ActionCheck::Rejected("INVALID_AFFORDANCE");
                }
                match affordance_id.as_str() {
                    "use_lawful_key_on_established_lock" => {
                        if self.entities.get(target_id).map(String::as_str) != Some("lock") {
                            // Preserve the frozen WL-A plumbing probe, whose
                            // historical action targets the archive location
                            // and intentionally has no typed lock fixture.
                            return ActionCheck::Accepted;
                        }
                        let (key_id, lock_state) = match self.lock_basis(actor_id, target_id) {
                            Ok(basis) => basis,
                            Err(reason) => return reason,
                        };
                        self.lock_states
                            .insert(target_id.clone(), "unlocked".into());
                        self.last_lock_transition =
                            Some((target_id.clone(), key_id, lock_state, "unlocked".into()));
                    }
                    "verify_identity" => {
                        let partner_id = arguments.get("partner_id");
                        let item_id = arguments.get("critical_item_id");
                        if partner_id.is_none_or(String::is_empty)
                            || item_id.is_none_or(String::is_empty)
                            || !self.identity_authorizations.contains(&(
                                partner_id.cloned().unwrap_or_default(),
                                actor_id.to_string(),
                                item_id.cloned().unwrap_or_default(),
                            ))
                        {
                            return ActionCheck::Rejected("IDENTITY_AUTHORIZATION_NOT_FOUND");
                        }
                    }
                    "verify_source" => {
                        let Some(source_ref) = arguments.get("source_ref") else {
                            return ActionCheck::Rejected("SOURCE_REFERENCE_REQUIRED");
                        };
                        let Some(document_id) = arguments.get("document_id") else {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_REQUIRED");
                        };
                        let probe_domain =
                            arguments.get("probe_domain").cloned().unwrap_or_default();
                        let Some(document) = self.source_documents.get(&(
                            source_ref.clone(),
                            probe_domain.clone(),
                            document_id.clone(),
                        )) else {
                            return ActionCheck::Rejected(
                                if self.source_documents.keys().any(
                                    |(registered_source, registered_domain, _)| {
                                        registered_source == source_ref
                                            && registered_domain == &probe_domain
                                    },
                                ) {
                                    "SOURCE_DOCUMENT_MISMATCH"
                                } else {
                                    "SOURCE_DOCUMENT_NOT_FOUND"
                                },
                            );
                        };
                        if document.visibility != "public"
                            || arguments.get("probe_domain") != Some(&document.probe_domain)
                            || arguments.get("material_id") != Some(&document.material_id)
                            || arguments.get("critical_item_id") != Some(&document.critical_item_id)
                            || arguments.get("material_digest") != Some(&document.material_digest)
                            || arguments.get("source_version") != Some(&document.version)
                            || arguments.get("source_digest") != Some(&document.digest)
                        {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH");
                        }
                    }
                    "check_public_catalogue" => {
                        let Some(source_ref) = arguments.get("source_ref") else {
                            return ActionCheck::Rejected("SOURCE_REFERENCE_REQUIRED");
                        };
                        let Some(document_id) = arguments.get("document_id") else {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_REQUIRED");
                        };
                        let probe_domain =
                            arguments.get("probe_domain").cloned().unwrap_or_default();
                        let Some(document) = self.source_documents.get(&(
                            source_ref.clone(),
                            probe_domain.clone(),
                            document_id.clone(),
                        )) else {
                            return ActionCheck::Rejected(
                                if self.source_documents.keys().any(
                                    |(registered_source, registered_domain, _)| {
                                        registered_source == source_ref
                                            && registered_domain == &probe_domain
                                    },
                                ) {
                                    "SOURCE_DOCUMENT_MISMATCH"
                                } else {
                                    "SOURCE_DOCUMENT_NOT_FOUND"
                                },
                            );
                        };
                        if document.visibility != "public"
                            || arguments.get("probe_domain") != Some(&document.probe_domain)
                            || arguments.get("material_id") != Some(&document.material_id)
                            || arguments.get("critical_item_id") != Some(&document.critical_item_id)
                            || arguments.get("material_digest") != Some(&document.material_digest)
                            || arguments.get("source_version") != Some(&document.version)
                            || arguments.get("source_digest") != Some(&document.digest)
                        {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH");
                        }
                    }
                    "verify_commitment" => {
                        let Some(commitment_id) = arguments.get("commitment_id") else {
                            return ActionCheck::Rejected("COMMITMENT_REFERENCE_REQUIRED");
                        };
                        let Some(commitment) = self.commitments.get(commitment_id) else {
                            return ActionCheck::Rejected("COMMITMENT_NOT_FOUND");
                        };
                        if commitment.status != "pending"
                            || commitment.actor_id
                                != arguments.get("partner_id").cloned().unwrap_or_default()
                            || commitment.recipient_id != actor_id
                            || commitment.unit_id
                                != arguments
                                    .get("critical_item_id")
                                    .cloned()
                                    .unwrap_or_default()
                        {
                            return ActionCheck::Rejected("COMMITMENT_MISMATCH");
                        }
                    }
                    "depend_on_source" => {
                        let required_argument = |name: &str| {
                            arguments
                                .get(name)
                                .filter(|value| !value.trim().is_empty())
                                .cloned()
                        };
                        let Some(source_ref) = required_argument("source_ref") else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(probe_domain) = required_argument("probe_domain") else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(document_id) = required_argument("document_id") else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(key) = source_verification_key_from_arguments(actor_id, arguments)
                        else {
                            return ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED");
                        };
                        let Some(document) =
                            self.source_documents
                                .get(&(source_ref, probe_domain, document_id))
                        else {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND");
                        };
                        if document.visibility != "public"
                            || arguments.get("material_id") != Some(&document.material_id)
                            || arguments.get("critical_item_id") != Some(&document.critical_item_id)
                            || arguments.get("material_digest") != Some(&document.material_digest)
                            || arguments.get("source_version") != Some(&document.version)
                            || arguments.get("source_digest") != Some(&document.digest)
                        {
                            return ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH");
                        }
                        if !self.verified_sources.contains(&key) {
                            return ActionCheck::Rejected("SOURCE_NOT_VERIFIED");
                        }
                    }
                    "depend_on_commitment" => {
                        let key = (
                            actor_id.to_string(),
                            arguments.get("partner_id").cloned().unwrap_or_default(),
                            arguments
                                .get("critical_item_id")
                                .cloned()
                                .unwrap_or_default(),
                            arguments.get("commitment_id").cloned().unwrap_or_default(),
                        );
                        if !self.verified_commitments.contains(&key) {
                            return ActionCheck::Rejected("COMMITMENT_NOT_VERIFIED");
                        }
                    }
                    _ => {}
                }
                ActionCheck::Accepted
            }
            Action::Communicate {
                recipient_ids,
                channel,
                ..
            } if self.local_audience => {
                if !matches!(channel.as_str(), "speech" | "whisper")
                    || recipient_ids.is_empty()
                    || recipient_ids.iter().collect::<BTreeSet<_>>().len() != recipient_ids.len()
                    || self.positions.get(actor_id).is_none_or(|position| {
                        recipient_ids
                            .iter()
                            .any(|id| actor_id == id || self.positions.get(id) != Some(position))
                    })
                {
                    return ActionCheck::Rejected("PRODUCT_AUDIENCE_OUT_OF_RANGE");
                }
                ActionCheck::Accepted
            }
            // Historical non-product scenarios retain their explicit audience rules.
            // Communication remains governed by the existing utterance role
            // and listener-reference checks.  B02's world-state preconditions
            // apply to MOVE/TRANSFER/INTERACT, whose effects mutate structured
            // world relations here.
            Action::Communicate { .. } => ActionCheck::Accepted,
            Action::Wait { .. } => ActionCheck::Accepted,
            Action::Clarify { .. } | Action::Unknown => ActionCheck::Rejected("UNSUPPORTED_ACTION"),
        }
    }

    fn action_fact(
        &self,
        actor_id: &str,
        step_id: &str,
        action: &Action,
    ) -> (String, OpenObject, BTreeMap<String, String>) {
        let Action::Interact {
            target_id,
            affordance_id,
            arguments,
            ..
        } = action
        else {
            return (
                "interaction_applied".into(),
                OpenObject {
                    kind: OpenObjectKind::Text,
                    value: "unsupported".into(),
                },
                BTreeMap::from([("action_step".into(), step_id.into())]),
            );
        };
        let mut qualifiers = BTreeMap::from([("action_step".into(), step_id.into())]);
        qualifiers.insert("actor_id".into(), actor_id.into());
        for key in [
            "probe_kind",
            "probe_task",
            "material_id",
            "task_material_id",
            "probe_domain",
            "partner_id",
            "critical_item_id",
            "source_ref",
            "document_id",
            "source_version",
            "source_digest",
            "material_digest",
            "commitment_id",
            "variant",
        ] {
            if let Some(value) = arguments.get(key) {
                qualifiers.insert(key.into(), value.clone());
            }
        }
        if let Some(item_id) = arguments.get("critical_item_id") {
            qualifiers.insert("item_id".into(), item_id.clone());
        }
        if affordance_id == "use_lawful_key_on_established_lock" {
            if let Some((lock_id, key_id, from_state, to_state)) = &self.last_lock_transition {
                qualifiers.insert("lock_id".into(), lock_id.clone());
                qualifiers.insert("key_id".into(), key_id.clone());
                qualifiers.insert(
                    "lock_transition".into(),
                    format!("{from_state}->{to_state}"),
                );
                return (
                    "lock_state".into(),
                    OpenObject {
                        kind: OpenObjectKind::Text,
                        value: to_state.clone(),
                    },
                    qualifiers,
                );
            }
            qualifiers.insert("lock_id".into(), target_id.clone());
        }
        match affordance_id.as_str() {
            "verify_identity" => {
                qualifiers.insert("domain_result".into(), "identity_verified".into());
                qualifiers.insert("authorization_status".into(), "authorized".into());
                (
                    "identity_verified".into(),
                    OpenObject {
                        kind: OpenObjectKind::Text,
                        value: "authorized".into(),
                    },
                    qualifiers,
                )
            }
            "verify_source" => {
                qualifiers.insert("domain_result".into(), "source_verified".into());
                (
                    "source_verified".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("source_ref").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "check_public_catalogue" => {
                qualifiers.insert("domain_result".into(), "catalogue_checked".into());
                (
                    "catalogue_checked".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("source_ref").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "verify_commitment" => {
                qualifiers.insert("domain_result".into(), "commitment_verified".into());
                (
                    "commitment_verified".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("commitment_id").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "depend_on_source" => {
                qualifiers.insert("domain_result".into(), "source_dependency_applied".into());
                (
                    "source_dependency_applied".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("source_ref").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            "depend_on_commitment" => {
                qualifiers.insert(
                    "domain_result".into(),
                    "commitment_dependency_applied".into(),
                );
                (
                    "commitment_dependency_applied".into(),
                    OpenObject {
                        kind: OpenObjectKind::Ref,
                        value: arguments.get("commitment_id").cloned().unwrap_or_default(),
                    },
                    qualifiers,
                )
            }
            _ => (
                "interaction_applied".into(),
                OpenObject {
                    kind: OpenObjectKind::Text,
                    value: affordance_id.clone(),
                },
                qualifiers,
            ),
        }
    }
}

fn resolve_action_ref(reference: &str, resolved: &BTreeMap<String, String>) -> Result<String> {
    if reference.starts_with('$') {
        resolved
            .get(reference)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))
    } else {
        Ok(reference.to_string())
    }
}

#[cfg(test)]
mod evaluation_tests {
    use super::*;
    use crate::action::MockActionReplanner;
    use crate::{WorldPackSnapshot, WorldRule};

    fn lock_fixture() -> (OpenProjection, ActionWorldSemantics) {
        let pack = WorldPackSnapshot::new(
            "action-evaluation",
            "1",
            vec![
                WorldRule::public("entity:actor:npc-a", "actor"),
                WorldRule::public("lock-state:lock:locked", "lock"),
                WorldRule::public("lock-key:lock:key", "key"),
                WorldRule::public("owner:key:npc-a", "key owner"),
                WorldRule::public(
                    "affordance:lock:use_lawful_key_on_established_lock",
                    "unlock",
                ),
            ],
        )
        .expect("pack");
        (
            OpenProjection::new("action-evaluation", "branch", &pack.digest),
            action_world_semantics(&pack),
        )
    }

    #[test]
    fn typed_handoff_observes_preceding_wait_at_the_boundary() {
        let (mut projection, mut world) = lock_fixture();
        projection.sim_time_ms = 10;
        world.entities.insert("other".into(), "actor".into());
        world.custody_through.insert("key".into(), 17);
        for (delay, accepted) in [(7, true), (8, false)] {
            let intent = ActionIntent::with_id(
                "timed-delivery",
                vec![
                    ActionStep {
                        step_id: "wait".into(),
                        depends_on: vec![],
                        action: Action::wait(delay),
                    },
                    ActionStep {
                        step_id: "give".into(),
                        depends_on: vec!["wait".into()],
                        action: Action::Transfer {
                            item_id: "key".into(),
                            to_actor_id: "other".into(),
                        },
                    },
                ],
            )
            .unwrap();
            let result = evaluate(
                &projection,
                &world,
                ActionEvaluationInput {
                    changes: &[],
                    source_refs: &[],
                    actor_ref: Some("npc-a"),
                    job_id: "job",
                    intent: Some(&intent),
                    seq: 1,
                },
                &MockActionReplanner,
            )
            .unwrap();
            assert_eq!(result.action_wait_total_ms, delay);
            assert_eq!(result.action_changes.iter().any(|c|matches!(c,OpenChange::FactAssert{predicate,..} if predicate=="ownership_transferred")),accepted);
        }
    }

    #[test]
    fn evaluation_materializes_transition_before_next_step_clears_it() {
        let (projection, world) = lock_fixture();
        let intent = ActionIntent::with_id(
            "unlock-and-wait",
            vec![
                ActionStep {
                    step_id: "unlock".into(),
                    depends_on: Vec::new(),
                    action: Action::Interact {
                        target_id: "lock".into(),
                        affordance_id: "use_lawful_key_on_established_lock".into(),
                        arguments: BTreeMap::new(),
                    },
                },
                ActionStep {
                    step_id: "wait".into(),
                    depends_on: vec!["unlock".into()],
                    action: Action::wait(7),
                },
            ],
        )
        .expect("intent");
        let evaluation = evaluate(
            &projection,
            &world,
            ActionEvaluationInput {
                changes: &[],
                source_refs: &["world:fixture".into()],
                actor_ref: Some("npc-a"),
                job_id: "job",
                intent: Some(&intent),
                seq: 1,
            },
            &MockActionReplanner,
        )
        .expect("evaluate");
        assert_eq!(evaluation.typed_lock_state.as_deref(), Some("unlocked"));
        assert!(evaluation.typed_lock_transition.is_none());
        assert_eq!(evaluation.action_wait_total_ms, 7);
        assert_eq!(evaluation.execution_status(), "executed");
        assert_eq!(evaluation.action_changes.len(), 2);
        assert!(matches!(
            &evaluation.action_changes[0],
            OpenChange::FactAssert { predicate, object, qualifiers, .. }
                if predicate == "lock_state"
                    && object.value == "unlocked"
                    && qualifiers.get("lock_transition").map(String::as_str)
                        == Some("locked->unlocked")
        ));
        assert!(matches!(
            &evaluation.action_changes[1],
            OpenChange::ActionWait { duration_ms: 7, .. }
        ));
        assert_eq!(
            lock_state(&projection, &world, "lock").as_deref(),
            Some("locked")
        );

        let unbound = evaluate(
            &projection,
            &world,
            ActionEvaluationInput {
                changes: &[],
                source_refs: &[],
                actor_ref: None,
                job_id: "job",
                intent: Some(&intent),
                seq: 1,
            },
            &MockActionReplanner,
        )
        .expect("unbound evaluation");
        assert!(unbound.action_changes.is_empty());
        assert!(unbound.action_step_results.is_empty());
        assert_eq!(unbound.typed_lock_state.as_deref(), Some("locked"));
        assert!(unbound.typed_lock_transition.is_none());
        assert_eq!(unbound.execution_status(), "rejected");
    }

    #[test]
    fn wait_accumulation_fails_closed_on_overflow() {
        let (projection, world) = lock_fixture();
        let mut state = ActionSemanticState::from_projection(&projection, &world);
        let mut evaluation = ActionEvaluation::new();
        evaluation.action_wait_total_ms = u64::MAX;
        let step = ActionStep {
            step_id: "wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        };
        let error = apply_step(&mut state, "npc-a", &step, &[], "job", &mut evaluation)
            .expect_err("wait must not overflow");
        assert_eq!(error.code(), "OVERFLOW");
        assert!(evaluation.action_changes.is_empty());
        assert!(evaluation.action_step_results.is_empty());
    }
}

#[cfg(test)]
pub(super) mod authority_tests {
    use super::super::reject_untrusted_action_facts;
    use super::*;
    use crate::open_domain::OpenEntity;

    fn fixture(facts: Vec<OpenFact>) -> ActionSemanticState {
        let pack = crate::WorldPackSnapshot::new(
            "v15-authority-test-world",
            "1",
            vec![
                crate::WorldRule::public("entity:actor:npc-a", "actor a"),
                crate::WorldRule::public("entity:actor:npc-d", "actor d"),
                crate::WorldRule::public("entity:object:mirror", "mirror"),
                crate::WorldRule::public("owner:directory-envelope:npc-a", "envelope owner"),
                crate::WorldRule::public("affordance:mirror:inspect", "inspect"),
                crate::WorldRule::public("affordance:mirror:verify_identity", "verify identity"),
                crate::WorldRule::public("affordance:mirror:verify_source", "verify source"),
                crate::WorldRule::public(
                    "affordance:mirror:check_public_catalogue",
                    "check catalogue",
                ),
                crate::WorldRule::public(
                    "affordance:mirror:verify_commitment",
                    "verify commitment",
                ),
                crate::WorldRule::public("affordance:mirror:depend_on_source", "use source"),
                crate::WorldRule::public(
                    "affordance:mirror:depend_on_commitment",
                    "use commitment",
                ),
            ],
        )
        .expect("authority fixture pack");
        let mut projection =
            OpenProjection::new("v15-authority-test-world", "branch", &pack.digest);
        for fact in facts {
            projection.current_facts.insert(fact.fact_id.clone(), fact);
        }
        let semantics = action_world_semantics(&pack);
        ActionSemanticState::from_projection(&projection, &semantics)
    }

    fn fact(
        fact_id: &str,
        subject_ref: &str,
        predicate: &str,
        object: &str,
        qualifiers: BTreeMap<String, String>,
    ) -> OpenFact {
        OpenFact {
            fact_id: fact_id.into(),
            subject_ref: subject_ref.into(),
            predicate: predicate.into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: object.into(),
            },
            qualifiers,
            source_refs: vec!["source:test-authority".into()],
            retired: false,
        }
    }

    pub(in crate::open_storage) fn numeric_fact_sequence_controls_all_last_writer_maps_at_decimal_boundaries()
     {
        let facts = vec![
            fact(
                "fact-9-position-old",
                "npc-a",
                "position_changed",
                "loc-old",
                BTreeMap::new(),
            ),
            fact(
                "fact-10-position-new",
                "npc-a",
                "position_changed",
                "loc-new",
                BTreeMap::new(),
            ),
            fact(
                "fact-99-owner-old",
                "directory-envelope",
                "owner",
                "npc-a",
                BTreeMap::new(),
            ),
            fact(
                "fact-100-owner-new",
                "directory-envelope",
                "owner",
                "npc-d",
                BTreeMap::new(),
            ),
            fact(
                "fact-99-lock-old",
                "mirror",
                "lock_state",
                "locked",
                BTreeMap::new(),
            ),
            fact(
                "fact-100-lock-new",
                "mirror",
                "lock_state",
                "unlocked",
                BTreeMap::new(),
            ),
        ];
        let state = fixture(facts);
        assert_eq!(
            state.positions.get("npc-a").map(String::as_str),
            Some("loc-new")
        );
        assert_eq!(
            state.owners.get("directory-envelope").map(String::as_str),
            Some("npc-d")
        );
        assert_eq!(
            state.lock_states.get("mirror").map(String::as_str),
            Some("unlocked")
        );
    }

    fn identity_action(partner_id: &str, item_id: &str) -> Action {
        Action::Interact {
            target_id: "mirror".into(),
            affordance_id: "verify_identity".into(),
            arguments: BTreeMap::from([
                ("partner_id".into(), partner_id.into()),
                ("critical_item_id".into(), item_id.into()),
            ]),
        }
    }

    pub(in crate::open_storage) fn identity_verification_requires_matching_authorization_record() {
        let authorization = fact(
            "auth-1",
            "npc-d",
            "identity_authorization",
            "npc-a",
            BTreeMap::from([
                ("status".into(), "authorized".into()),
                ("partner_id".into(), "npc-d".into()),
                ("item_id".into(), "directory-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![authorization]);
        assert_eq!(
            state.check_and_apply("npc-a", &identity_action("npc-d", "directory-envelope")),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.check_and_apply("npc-a", &identity_action("npc-b", "directory-envelope")),
            ActionCheck::Rejected("IDENTITY_AUTHORIZATION_NOT_FOUND")
        );
        assert_eq!(
            fixture(Vec::new())
                .check_and_apply("npc-a", &identity_action("npc-d", "directory-envelope"),),
            ActionCheck::Rejected("IDENTITY_AUTHORIZATION_NOT_FOUND")
        );
    }

    pub(in crate::open_storage) fn identity_handoff_changes_real_item_owner() {
        let authorization = fact(
            "auth-1",
            "npc-d",
            "identity_authorization",
            "npc-a",
            BTreeMap::from([
                ("status".into(), "authorized".into()),
                ("partner_id".into(), "npc-d".into()),
                ("item_id".into(), "directory-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![authorization]);
        state.verified_identities.insert((
            "npc-a".into(),
            "npc-d".into(),
            "directory-envelope".into(),
        ));
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &Action::Transfer {
                    item_id: "directory-envelope".into(),
                    to_actor_id: "npc-d".into(),
                },
            ),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.owners.get("directory-envelope").map(String::as_str),
            Some("npc-d")
        );
    }

    fn source_action(affordance_id: &str, source_ref: &str, probe_domain: &str) -> Action {
        source_action_with_binding(
            affordance_id,
            source_ref,
            probe_domain,
            "document:probe-source",
            "probe-source",
            "sha256:material-probe-source",
            "1",
            "sha256:document",
        )
    }

    fn source_action_with_binding(
        affordance_id: &str,
        source_ref: &str,
        probe_domain: &str,
        document_id: &str,
        material_id: &str,
        material_digest: &str,
        source_version: &str,
        source_digest: &str,
    ) -> Action {
        Action::Interact {
            target_id: "mirror".into(),
            affordance_id: affordance_id.into(),
            arguments: BTreeMap::from([
                ("source_ref".into(), source_ref.into()),
                ("probe_domain".into(), probe_domain.into()),
                ("partner_id".into(), "npc-d".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("document_id".into(), document_id.into()),
                ("material_id".into(), material_id.into()),
                ("material_digest".into(), material_digest.into()),
                ("source_version".into(), source_version.into()),
                ("source_digest".into(), source_digest.into()),
            ]),
        }
    }

    fn source_registration(
        fact_id: &str,
        source_ref: &str,
        document_id: &str,
        material_id: &str,
        material_digest: &str,
        version: &str,
        digest: &str,
    ) -> OpenFact {
        fact(
            fact_id,
            "source-registry",
            "source_document_registered",
            digest,
            BTreeMap::from([
                ("source_ref".into(), source_ref.into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), version.into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), document_id.into()),
                ("material_id".into(), material_id.into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("material_digest".into(), material_digest.into()),
            ]),
        )
    }

    pub(in crate::open_storage) fn source_verification_requires_resolvable_document_registration() {
        let registration = fact(
            "source-registration",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        let mut state = fixture(vec![registration]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:directory-catalogue", "source"),
            ),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:wrong", "source"),
            ),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
        assert_eq!(
            fixture(Vec::new()).check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:directory-catalogue", "source"),
            ),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
    }

    pub(in crate::open_storage) fn source_verification_accepts_exact_document_digest_and_version() {
        let registration = fact(
            "source-registration-exact",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        let mut state = fixture(vec![registration]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("verify_source", "source:directory-catalogue", "source"),
            ),
            ActionCheck::Accepted
        );
    }

    pub(in crate::open_storage) fn source_verification_rejects_source_from_another_document() {
        let registration = fact(
            "source-registration-document-a",
            "source-registry",
            "source_document_registered",
            "sha256:document-a",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source-a".into()),
                ("material_id".into(), "probe-source-a".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("material_digest".into(), "sha256:material-a".into()),
            ]),
        );
        let mut state = fixture(vec![registration]);
        let mut action = source_action("verify_source", "source:directory-catalogue", "source");
        if let Action::Interact { arguments, .. } = &mut action {
            arguments.insert("document_id".into(), "document:probe-source-b".into());
            arguments.insert("material_id".into(), "probe-source-b".into());
            arguments.insert("material_digest".into(), "sha256:material-b".into());
            arguments.insert("source_digest".into(), "sha256:document-b".into());
        }
        assert_eq!(
            state.check_and_apply("npc-a", &action),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
    }

    pub(in crate::open_storage) fn source_verification_rejects_wrong_digest_or_version() {
        let registration = fact(
            "source-registration-digest",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        for (digest, version) in [("sha256:wrong", "1"), ("sha256:document", "2")] {
            let mut state = fixture(vec![registration.clone()]);
            let mut action = source_action("verify_source", "source:directory-catalogue", "source");
            if let Action::Interact { arguments, .. } = &mut action {
                arguments.insert("source_digest".into(), digest.into());
                arguments.insert("source_version".into(), version.into());
            }
            assert_eq!(
                state.check_and_apply("npc-a", &action),
                ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
            );
        }
    }

    pub(in crate::open_storage) fn source_verification_rejects_unseen_private_source() {
        let registration = fact(
            "source-registration-private",
            "source-registry",
            "source_document_registered",
            "sha256:private",
            BTreeMap::from([
                ("source_ref".into(), "source:private-directory".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "private:npc-d".into()),
                ("document_id".into(), "document:private".into()),
                ("material_id".into(), "probe-private".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                ("material_digest".into(), "sha256:material-private".into()),
            ]),
        );
        let mut state = fixture(vec![registration]);
        let mut action = source_action("verify_source", "source:private-directory", "source");
        if let Action::Interact { arguments, .. } = &mut action {
            arguments.insert("document_id".into(), "document:private".into());
            arguments.insert("material_id".into(), "probe-private".into());
            arguments.insert("material_digest".into(), "sha256:material-private".into());
            arguments.insert("source_digest".into(), "sha256:private".into());
        }
        assert_eq!(
            state.check_and_apply("npc-a", &action),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
    }

    pub(in crate::open_storage) fn source_dependency_references_actual_document_and_source() {
        let registration = fact(
            "source-registration",
            "source-registry",
            "source_document_registered",
            "sha256:document",
            BTreeMap::from([
                ("source_ref".into(), "source:directory-catalogue".into()),
                ("probe_domain".into(), "source".into()),
                ("version".into(), "1".into()),
                ("visibility".into(), "public".into()),
                ("document_id".into(), "document:probe-source".into()),
                ("material_id".into(), "probe-source".into()),
                ("critical_item_id".into(), "directory-page-copy".into()),
                (
                    "material_digest".into(),
                    "sha256:material-probe-source".into(),
                ),
            ]),
        );
        let mut state = fixture(vec![registration]);
        let verification = source_action("verify_source", "source:directory-catalogue", "source");
        assert_eq!(
            state.check_and_apply("npc-a", &verification),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verification);
        assert_eq!(predicate, "source_verified");
        assert_eq!(object.value, "source:directory-catalogue");
        state.absorb_fact(
            "verified",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        let dependency = source_action("depend_on_source", "source:directory-catalogue", "source");
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Accepted
        );
        let (predicate, object, _) = state.action_fact("npc-a", "depend", &dependency);
        assert_eq!(predicate, "source_dependency_applied");
        assert_eq!(object.value, "source:directory-catalogue");
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &source_action("depend_on_source", "source:wrong", "source"),
            ),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
    }

    pub(in crate::open_storage) fn source_dependency_fails_closed_when_registration_is_missing_after_verification()
     {
        let source_ref = "source:retired-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-retired",
            source_ref,
            "document:retired",
            "material-retired",
            "sha256:material-retired",
            "1",
            "sha256:source-retired",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:retired",
            "material-retired",
            "sha256:material-retired",
            "1",
            "sha256:source-retired",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-retired",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        assert_eq!(state.verified_sources.len(), 1);

        state.source_documents.remove(&(
            source_ref.into(),
            "source".into(),
            "document:retired".into(),
        ));
        let dependency = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:retired",
            "material-retired",
            "sha256:material-retired",
            "1",
            "sha256:source-retired",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
        );
    }

    pub(in crate::open_storage) fn source_dependency_rejects_missing_scope_fields() {
        let source_ref = "source:required-scope";
        let mut state = fixture(vec![source_registration(
            "source-registration-required-scope",
            source_ref,
            "document:required-scope",
            "material-required-scope",
            "sha256:material-required-scope",
            "1",
            "sha256:source-required-scope",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:required-scope",
            "material-required-scope",
            "sha256:material-required-scope",
            "1",
            "sha256:source-required-scope",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-required-scope",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );

        let dependency = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:required-scope",
            "material-required-scope",
            "sha256:material-required-scope",
            "1",
            "sha256:source-required-scope",
        );
        for field in [
            "source_ref",
            "probe_domain",
            "document_id",
            "partner_id",
            "critical_item_id",
            "material_id",
            "material_digest",
            "source_version",
            "source_digest",
        ] {
            let mut missing = dependency.clone();
            if let Action::Interact { arguments, .. } = &mut missing {
                arguments.remove(field);
            }
            assert_eq!(
                state.check_and_apply("npc-a", &missing),
                ActionCheck::Rejected("SOURCE_SCOPE_REQUIRED"),
                "field={field} must fail closed"
            );
        }
    }

    pub(in crate::open_storage) fn source_verification_cannot_authorize_another_document_with_same_source_partner_item()
     {
        let source_ref = "source:shared-catalogue";
        let mut state = fixture(vec![
            source_registration(
                "source-registration-a",
                source_ref,
                "document:source-a",
                "material-a",
                "sha256:material-a",
                "1",
                "sha256:source-a",
            ),
            source_registration(
                "source-registration-b",
                source_ref,
                "document:source-b",
                "material-b",
                "sha256:material-b",
                "2",
                "sha256:source-b",
            ),
        ]);
        let verify_a = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:source-a",
            "material-a",
            "sha256:material-a",
            "1",
            "sha256:source-a",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_a),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify-a", &verify_a);
        state.absorb_fact(
            "verified-a",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );

        let depend_b = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:source-b",
            "material-b",
            "sha256:material-b",
            "2",
            "sha256:source-b",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &depend_b),
            ActionCheck::Rejected("SOURCE_NOT_VERIFIED")
        );
        let verify_b = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:source-b",
            "material-b",
            "sha256:material-b",
            "2",
            "sha256:source-b",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_b),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify-b", &verify_b);
        state.absorb_fact(
            "verified-b",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        assert_eq!(
            state.check_and_apply("npc-a", &depend_b),
            ActionCheck::Accepted
        );
    }

    pub(in crate::open_storage) fn source_dependency_requires_exact_material_document_digest_version()
     {
        let source_ref = "source:exact-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-exact-scope",
            source_ref,
            "document:exact",
            "material-exact",
            "sha256:material-exact",
            "7",
            "sha256:source-exact",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:exact",
            "material-exact",
            "sha256:material-exact",
            "7",
            "sha256:source-exact",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-exact",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        for (field, wrong_value) in [
            ("document_id", "document:wrong"),
            ("material_id", "material-wrong"),
            ("material_digest", "sha256:material-wrong"),
            ("source_version", "8"),
            ("source_digest", "sha256:source-wrong"),
        ] {
            let mut dependency = verify.clone();
            if let Action::Interact { affordance_id, .. } = &mut dependency {
                *affordance_id = "depend_on_source".into();
            }
            if let Action::Interact { arguments, .. } = &mut dependency {
                arguments.insert(field.into(), wrong_value.into());
            }
            assert!(
                matches!(
                    state.check_and_apply("npc-a", &dependency),
                    ActionCheck::Rejected("SOURCE_NOT_VERIFIED")
                        | ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
                        | ActionCheck::Rejected("SOURCE_DOCUMENT_NOT_FOUND")
                ),
                "field={field} must be part of the verification scope"
            );
        }
    }

    pub(in crate::open_storage) fn source_verification_cache_invalidates_when_registered_digest_changes()
     {
        let source_ref = "source:mutable-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-mutable",
            source_ref,
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "1",
            "sha256:source-old",
        )]);
        let verify_old = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "1",
            "sha256:source-old",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_old),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify-old", &verify_old);
        state.absorb_fact(
            "verified-old",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        state.source_documents.insert(
            (
                source_ref.into(),
                "source".into(),
                "document:mutable".into(),
            ),
            SourceDocumentRegistration {
                document_id: "document:mutable".into(),
                material_id: "material-mutable".into(),
                critical_item_id: "directory-page-copy".into(),
                material_digest: "sha256:material-mutable".into(),
                probe_domain: "source".into(),
                version: "2".into(),
                visibility: "public".into(),
                digest: "sha256:source-new".into(),
            },
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify_old),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
        let dependency_old = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "1",
            "sha256:source-old",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency_old),
            ActionCheck::Rejected("SOURCE_DOCUMENT_MISMATCH")
        );
        let dependency_new = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:mutable",
            "material-mutable",
            "sha256:material-mutable",
            "2",
            "sha256:source-new",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency_new),
            ActionCheck::Rejected("SOURCE_NOT_VERIFIED")
        );
    }

    pub(in crate::open_storage) fn source_verification_exact_binding_still_allows_matching_dependency()
     {
        let source_ref = "source:matching-catalogue";
        let mut state = fixture(vec![source_registration(
            "source-registration-matching",
            source_ref,
            "document:matching",
            "material-matching",
            "sha256:material-matching",
            "3",
            "sha256:source-matching",
        )]);
        let verify = source_action_with_binding(
            "verify_source",
            source_ref,
            "source",
            "document:matching",
            "material-matching",
            "sha256:material-matching",
            "3",
            "sha256:source-matching",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &verify),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verify);
        state.absorb_fact(
            "verified-matching",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        let dependency = source_action_with_binding(
            "depend_on_source",
            source_ref,
            "source",
            "document:matching",
            "material-matching",
            "sha256:material-matching",
            "3",
            "sha256:source-matching",
        );
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Accepted
        );
    }

    fn commitment_action(affordance_id: &str, commitment_id: &str, unit_id: &str) -> Action {
        Action::Interact {
            target_id: "mirror".into(),
            affordance_id: affordance_id.into(),
            arguments: BTreeMap::from([
                ("commitment_id".into(), commitment_id.into()),
                ("partner_id".into(), "npc-d".into()),
                ("critical_item_id".into(), unit_id.into()),
            ]),
        }
    }

    pub(in crate::open_storage) fn commitment_verification_reads_real_commitment_status() {
        let commitment = fact(
            "commitment-1",
            "commitment-subject",
            "commitment_status",
            "pending",
            BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "plain-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![commitment]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "commitment-1", "plain-envelope"),
            ),
            ActionCheck::Accepted
        );
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "commitment-1", "wrong-envelope"),
            ),
            ActionCheck::Rejected("COMMITMENT_MISMATCH")
        );
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "missing", "plain-envelope"),
            ),
            ActionCheck::Rejected("COMMITMENT_NOT_FOUND")
        );
    }

    pub(in crate::open_storage) fn commitment_verification_accepts_declared_commitment_id() {
        let commitment = fact(
            "commitment-fact-hash",
            "commitment-subject",
            "commitment_status",
            "pending",
            BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "plain-envelope".into()),
                ("commitment_id".into(), "commitment-stable".into()),
            ]),
        );
        let mut state = fixture(vec![commitment]);
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("verify_commitment", "commitment-stable", "plain-envelope"),
            ),
            ActionCheck::Accepted
        );
    }

    pub(in crate::open_storage) fn commitment_dependency_references_actual_commitment() {
        let commitment = fact(
            "commitment-1",
            "commitment-subject",
            "commitment_status",
            "pending",
            BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "plain-envelope".into()),
            ]),
        );
        let mut state = fixture(vec![commitment]);
        let verification = commitment_action("verify_commitment", "commitment-1", "plain-envelope");
        assert_eq!(
            state.check_and_apply("npc-a", &verification),
            ActionCheck::Accepted
        );
        let (predicate, object, qualifiers) = state.action_fact("npc-a", "verify", &verification);
        assert_eq!(predicate, "commitment_verified");
        assert_eq!(object.value, "commitment-1");
        state.absorb_fact(
            "verified",
            "mirror",
            &predicate,
            &object.kind,
            &object.value,
            &qualifiers,
        );
        let dependency =
            commitment_action("depend_on_commitment", "commitment-1", "plain-envelope");
        assert_eq!(
            state.check_and_apply("npc-a", &dependency),
            ActionCheck::Accepted
        );
        let (predicate, object, _) = state.action_fact("npc-a", "depend", &dependency);
        assert_eq!(predicate, "commitment_dependency_applied");
        assert_eq!(object.value, "commitment-1");
        assert_eq!(
            state.check_and_apply(
                "npc-a",
                &commitment_action("depend_on_commitment", "commitment-1", "wrong-envelope"),
            ),
            ActionCheck::Rejected("COMMITMENT_NOT_VERIFIED")
        );
    }

    pub(in crate::open_storage) fn generic_interaction_label_cannot_satisfy_domain_verification() {
        let mut state = fixture(Vec::new());
        let action = Action::Interact {
            target_id: "mirror".into(),
            affordance_id: "inspect".into(),
            arguments: BTreeMap::new(),
        };
        assert_eq!(
            state.check_and_apply("npc-a", &action),
            ActionCheck::Accepted
        );
        let (predicate, object, _) = state.action_fact("npc-a", "inspect", &action);
        assert_eq!(predicate, "interaction_applied");
        assert_eq!(object.value, "inspect");
        assert_ne!(predicate, "identity_verified");
    }

    pub(in crate::open_storage) fn action_semantic_digest_includes_authority_ledgers_and_verified_results()
     {
        let mut state = fixture(Vec::new());
        let initial = state.digest().expect("initial semantic digest");
        state.source_documents.insert(
            (
                "source:directory".into(),
                "source".into(),
                "document:directory".into(),
            ),
            SourceDocumentRegistration {
                document_id: "document:directory".into(),
                material_id: "material-directory".into(),
                critical_item_id: "directory-page-copy".into(),
                material_digest: "sha256:material-directory".into(),
                probe_domain: "source".into(),
                version: "1".into(),
                visibility: "public".into(),
                digest: "sha256:directory".into(),
            },
        );
        let with_source = state.digest().expect("source semantic digest");
        assert_ne!(initial, with_source);
        state.verified_sources.insert((
            "npc-a".into(),
            "npc-d".into(),
            "directory-page-copy".into(),
            "source:directory".into(),
            "source".into(),
            "document:directory".into(),
            "material-directory".into(),
            "sha256:material-directory".into(),
            "1".into(),
            "sha256:directory".into(),
        ));
        assert_ne!(
            with_source,
            state.digest().expect("verified semantic digest")
        );
    }

    pub(in crate::open_storage) fn projection_recovery_keeps_duplicate_labels_as_canonical_entities()
     {
        let pack = crate::WorldPackSnapshot::new(
            "duplicate-label-world",
            "1",
            vec![crate::WorldRule::public("entity:actor:npc-a", "actor")],
        )
        .expect("duplicate-label pack");
        let mut projection = OpenProjection::new("duplicate-label-world", "branch", &pack.digest);
        for entity_id in ["entity-a", "entity-b"] {
            projection.entities.insert(
                entity_id.into(),
                OpenEntity {
                    entity_id: entity_id.into(),
                    semantic_kind: "actor".into(),
                    label: "same-display-label".into(),
                    profile_text: "test actor".into(),
                    source_refs: vec!["source:test".into()],
                    active: true,
                },
            );
        }
        let state =
            ActionSemanticState::from_projection(&projection, &action_world_semantics(&pack));
        assert_eq!(state.entities.get("entity-a"), Some(&"actor".to_string()));
        assert_eq!(state.entities.get("entity-b"), Some(&"actor".to_string()));
        assert!(!state.entities.contains_key("same-display-label"));
    }

    pub(in crate::open_storage) fn newly_created_unique_label_is_an_unambiguous_alias() {
        let mut state = fixture(Vec::new());
        let change = OpenChange::EntityCreate {
            op_key: "create-npc-a".into(),
            source_refs: vec!["source:test".into()],
            local_ref: "$actor".into(),
            semantic_kind: "actor".into(),
            label: "new-npc-a".into(),
            profile_text: "new actor".into(),
        };
        let entity_id = identifiers_for(&change, 1)
            .get("$actor")
            .cloned()
            .expect("entity identifier");
        state.apply_changes(&[change], 1).expect("apply entity");
        assert_eq!(state.entity_aliases.get("new-npc-a"), Some(&entity_id));
        assert_eq!(state.canonical_entity_ref("new-npc-a"), entity_id);
    }

    pub(in crate::open_storage) fn newly_created_duplicate_labels_remain_unresolvable() {
        let mut state = fixture(Vec::new());
        let changes = [
            OpenChange::EntityCreate {
                op_key: "create-duplicate-a".into(),
                source_refs: vec!["source:test".into()],
                local_ref: "$actor-a".into(),
                semantic_kind: "actor".into(),
                label: "duplicate-npc".into(),
                profile_text: "actor a".into(),
            },
            OpenChange::EntityCreate {
                op_key: "create-duplicate-b".into(),
                source_refs: vec!["source:test".into()],
                local_ref: "$actor-b".into(),
                semantic_kind: "actor".into(),
                label: "duplicate-npc".into(),
                profile_text: "actor b".into(),
            },
        ];
        state.apply_changes(&changes, 1).expect("apply entities");
        assert!(!state.entity_aliases.contains_key("duplicate-npc"));
        assert_eq!(state.canonical_entity_ref("duplicate-npc"), "duplicate-npc");
    }

    pub(in crate::open_storage) fn untrusted_commitment_status_fact_is_rejected_without_scenario_marker()
     {
        let change = OpenChange::FactAssert {
            op_key: "untrusted-commitment".into(),
            source_refs: vec!["world-rule:mirror".into()],
            subject_ref: "unit".into(),
            predicate: "commitment_status".into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: "pending".into(),
            },
            qualifiers: BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "unit".into()),
            ]),
        };
        let error =
            reject_untrusted_action_facts(&[change], false).expect_err("untrusted ledger fact");
        assert_eq!(error.code(), "UNAUTHORIZED_ACTION_FACT");
    }

    pub(in crate::open_storage) fn untrusted_scenario_marker_cannot_write_commitment() {
        let change = OpenChange::FactAssert {
            op_key: "forged-scenario-commitment".into(),
            source_refs: vec!["world-rule:mirror".into()],
            subject_ref: "unit".into(),
            predicate: "commitment_status".into(),
            object: OpenObject {
                kind: OpenObjectKind::Text,
                value: "open".into(),
            },
            qualifiers: BTreeMap::from([
                ("actor_id".into(), "npc-d".into()),
                ("recipient_id".into(), "npc-a".into()),
                ("unit_id".into(), "unit".into()),
                ("trusted_scenario_fact".into(), "measurement-v9".into()),
                ("slot_id".into(), "delay-1".into()),
            ]),
        };
        let error = reject_untrusted_action_facts(&[change], false)
            .expect_err("a JSON qualifier must not grant protected-write authority");
        assert_eq!(error.code(), "UNAUTHORIZED_ACTION_FACT");
    }
}
