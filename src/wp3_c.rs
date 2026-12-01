use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A non-causal configuration patch. Values are stored as typed host strings;
/// the Core still validates both key and value before persisting them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigPatch {
    pub changes: BTreeMap<String, String>,
}

/// Public, secret-free configuration revision metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigRevision {
    pub config_scope: String,
    pub revision: u64,
    pub parent_revision: u64,
    pub canonical_digest: String,
    pub allowed_keys: Vec<String>,
    pub changed_by: String,
    pub recorded_wall_time: String,
    pub credential_ref_only: bool,
    #[serde(default)]
    pub values: BTreeMap<String, String>,
}

/// The intentionally small C2 administrative effect set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum InterventionEffect {
    TransferOwnedItem {
        item_id: String,
        from_owner_id: String,
        to_owner_id: String,
    },
    SetArchiveDoorLocked {
        expected_locked: bool,
        new_locked: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminDraft {
    pub draft_id: String,
    pub admin_principal: String,
    pub world_id: String,
    pub branch_id: String,
    pub base_seq: u64,
    pub base_epoch: u64,
    pub base_sim_time_ms: u64,
    pub reason: String,
    pub effect: InterventionEffect,
    pub status: String,
    pub canonical_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminInterventionAudit {
    pub admin_principal: String,
    pub operation_id: String,
    pub command_id: String,
    pub reason: String,
    pub target_ids: Vec<String>,
    pub before: serde_json::Value,
    pub after: serde_json::Value,
    pub base_seq: u64,
    pub actual_seq: u64,
    pub event_id: String,
    pub sim_time_ms: u64,
    pub recorded_wall_time: String,
    pub world_id: String,
    pub branch_id: String,
    pub provenance: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointRecord {
    pub checkpoint_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub head_seq: u64,
    pub sim_time_ms: u64,
    pub history_hash: String,
    pub semantic_hash: String,
    pub source_state_digest: String,
    pub control_digest: String,
    pub pending_digest: String,
    pub protocol_version: String,
    pub status: String,
    pub state_snapshot: serde_json::Value,
    pub config_snapshot: Option<ConfigRevision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchRegistryRecord {
    pub branch_id: String,
    pub world_id: String,
    pub parent_branch_id: Option<String>,
    pub checkpoint_id: Option<String>,
    pub status: String,
    pub branch_path: String,
    pub writer_generation: u64,
    pub run_epoch: u64,
    pub operation_id: String,
    pub provenance_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchRewriteSpec {
    pub checkpoint_id: String,
    pub new_branch_id: String,
    pub operation_id: String,
    pub reason: String,
    pub replacement_effect: Option<InterventionEffect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchRewriteAck {
    pub branch_id: String,
    pub branch_path: String,
    pub checkpoint_id: String,
    pub source_head_seq: u64,
    pub source_history_hash: String,
    pub provenance_digest: String,
    #[serde(default)]
    pub operation_digest: String,
}

/// The registry/journal record lives outside a world SQLite file.  It is
/// deliberately not part of the world event or projection schema: publishing
/// a fork must not rewrite the source database bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExternalBranchOperationRecord {
    pub registry_version: String,
    pub operation_id: String,
    pub operation_digest: String,
    pub source_world_id: String,
    pub source_branch_id: String,
    pub checkpoint_id: String,
    pub checkpoint_history_hash: String,
    pub new_branch_id: String,
    pub stage_path: String,
    pub final_path: String,
    pub state: String,
    pub artifact_digest: Option<String>,
    /// Digest of the immutable publication lineage.  Unlike `artifact_digest`,
    /// this remains valid while the published child advances its mutable
    /// control/event/config state.
    #[serde(default)]
    pub lineage_digest: Option<String>,
    pub published_ack: Option<BranchRewriteAck>,
}
