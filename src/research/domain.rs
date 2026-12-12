//! Versioned WP4AB research DTOs.  Research mode is opt-in and is separate
//! from the legacy `r1.open/1.0` public enums.

use crate::open_pack::WorldPackSnapshot;
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) const PRODUCT_PACK_VERSION: &str = "realworld.product-pack/1";
pub const RESEARCH_PROTOCOL_VERSION: &str = "r1.research/2.0";
pub const CONTEXT_PROTOCOL_VERSION: &str = "r1.context/2.0";
pub const PROVIDER_PROTOCOL_VERSION: &str = "r1.provider/1.0";
pub const STUDY_PROTOCOL_VERSION_V2: &str = "r1.study/2.0";
pub const G2_BELIEF_PROPOSAL_WIRE: &str = "G2_BELIEF_PROPOSAL_V1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum ResearchRole {
    ActorIntent,
    NpcSpeech,
    WorldProposer,
    SemanticAdjudicator,
    MindInterpreter,
    PlayerNarrator,
    NarrationVerifier,
}

impl ResearchRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ActorIntent => "ActorIntent",
            Self::NpcSpeech => "NpcSpeech",
            Self::WorldProposer => "WorldProposer",
            Self::SemanticAdjudicator => "SemanticAdjudicator",
            Self::MindInterpreter => "MindInterpreter",
            Self::PlayerNarrator => "PlayerNarrator",
            Self::NarrationVerifier => "NarrationVerifier",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchWorldPack {
    pub version: String,
    pub pack: WorldPackSnapshot,
    pub npc_ids: Vec<String>,
    pub location_ids: Vec<String>,
}

impl ResearchWorldPack {
    pub fn from_pack<I, J, S, T>(pack: WorldPackSnapshot, npc_ids: I, location_ids: J) -> Self
    where
        I: IntoIterator<Item = S>,
        J: IntoIterator<Item = T>,
        S: Into<String>,
        T: Into<String>,
    {
        Self {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            pack,
            npc_ids: npc_ids.into_iter().map(Into::into).collect(),
            location_ids: location_ids.into_iter().map(Into::into).collect(),
        }
    }

    /// Shared persistence also carries reviewed product rosters. Never let a
    /// standalone metadata edit silently reorder or add decision principals.
    pub(crate) fn validate_for_ledger(&self) -> Result<()> {
        if self.version != PRODUCT_PACK_VERSION {
            return self.validate();
        }
        self.pack.verify()?;
        let ids = |prefix: &str| {
            self.pack
                .rules
                .iter()
                .filter_map(|rule| rule.rule_ref.strip_prefix(prefix))
                .collect::<Vec<_>>()
        };
        let mut actors = ids("entity:actor:");
        let places = ids("entity:location:");
        let n = actors.len();
        actors.retain(|id| *id != "player");
        let mut unique = std::collections::BTreeSet::new();
        if !self.pack.world_id.starts_with("reviewed-")
            || actors.is_empty()
            || places.is_empty()
            || n != actors.len() + 1
            || 2 * n + places.len() > 32
            || actors != self.npc_ids
            || places != self.location_ids
            || actors
                .iter()
                .chain(&places)
                .any(|id| id.is_empty() || *id == "player" || !unique.insert(*id))
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }

