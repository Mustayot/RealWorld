//! Trusted test-fixture inputs and deterministic mock results; no network provider.
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum MockEffect {
    Marker {
        text: String,
    },
    VisibleObservation {
        text: String,
    },
    VisibleThreat {
        consequence_task_id: String,
        text: String,
    },
    ClaimItem {
        item_id: String,
    },
    Communicate {
        recipient_id: String,
        channel: String,
        payload: String,
    },
}
#[derive(Debug, Clone)]
pub struct MockTaskSpec {
    pub task_id: String,
    pub owner_id: String,
    pub goal_id: Option<String>,
    pub due_sim_time_ms: u64,
    pub decision_barrier_time_ms: Option<u64>,
    pub dependency_ids: Vec<String>,
    pub global_unknown: bool,
    pub entity_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub location_ids: Vec<String>,
    pub effect: MockEffect,
}
#[derive(Debug, Clone, Default)]
pub struct MockScenario {
    pub tasks: Vec<MockTaskSpec>,
    pub key_on_hall_floor: bool,
    pub npc_b_in_hall: bool,
}
#[derive(Debug, Clone)]
pub struct TickOutcome {
    pub status: String,
    pub reason_code: Option<String>,
    pub event_id: Option<String>,
    pub task_id: Option<String>,
}
