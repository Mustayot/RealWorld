//! Typed WP3-B request records. The trusted Runtime remains the only writer.

use crate::MockEffect;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BOpportunitySpec {
    pub opportunity_id: String,
    pub owner_id: String,
    pub goal_id: String,
    pub due_sim_time_ms: u64,
    pub reason: String,
    pub trigger_refs: Vec<String>,
    pub effect: MockEffect,
    pub entity_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub location_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BPlanStep {
    pub task_id: String,
    pub due_sim_time_ms: u64,
    pub effect: MockEffect,
    pub entity_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub location_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BPlanSpec {
    pub plan_id: String,
    pub steps: Vec<BPlanStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BAutonomyReport {
    pub opportunity_ids: Vec<String>,
    pub plan_ids: Vec<String>,
    pub settled_event_ids: Vec<String>,
    pub completed_goal_ids: Vec<String>,
}