    /// Frozen research admission always uses its own protocol and shape.
    pub fn validate(&self) -> Result<()> {
        self.pack.verify()?;
        if self.version != RESEARCH_PROTOCOL_VERSION
            || self.npc_ids.len() != 5
            || self.location_ids.len() != 3
            || self.npc_ids.iter().any(String::is_empty)
            || self.location_ids.iter().any(String::is_empty)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchHead {
    pub world_id: String,
    pub branch_id: String,
    pub record_seq: String,
    pub record_digest: String,
    pub world_seq: String,
    pub world_digest: String,
    pub run_epoch: String,
    pub writer_generation: String,
    pub pack_digest: String,
    pub projection_digest: String,
}

impl ResearchHead {
    pub fn genesis(pack: &ResearchWorldPack, branch_id: &str) -> Result<Self> {
        if branch_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(Self {
            world_id: pack.pack.world_id.clone(),
            branch_id: branch_id.into(),
            record_seq: "0".into(),
            record_digest: digest_bytes(b"research-genesis-record"),
            world_seq: "0".into(),
            world_digest: pack.pack.digest.clone(),
            run_epoch: "1".into(),
            writer_generation: "1".into(),
            pack_digest: pack.pack.digest.clone(),
            projection_digest: research_projection_digest(&Self::genesis_projection(pack))?,
        })
    }

    pub fn genesis_projection(pack: &ResearchWorldPack) -> Value {
        let tasks: Vec<Value> = pack
            .npc_ids
            .iter()
            .enumerate()
            .map(|(index, actor_id)| {
                serde_json::json!({
                    "task_id": format!("autonomous-{actor_id}"),
                    "actor_id": actor_id,
                    "due_sim_time_ms": (index as u64 + 1) * 1_000,
                    "earliest_effect_ms": (index as u64 + 1) * 1_000,
                    "decision_barrier_ms": null,
                    "dependency_ids": [],
                    "impact": "minor",
                    "interruptible": true,
                    "status": "pending"
                })
            })
            .collect();
        let service_order: Vec<String> = pack
            .npc_ids
            .iter()
            .map(|actor_id| format!("autonomous-{actor_id}"))
            .collect();
        serde_json::json!({
            "world": pack.pack,
            "mind": {},
            "receipts": [],
            "tasks": tasks,
            "scheduler": {"service_order": service_order, "zero_duration_rounds": 0},
            "observations": [],
            "sim_time_ms": "0"
        })
    }

    pub fn semantic_digest(&self) -> Result<String> {
        let mut value = serde_json::to_value(self).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| Error::new("SERIALIZE_ERROR"))?;
        object.insert("record_digest".into(), Value::String(String::new()));
        object.insert("projection_digest".into(), Value::String(String::new()));
        digest_value(&value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchRecord {
    pub version: String,
    pub record_id: String,
    pub seq: String,
    pub previous_digest: String,
    pub kind: String,
    pub world_id: String,
    pub branch_id: String,
    pub sim_time_ms: String,
    pub causal_parent_ids: Vec<String>,
    pub origin: String,
    pub actor_id_or_none: Option<String>,
    pub request_ref_or_none: Option<String>,
    pub accepted_payload: Value,
    pub pre_state_digest: String,
    pub post_state_digest: String,
    pub digest: String,
}

impl ResearchRecord {
    pub fn new(
        head: &ResearchHead,
        kind: &str,
        origin: &str,
        actor_id_or_none: Option<String>,
        payload: Value,
    ) -> Result<Self> {
        Self::new_at(head, kind, origin, actor_id_or_none, payload, "0")
    }

    pub fn new_at(
        head: &ResearchHead,
        kind: &str,
        origin: &str,
        actor_id_or_none: Option<String>,
        payload: Value,
        sim_time_ms: &str,
    ) -> Result<Self> {
        if kind.is_empty() || origin.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if sim_time_ms.parse::<u64>().is_err() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let seq = head
            .record_seq
            .parse::<u64>()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let pre = head.semantic_digest()?;
        let id = format!("research-record-{seq}");
        let mut record = Self {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            record_id: id,
            seq: seq.to_string(),
            previous_digest: head.record_digest.clone(),
            kind: kind.into(),
            world_id: head.world_id.clone(),
            branch_id: head.branch_id.clone(),
            sim_time_ms: sim_time_ms.into(),
            causal_parent_ids: if seq == 1 {
                Vec::new()
            } else {
                vec![head.record_digest.clone()]
            },
            origin: origin.into(),
            actor_id_or_none,
            request_ref_or_none: None,
            accepted_payload: payload,
            pre_state_digest: pre.clone(),
            post_state_digest: pre,
            digest: String::new(),
        };
        record.digest = digest_value(
            &serde_json::to_value(&record).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        Ok(record)
    }

    pub fn with_accepted_payload(
        mut self,
        accepted_payload: Value,
        post_state_digest: String,
    ) -> Result<Self> {
        self.accepted_payload = accepted_payload;
        self.post_state_digest = post_state_digest;
        self.digest = String::new();
        self.digest =
            digest_value(&serde_json::to_value(&self).map_err(|_| Error::new("SERIALIZE_ERROR"))?)?;
        Ok(self)
    }

    pub fn verify_digest(&self) -> Result<()> {
        let expected = self.digest.clone();
        let mut candidate = self.clone();
        candidate.digest.clear();
        let actual = digest_value(
            &serde_json::to_value(candidate).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        if expected != actual {
            return Err(Error::new("CORRUPT_STATE"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleOutput {
    pub version: String,
    pub job_id: String,
    pub kind: String,
    pub text: String,
    pub requested_listener_ids: Vec<String>,
}

impl RoleOutput {
    pub fn idle(job_id: &str, reason: &str) -> Self {
        Self {
            version: RESEARCH_PROTOCOL_VERSION.into(),
            job_id: job_id.into(),
            kind: "idle".into(),
            text: reason.into(),
            requested_listener_ids: Vec::new(),
        }
    }

    pub fn validate(&self, role: ResearchRole, expected_job_id: &str) -> Result<()> {
        if self.version != RESEARCH_PROTOCOL_VERSION
            || self.job_id != expected_job_id
            || self.text.len() > 4096
            || self.requested_listener_ids.len() > 32
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let allowed = match role {
            ResearchRole::ActorIntent => ["idle", "act", "speak", "clarify"].as_slice(),
            ResearchRole::NpcSpeech => ["speak"].as_slice(),
            ResearchRole::WorldProposer => ["idle", "proposal"].as_slice(),
            ResearchRole::SemanticAdjudicator => ["idle", "adjudication"].as_slice(),
            ResearchRole::MindInterpreter => ["idle", "mind_update"].as_slice(),
            ResearchRole::PlayerNarrator => ["narration"].as_slice(),
            ResearchRole::NarrationVerifier => ["verification"].as_slice(),
        };
        if !allowed.contains(&self.kind.as_str()) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let commit_supported = matches!(
            (role, self.kind.as_str()),
            (
                ResearchRole::ActorIntent,
                "idle" | "act" | "speak" | "clarify"
            ) | (ResearchRole::NpcSpeech, "speak")
                | (ResearchRole::MindInterpreter, "idle" | "mind_update")
        );
        if !commit_supported {
            return Err(Error::new("UNSUPPORTED_ROLE_OUTPUT"));
        }
        if !matches!(role, ResearchRole::NpcSpeech) && !self.requested_listener_ids.is_empty() {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        Ok(())
    }

    pub fn digest(&self) -> Result<String> {
        digest_value(&serde_json::to_value(self).map_err(|_| Error::new("SERIALIZE_ERROR"))?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingCall {
    pub call_id: String,
    pub job_id: String,
    pub role: ResearchRole,
    pub principal: String,
    pub material_digest: String,
    pub request_digest: String,
    pub request_bytes: Vec<u8>,
    pub context_digest: String,
    pub attempt: u32,
    pub transport_no: u32,
    pub run_epoch: String,
    pub writer_generation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCommitTicket {
    pub ticket_id: String,
    pub operation_id: String,
    pub call_id: String,
    pub job_id: String,
    pub role: String,
    pub principal: String,
    pub material_digest: String,
    pub request_digest: String,
    pub provider_request_digest: String,
    pub context_digest: String,
    pub response_digest: String,
    pub output_digest: String,
    pub run_epoch: String,
    pub writer_generation: String,
    pub world_id: String,
    pub branch_id: String,
    pub pack_digest: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleOutcome {
    pub call_id: String,
    pub job_id: String,
    pub role: ResearchRole,
    pub principal: String,
    pub request_digest: String,
    pub context_digest: String,
    pub output: RoleOutput,
    pub response_digest: String,
    pub output_digest: String,
    pub run_epoch: String,
    pub writer_generation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchRunOutcome {
    pub state: String,
    pub records_written: u64,
    pub calls: u64,
    pub real_model_calls: u64,
    pub mock_calls: u64,
    pub conclusion: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchPauseAck {
    pub state: String,
    pub reason: String,
    pub run_epoch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointRef {
    pub checkpoint_id: String,
    pub head: ResearchHead,
    pub projection: Value,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchRef {
    pub branch_id: String,
    pub source_checkpoint_id: String,
    pub head: ResearchHead,
    pub target_path: String,
    pub origin_digest: String,
}

pub(crate) fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn digest_value(value: &Value) -> Result<String> {
    Ok(digest_bytes(&canonical_json(value)?))
}

pub fn research_projection_digest(value: &Value) -> Result<String> {
    let mut normalized = value.clone();
    if let Some(object) = normalized.as_object_mut() {
        // A projection is a semantic snapshot.  The mutable control head is
        // stored separately and must never participate in its own digest.
        object.remove("head");
    }
    digest_value(&normalized)
}
