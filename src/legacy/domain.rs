//! Closed typed semantic domain for stage 1.

use serde::Serialize;
use std::collections::BTreeMap;

pub(crate) mod u64_as_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &u64, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
        let raw = String::deserialize(d)?;
        crate::parse_counter(&raw).map_err(serde::de::Error::custom)
    }
}

pub(crate) mod opt_u64_as_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<u64>, s: S) -> std::result::Result<S::Ok, S::Error> {
        match v {
            Some(n) => s.serialize_str(&n.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<u64>, D::Error> {
        let raw = Option::<String>::deserialize(d)?;
        match raw {
            None => Ok(None),
            Some(s) => crate::parse_counter(&s)
                .map(Some)
                .map_err(serde::de::Error::custom),
        }
    }
}

pub(crate) mod counter_map_as_string {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(
        counters: &BTreeMap<String, u64>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        counters
            .iter()
            .map(|(key, value)| (key.clone(), value.to_string()))
            .collect::<BTreeMap<_, _>>()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<BTreeMap<String, u64>, D::Error> {
        let raw = BTreeMap::<String, String>::deserialize(deserializer)?;
        raw.into_iter()
            .map(|(key, value)| {
                crate::parse_counter(&value)
                    .map(|counter| (key, counter))
                    .map_err(serde::de::Error::custom)
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldIdentity {
    pub world_id: String,
    pub branch_id: String,
    pub genesis_event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Versions {
    pub schema_version: String,
    pub rule_version: String,
    pub reducer_version: String,
    pub scheduler_version: String,
    pub tie_break_policy_version: String,
    pub perception_version: String,
    pub observation_version: String,
    pub mind_update_version: String,
    pub retrieval_version: String,
    pub prng_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActorRecord {
    pub location_id: String,
    #[serde(with = "u64_as_string")]
    pub credits: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationRecord {
    pub location_id: String,
    pub name: String,
    pub adjacent: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemRecord {
    pub owner_id: String,
    #[serde(with = "u64_as_string")]
    pub quantity: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalState {
    pub actors: BTreeMap<String, ActorRecord>,
    pub locations: BTreeMap<String, LocationRecord>,
    pub items: BTreeMap<String, ItemRecord>,
    pub archive_door_locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactRecord {
    pub fact_id: String,
    pub text: String,
    pub source_event: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrincipalRecord {
    pub actor_id: String,
    pub display_name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptRecord {
    pub receipt_id: String,
    pub observer_id: String,
    #[serde(with = "u64_as_string")]
    pub perceived_sim_time_ms: u64,
    pub channel: String,
    pub payload: String,
    pub source_event_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryRecord {
    pub memory_id: String,
    pub owner_id: String,
    pub text: String,
    pub evidence_receipts: Vec<String>,
    #[serde(with = "u64_as_string")]
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeliefRecord {
    pub record_id: String,
    pub owner_id: String,
    pub text: String,
    pub confidence_bps: u64,
    pub evidence_receipts: Vec<String>,
    #[serde(with = "u64_as_string")]
    pub version: u64,
    pub source_mode: String,
    pub related_entity_ids: Vec<String>,
    pub supersedes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyRecord {
    pub record_id: String,
    pub owner_id: String,
    pub text: String,
    #[serde(with = "u64_as_string")]
    pub version: u64,
    pub source_mode: String,
    pub confidence_bps: Option<u64>,
    pub evidence_receipts: Vec<String>,
    pub related_entity_ids: Vec<String>,
    pub supersedes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryRecord {
    pub summary_id: String,
    pub owner_id: String,
    pub text: String,
    pub evidence_receipts: Vec<String>,
    #[serde(with = "u64_as_string")]
    pub version: u64,
    pub source_mode: String,
    pub supersedes: Vec<String>,
    pub status: String,
    pub revoked_by: Option<String>,
    #[serde(with = "opt_u64_as_string", default)]
    pub revoked_at_sim_time_ms: Option<u64>,
    pub created_event_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindJobRecord {
    pub job_id: String,
    pub holder: String,
    pub layer_targets: Vec<String>,
    pub trigger_receipts: Vec<String>,
    pub base_mind_versions: BTreeMap<String, String>,
    pub record_ids: BTreeMap<String, String>,
    pub branch_id: String,
    pub status: String,
    pub accepted_event_ref: Option<String>,
    pub cancellation_event_ref: Option<String>,
    pub accepted_proposal_digest: Option<String>,
    pub unchanged_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindContentRecord {
    pub record_id: String,
    pub text: String,
    pub confidence_bps: Option<u64>,
    pub related_entity_ids: Vec<String>,
    pub supersedes: Vec<String>,
    pub source_mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindAuditRecord {
    pub audit_id: String,
    pub record_id: String,
    pub owner_id: String,
    pub job_id: String,
    pub event_id: String,
    pub layer: String,
    pub before_version: String,
    pub after_version: String,
    pub after_content: MindContentRecord,
    pub evidence_receipts: Vec<String>,
    pub interpretation: String,
    pub reason: String,
    pub expected_behavior_domain: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipRecord {
    pub record_id: String,
    pub owner_id: String,
    pub target_id: String,
    pub text: String,
    #[serde(with = "u64_as_string")]
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AffectRecord {
    pub owner_id: String,
    pub text: String,
    #[serde(with = "u64_as_string")]
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonalityRecord {
    pub owner_id: String,
    pub text: String,
    #[serde(with = "u64_as_string")]
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalRecord {
    pub goal_id: String,
    pub owner_id: String,
    pub text: String,
    #[serde(with = "u64_as_string")]
    pub version: u64,
}

/// WP3-B durable progress, kept separate from the immutable goal definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "BGoalProgressRecord")]
pub struct GoalProgressRecord {
    pub goal_id: String,
    pub owner_id: String,
    pub goal_version: u64,
    pub status: String,
    pub evidence_event_ids: Vec<String>,
    #[serde(with = "u64_as_string")]
    pub last_checked_seq: u64,
}

/// A trusted opportunity created from a goal or a sourced world change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "BDecisionOpportunityRecord")]
pub struct DecisionOpportunityRecord {
    pub opportunity_id: String,
    pub owner_id: String,
    pub goal_id: String,
    #[serde(with = "u64_as_string")]
    pub due_sim_time_ms: u64,
    pub reason: String,
    pub trigger_refs: Vec<String>,
    #[serde(with = "u64_as_string")]
    pub plan_generation: u64,
    pub effect_envelope: ImpactEnvelope,
    pub eligibility: String,
    pub block_reason: Option<String>,
    pub base_view_digest: String,
    pub branch_id: String,
    #[serde(default)]
    pub request_digest: String,
    #[serde(default)]
    pub created_event_ref: String,
}

/// A typed plan record. It authorizes future attempts but owns no resources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "BGoalPlanRecord")]
pub struct GoalPlanRecord {
    pub plan_id: String,
    pub owner_id: String,
    pub goal_id: String,
    #[serde(with = "u64_as_string")]
    pub generation: u64,
    pub source_opportunity: String,
    pub base_seq_or_read_keys: Vec<String>,
    pub source_view_ref: String,
    pub steps: Vec<String>,
    pub status: String,
    pub failure_event_ref: Option<String>,
    pub supersedes_plan_id: Option<String>,
}

/// Audit for a replan caused by an actual rejection or an authorized observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "BReplanAuditRecord")]
pub struct ReplanAuditRecord {
    pub audit_id: String,
    pub old_plan_id: String,
    pub trigger_ref: String,
    pub observed_by_actor_receipt_ids: Vec<String>,
    pub invalidated_step_ids: Vec<String>,
    pub proposed_plan_id: Option<String>,
    pub reason: String,
    pub diagnostics: String,
}

/// Provenance for a B experiment fork. C owns production history rewriting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "BExperimentForkOriginRecord")]
pub struct ExperimentForkOriginRecord {
    pub experiment_id: String,
    pub source_world: String,
    pub source_branch: String,
    pub checkpoint_id: String,
    pub checkpoint_seq: u64,
    pub checkpoint_hash: String,
    pub seed: u64,
    pub branch_id: String,
    pub intervention_label: String,
}

/// Closed placeholder record for future layers. Validated but unpopulated
/// in stage 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LayerRecord {
    pub record_id: String,
    pub owner_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactEnvelope {
    pub global_unknown: bool,
    pub entity_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub location_ids: Vec<String>,
    pub recipient_ids: Vec<String>,
    #[serde(with = "u64_as_string")]
    pub earliest_effect_time_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRecord {
    pub task_id: String,
    /// Core-reserved logical mind-job ID when this task is a Marker source.
    pub planned_mind_job_id: Option<String>,
    pub owner_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    pub task_kind: String,
    pub status: String,
    #[serde(with = "u64_as_string")]
    pub due_sim_time_ms: u64,
    #[serde(with = "u64_as_string")]
    pub earliest_effect_time_ms: u64,
    #[serde(with = "opt_u64_as_string", default)]
    pub decision_barrier_time_ms: Option<u64>,
    pub read_set: Vec<String>,
    pub may_write_set: Vec<String>,
    pub dependency_ids: Vec<String>,
    pub visibility_routes: Vec<String>,
    pub impact_envelope: ImpactEnvelope,
    #[serde(with = "u64_as_string")]
    pub remaining_duration_ms: u64,
    pub scheduler_version: String,
    pub tie_break_policy_version: String,
    #[serde(with = "u64_as_string")]
    pub eligibility_counters: u64,
    #[serde(default)]
    pub mock_effect: Option<crate::MockEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_intent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_step_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelledTaskRecord {
    pub task_id: String,
    pub source_kind: String,
    pub cause_task_id: String,
    pub cancellation_event_ref: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InflightActionRecord {
    pub action_id: String,
    pub owner_id: String,
    pub task_id: String,
    pub action_kind: String,
    pub destination_id: String,
    pub source_location_id: String,
    pub start_event_id: String,
    #[serde(with = "u64_as_string")]
    pub task_start_sim_time_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationRecord {
    pub observation_id: String,
    pub observer_id: String,
    /// Legacy WP2-B display field retained so old empty/fixture records remain readable.
    #[serde(default)]
    pub text: String,
    /// Legacy WP2-B time field retained for the same compatibility reason.
    #[serde(with = "u64_as_string")]
    #[serde(default)]
    pub sim_time_ms: u64,
    #[serde(default)]
    pub permitted_payload: String,
    #[serde(default)]
    pub source_receipts: Vec<String>,
    #[serde(default)]
    pub source_event_refs: Vec<String>,
    #[serde(default)]
    pub point_kind: String,
    #[serde(default)]
    pub response_required: bool,
    #[serde(default)]
    pub public_cursor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseBarrierRecord {
    pub barrier_id: String,
    pub owner_id: String,
    pub text: String,
    #[serde(default)]
    pub observation_id: String,
    #[serde(default)]
    pub blocked_task_id: String,
    #[serde(default)]
    pub allowed_responses: Vec<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub created_event_ref: String,
    #[serde(default)]
    pub resolved_event_ref: Option<String>,
    #[serde(default)]
    pub public_cursor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedCommandResultRecord {
    pub command_key: String,
    pub owner_id: String,
    pub command_kind: String,
    pub request_digest: String,
    #[serde(with = "u64_as_string")]
    pub event_seq: u64,
    pub event_id: String,
    #[serde(with = "u64_as_string")]
    pub sim_time_ms: u64,
    pub task_id: Option<String>,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboxRecord {
    pub obligation_id: String,
    pub owner_id: String,
    pub kind: String,
    pub text: String,
    #[serde(with = "u64_as_string")]
    pub created_sim_time_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RngStateRecord {
    pub algorithm: String,
    pub version: String,
    #[serde(with = "u64_as_string")]
    pub state: u64,
    #[serde(with = "u64_as_string")]
    pub draws: u64,
    #[serde(default, with = "u64_as_string")]
    pub zero_time_steps: u64,
}

/// Administrative state for one currently pending mock decision task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockAttemptRecord {
    #[serde(with = "u64_as_string")]
    pub run_epoch: u64,
    #[serde(with = "u64_as_string")]
    pub writer_generation: u64,
    pub status: String,
    pub result: Option<crate::MockEffect>,
    #[serde(with = "u64_as_string")]
    pub failure_count: u64,
    #[serde(default)]
    pub last_failure_reason: Option<String>,
    /// The configuration bound when this attempt was created.
    #[serde(default)]
    pub config_revision: u64,
    #[serde(default)]
    pub config_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(rename = "A3AdmissionOrigin")]
pub enum AdmissionOrigin {
    MockTask,
    ActionStep,
    DeferredCompletion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
#[serde(rename = "A3ReadSnapshot")]
pub struct AdmissionReadSnapshot {
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "A3AdmissionRecord")]
pub struct FrontierAdmissionRecord {
    pub candidate_id: String,
    pub owner_id: String,
    pub origin: AdmissionOrigin,
    #[serde(with = "u64_as_string")]
    pub effect_time_ms: u64,
    pub causal_layer: u8,
    pub read_keys: Vec<String>,
    pub write_keys: Vec<String>,
    pub impact_envelope: ImpactEnvelope,
    pub read_snapshot: AdmissionReadSnapshot,
    pub task_id: Option<String>,
    pub workflow_id: Option<String>,
    pub action_step_id: Option<String>,
    pub frontier_id: Option<String>,
    #[serde(with = "u64_as_string")]
    pub admitted_run_epoch: u64,
    #[serde(with = "u64_as_string")]
    pub admitted_writer_generation: u64,
    pub status: String,
    pub effect: Option<crate::MockEffect>,
    pub result_reason: Option<String>,
    pub settled_event_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "A3ClosedGroup")]
pub struct ClosedFrontierGroup {
    pub group_id: String,
    #[serde(with = "u64_as_string")]
    pub sim_time_ms: u64,
    pub member_candidate_ids: Vec<String>,
    pub impact_envelope: ImpactEnvelope,
    pub dependency_hash: String,
    pub phase: String,
    pub admission_closed: bool,
    pub ordered_candidate_ids: Vec<String>,
    pub tie_break_version: String,
    pub tie_draw: Option<String>,
    #[serde(with = "u64_as_string")]
    pub settled_index: u64,
    pub failure_reasons: BTreeMap<String, String>,
    pub event_ids: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "A3ActorFairState")]
pub struct ActorFairnessState {
    pub actor_id: String,
    #[serde(with = "u64_as_string")]
    pub service_debt: u64,
    #[serde(with = "u64_as_string")]
    pub last_opportunity_seq: u64,
    #[serde(with = "u64_as_string")]
    pub eligible_streak: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
#[serde(rename = "A3ProgressBudget")]
pub struct FrontierProgressBudget {
    #[serde(with = "u64_as_string")]
    pub consecutive_zero_time_or_no_progress: u64,
    #[serde(with = "u64_as_string")]
    pub consecutive_invalid_replans: u64,
    #[serde(with = "u64_as_string")]
    pub dispatch_opportunities_in_step: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceManifestEntry {
    pub resource_id: String,
    pub kind: String,
    pub path_scope: String,
    pub license_status: String,
}

/// Administrative execution wrapper for one semantic mind job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindAttemptRecord {
    pub attempt_id: String,
    pub job_id: String,
    pub holder: String,
    #[serde(with = "u64_as_string")]
    pub run_epoch: u64,
    #[serde(with = "u64_as_string")]
    pub writer_generation: u64,
    pub base_mind_versions: BTreeMap<String, String>,
    pub allowed_receipt_ids: Vec<String>,
    pub execution_status: String,
    pub validation_status: String,
    #[serde(with = "u64_as_string")]
    pub failure_count: u64,
    pub last_failure_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldState {
    pub world_identity: WorldIdentity,
    pub versions: Versions,
    #[serde(with = "u64_as_string")]
    pub sim_time_ms: u64,
    pub physical_state: PhysicalState,
    pub world_facts: BTreeMap<String, FactRecord>,
    pub principals: BTreeMap<String, PrincipalRecord>,
    pub perception_receipts: BTreeMap<String, ReceiptRecord>,
    pub memories: BTreeMap<String, MemoryRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub summaries: BTreeMap<String, SummaryRecord>,
    pub beliefs: BTreeMap<String, BeliefRecord>,
    pub relationships: BTreeMap<String, RelationshipRecord>,
    pub affect: BTreeMap<String, AffectRecord>,
    pub personality: BTreeMap<String, PersonalityRecord>,
    pub interpretations: BTreeMap<String, MindAuditRecord>,
    pub goals: BTreeMap<String, GoalRecord>,
    pub plans: BTreeMap<String, LayerRecord>,
    pub strategies: BTreeMap<String, StrategyRecord>,
    pub mind_obligations: BTreeMap<String, MindJobRecord>,
    pub scheduled_tasks: BTreeMap<String, TaskRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cancelled_tasks: BTreeMap<String, CancelledTaskRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub action_workflows: BTreeMap<String, crate::ActionWorkflowRecord>,
    pub inflight_actions: BTreeMap<String, InflightActionRecord>,
    pub observations: BTreeMap<String, ObservationRecord>,
    pub response_barriers: BTreeMap<String, ResponseBarrierRecord>,
    pub accepted_command_results: BTreeMap<String, AcceptedCommandResultRecord>,
    pub outbox_obligations: BTreeMap<String, OutboxRecord>,
    pub rng_state: RngStateRecord,
    pub resource_manifest: BTreeMap<String, ResourceManifestEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "a3_admissions")]
    pub frontier_admissions: BTreeMap<String, FrontierAdmissionRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "a3_frontier_groups")]
    pub frontier_groups: BTreeMap<String, ClosedFrontierGroup>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "a3_actor_fairness")]
    pub actor_fairness: BTreeMap<String, ActorFairnessState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "a3_progress_budget")]
    pub frontier_progress_budget: Option<FrontierProgressBudget>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "b_goal_progress")]
    pub goal_progress: BTreeMap<String, GoalProgressRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "b_opportunities")]
    pub decision_opportunities: BTreeMap<String, DecisionOpportunityRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "b_goal_plans")]
    pub goal_plans: BTreeMap<String, GoalPlanRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "b_replan_audits")]
    pub replan_audits: BTreeMap<String, ReplanAuditRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(rename = "b_fork_origins")]
    pub experiment_fork_origins: BTreeMap<String, ExperimentForkOriginRecord>,
}

/// Domain event record persisted in the event journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventRecord {
    pub schema_version: String,
    pub event_id: String,
    pub branch_id: String,
    #[serde(with = "u64_as_string")]
    pub seq: u64,
    #[serde(with = "u64_as_string")]
    pub sim_time_ms: u64,
    pub actor_id: String,
    pub event_type: String,
    pub causal_parents: Vec<String>,
    pub versions: Versions,
    pub provenance_kind: String,
    pub rng_outcomes: Vec<String>,
    pub applied_effects: WorldState,
    pub prev_hash: String,
    pub post_hash: String,
}

/// Control journal row (not a domain event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlState {
    #[serde(with = "u64_as_string")]
    pub run_epoch: u64,
    #[serde(with = "u64_as_string")]
    pub writer_generation: u64,
    pub run_state: String,
    pub writer_state: String,
    #[serde(with = "u64_as_string")]
    pub head_seq: u64,
    #[serde(with = "u64_as_string")]
    pub sim_time_ms: u64,
    #[serde(default)]
    pub attempts: BTreeMap<String, MockAttemptRecord>,
    #[serde(default)]
    pub mind_attempts: BTreeMap<String, MindAttemptRecord>,
    #[serde(default, with = "counter_map_as_string")]
    pub mind_rejection_counts: BTreeMap<String, u64>,
    #[serde(default, with = "u64_as_string")]
    pub next_mind_attempt_seq: u64,
    #[serde(default)]
    pub last_pause_reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u64_counters_serialize_as_strings() {
        let r = RngStateRecord {
            algorithm: "splitmix64".to_string(),
            version: "1".to_string(),
            state: 7,
            draws: 0,
            zero_time_steps: 0,
        };
        let v = serde_json::to_value(r).expect("serialize");
        assert_eq!(v["state"], serde_json::json!("7"));
    }
}
