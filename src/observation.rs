//! Versioned, source-bound WP2-C observation and presentation contracts.

use crate::{
    AuthContext, Error, Result,
    domain::{ObservationRecord, ResponseBarrierRecord, WorldState},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const OBSERVATION_SCHEMA_VERSION: &str = "wp2c.observation-envelope/0.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationPointKind {
    Interaction,
    Environment,
    Decision,
    Danger,
    MergedMinor,
    ControlOnly,
}

impl ObservationPointKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Interaction => "interaction",
            Self::Environment => "environment",
            Self::Decision => "decision",
            Self::Danger => "danger",
            Self::MergedMinor => "merged_minor",
            Self::ControlOnly => "control_only",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "interaction" => Self::Interaction,
            "environment" => Self::Environment,
            "decision" => Self::Decision,
            "danger" => Self::Danger,
            "merged_minor" => Self::MergedMinor,
            "control_only" => Self::ControlOnly,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationEnvelope {
    pub schema_version: String,
    pub observer_id: String,
    pub observation_id: String,
    pub perceived_sim_time_ms: String,
    pub permitted_payload: String,
    pub source_receipts: Vec<String>,
    pub source_event_refs: Vec<String>,
    pub point_kind: ObservationPointKind,
    pub response_required: bool,
    pub public_cursor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseBarrierView {
    pub barrier_id: String,
    pub observation_id: String,
    pub blocked_task_id: String,
    pub text: String,
    pub allowed_responses: Vec<BarrierChoice>,
    pub status: String,
    pub resolution: Option<BarrierChoice>,
    pub public_cursor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationFeed {
    pub schema_version: String,
    pub world_id: String,
    pub branch_id: String,
    pub observer_id: String,
    pub public_cursor: String,
    pub observations: Vec<ObservationEnvelope>,
    pub barriers: Vec<ResponseBarrierView>,
}

impl ObservationFeed {
    pub fn empty(
        world_id: impl Into<String>,
        branch_id: impl Into<String>,
        observer_id: impl Into<String>,
    ) -> Self {
        let world_id = world_id.into();
        let branch_id = branch_id.into();
        let observer_id = observer_id.into();
        Self {
            schema_version: OBSERVATION_SCHEMA_VERSION.into(),
            public_cursor: public_cursor(&world_id, &branch_id, &observer_id, &[], &[]),
            world_id,
            branch_id,
            observer_id,
            observations: Vec::new(),
            barriers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarrierChoice {
    Allow,
    Avoid,
}

impl BarrierChoice {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Avoid => "avoid",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NarrationRequest {
    pub observation_id: String,
    pub public_cursor: String,
    pub candidate_text: String,
    pub claimed_source_event_refs: Vec<String>,
    pub claims_player_agreement: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NarrationResult {
    pub observation_id: String,
    pub text: String,
    pub used_fallback: bool,
    pub source_event_refs: Vec<String>,
    pub public_cursor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepBudget {
    pub max_events: u64,
    pub max_sim_time_ms: u64,
}

impl StepBudget {
    pub fn new(max_events: u64, max_sim_time_ms: u64) -> Result<Self> {
        if max_events == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if max_events > 128 || max_sim_time_ms == 0 || max_sim_time_ms > 3_600_000 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        Ok(Self {
            max_events,
            max_sim_time_ms,
        })
    }

    pub fn candidate() -> Self {
        Self {
            max_events: 128,
            max_sim_time_ms: 3_600_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepOutcome {
    pub status: String,
    pub reason_code: Option<String>,
    pub event_id: Option<String>,
    pub observation_id: Option<String>,
    pub head_seq: String,
    pub sim_time_ms: String,
}

pub(crate) fn public_cursor(
    world_id: &str,
    branch_id: &str,
    observer_id: &str,
    observation_ids: &[String],
    barrier_ids: &[String],
) -> String {
    let value = serde_json::json!({
        "world_id": world_id,
        "branch_id": branch_id,
        "observer_id": observer_id,
        "observation_ids": observation_ids,
        "barrier_ids": barrier_ids,
    });
    let bytes = crate::canonical_json(&value).expect("cursor input is serializable");
    format!(
        "wp2c-cursor-{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    )
}

pub(crate) fn observer_id(auth: &AuthContext) -> Result<String> {
    match auth {
        AuthContext::Player => Ok("player".into()),
        AuthContext::Npc(actor_id)
            if ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"].contains(&actor_id.as_str()) =>
        {
            Ok(actor_id.clone())
        }
        AuthContext::Npc(_) | AuthContext::ResearcherReadOnly | AuthContext::Administrator => {
            Err(Error::new("UNAUTHORIZED"))
        }
    }
}

pub(crate) fn observation_cursor(
    world_id: &str,
    branch_id: &str,
    observer_id: &str,
    observation_id: &str,
    source_event_refs: &[String],
) -> String {
    let material = format!("{observation_id}|{}", source_event_refs.join("|"));
    public_cursor(world_id, branch_id, observer_id, &[material], &[])
}

pub(crate) fn build_feed(state: &WorldState, observer_id: &str) -> Result<ObservationFeed> {
    let observations: Vec<ObservationEnvelope> = state
        .observations
        .values()
        .filter(|record| record.observer_id == observer_id)
        .map(observation_envelope)
        .collect::<Result<_>>()?;
    let barriers: Vec<ResponseBarrierView> = state
        .response_barriers
        .values()
        .filter(|record| record.owner_id == observer_id)
        .map(barrier_view)
        .collect::<Result<_>>()?;
    let observation_frontier = observations
        .iter()
        .map(|record| format!("{}|{}", record.observation_id, record.public_cursor))
        .collect::<Vec<_>>();
    let barrier_frontier = barriers
        .iter()
        .map(|record| {
            serde_json::to_string(&(
                record.barrier_id.clone(),
                record.status.clone(),
                record.resolution,
            ))
            .map_err(|_| Error::new("INVALID_SCHEMA"))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ObservationFeed {
        schema_version: OBSERVATION_SCHEMA_VERSION.into(),
        world_id: state.world_identity.world_id.clone(),
        branch_id: state.world_identity.branch_id.clone(),
        observer_id: observer_id.into(),
        public_cursor: public_cursor(
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            observer_id,
            &observation_frontier,
            &barrier_frontier,
        ),
        observations,
        barriers,
    })
}

pub(crate) fn render_narration(
    state: &WorldState,
    auth: &AuthContext,
    request: &NarrationRequest,
) -> Result<NarrationResult> {
    if !matches!(auth, AuthContext::Player) {
        return Err(Error::new("UNAUTHORIZED"));
    }
    if request.observation_id.is_empty()
        || !request.observation_id.is_ascii()
        || request.observation_id.len() > 128
        || request.public_cursor.is_empty()
        || request.public_cursor.len() > 256
        || request.candidate_text.len() > 4096
        || request
            .claimed_source_event_refs
            .iter()
            .any(|event_id| event_id.is_empty() || !event_id.is_ascii() || event_id.len() > 128)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let record = state
        .observations
        .get(&request.observation_id)
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    if record.observer_id != "player" {
        return Err(Error::new("UNAUTHORIZED"));
    }
    if record.public_cursor != request.public_cursor {
        return Err(Error::new("INVALID_CURSOR"));
    }
    let authorized_text = if record.permitted_payload.is_empty() {
        &record.text
    } else {
        &record.permitted_payload
    };
    let exact = !request.claims_player_agreement
        && request.candidate_text == authorized_text.as_str()
        && request.claimed_source_event_refs == record.source_event_refs;
    Ok(NarrationResult {
        observation_id: record.observation_id.clone(),
        text: if exact {
            request.candidate_text.clone()
        } else {
            authorized_text.clone()
        },
        used_fallback: !exact,
        source_event_refs: record.source_event_refs.clone(),
        public_cursor: record.public_cursor.clone(),
    })
}

fn observation_envelope(record: &ObservationRecord) -> Result<ObservationEnvelope> {
    let point_kind = ObservationPointKind::parse(&record.point_kind)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    Ok(ObservationEnvelope {
        schema_version: OBSERVATION_SCHEMA_VERSION.into(),
        observer_id: record.observer_id.clone(),
        observation_id: record.observation_id.clone(),
        perceived_sim_time_ms: record.sim_time_ms.to_string(),
        permitted_payload: if record.permitted_payload.is_empty() {
            record.text.clone()
        } else {
            record.permitted_payload.clone()
        },
        source_receipts: record.source_receipts.clone(),
        source_event_refs: record.source_event_refs.clone(),
        point_kind,
        response_required: record.response_required,
        public_cursor: record.public_cursor.clone(),
    })
}

fn barrier_view(record: &ResponseBarrierRecord) -> Result<ResponseBarrierView> {
    let allowed_responses = record
        .allowed_responses
        .iter()
        .map(|choice| match choice.as_str() {
            "allow" => Ok(BarrierChoice::Allow),
            "avoid" => Ok(BarrierChoice::Avoid),
            _ => Err(Error::new("CORRUPT_STATE")),
        })
        .collect::<Result<Vec<_>>>()?;
    let resolution = record
        .resolution
        .as_deref()
        .map(|choice| match choice {
            "allow" => Ok(BarrierChoice::Allow),
            "avoid" => Ok(BarrierChoice::Avoid),
            _ => Err(Error::new("CORRUPT_STATE")),
        })
        .transpose()?;
    Ok(ResponseBarrierView {
        barrier_id: record.barrier_id.clone(),
        observation_id: record.observation_id.clone(),
        blocked_task_id: record.blocked_task_id.clone(),
        text: record.text.clone(),
        allowed_responses,
        status: record.status.clone(),
        resolution,
        public_cursor: record.public_cursor.clone(),
    })
}
