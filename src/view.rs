//! Trusted, non-persisted WP2-A authorization views.

use crate::domain::{
    AffectRecord, BeliefRecord, ControlState, GoalRecord, MemoryRecord, RelationshipRecord,
    StrategyRecord, SummaryRecord, WorldState,
};
use crate::{AuthContext, Error, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const ACTOR_VIEW_SCHEMA_VERSION: &str = "wp2.actor-view/0.1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryTarget {
    SelfView,
    Actor(String),
    Research,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryRequest {
    pub target: QueryTarget,
}

impl QueryRequest {
    pub fn self_view() -> Self {
        Self {
            target: QueryTarget::SelfView,
        }
    }

    pub fn actor(actor_id: impl Into<String>) -> Self {
        Self {
            target: QueryTarget::Actor(actor_id.into()),
        }
    }

    pub fn research() -> Self {
        Self {
            target: QueryTarget::Research,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IdentityView {
    pub actor_id: String,
    pub display_name: String,
    pub kind: String,
    pub location_id: String,
    pub credits: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PerceivedItemView {
    pub item_id: String,
    pub owner_id: String,
    pub quantity: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReceiptView {
    pub receipt_id: String,
    pub perceived_sim_time_ms: String,
    pub channel: String,
    pub payload: String,
    pub source_event_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryView {
    pub memory_id: String,
    pub text: String,
    pub evidence_receipts: Vec<String>,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BeliefView {
    pub record_id: String,
    pub text: String,
    pub confidence_bps: String,
    pub evidence_receipts: Vec<String>,
    pub version: String,
    pub source_mode: String,
    pub related_entity_ids: Vec<String>,
    pub supersedes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RelationshipView {
    pub record_id: String,
    pub target_id: String,
    pub text: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AffectView {
    pub text: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonalityView {
    pub text: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalView {
    pub goal_id: String,
    pub text: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StrategyView {
    pub record_id: String,
    pub text: String,
    pub version: String,
    pub source_mode: String,
    pub confidence_bps: Option<String>,
    pub evidence_receipts: Vec<String>,
    pub related_entity_ids: Vec<String>,
    pub supersedes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SummaryView {
    pub summary_id: String,
    pub text: String,
    pub evidence_receipts: Vec<String>,
    pub version: String,
    pub source_mode: String,
    pub supersedes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActorView {
    pub schema_version: String,
    pub actor_id: String,
    pub view_token: String,
    pub identity: IdentityView,
    pub known_rules: Vec<String>,
    pub perceived_items: BTreeMap<String, PerceivedItemView>,
    pub perception_receipts: Vec<ReceiptView>,
    pub memory_items: Vec<MemoryView>,
    pub summaries: Vec<SummaryView>,
    pub beliefs: Vec<BeliefView>,
    pub relationship_judgments: Vec<RelationshipView>,
    pub affect: Option<AffectView>,
    pub goals: Vec<GoalView>,
    pub strategies: Vec<StrategyView>,
    pub personality: Option<PersonalityView>,
    pub available_actions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorldFactView {
    pub fact_id: String,
    pub text: String,
    pub source_event: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlView {
    pub run_epoch: String,
    pub writer_generation: String,
    pub run_state: String,
    pub writer_state: String,
    pub head_seq: String,
    pub sim_time_ms: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResearchView {
    pub schema_version: String,
    pub view_token: String,
    pub world_id: String,
    pub branch_id: String,
    pub sim_time_ms: String,
    pub actor_views: BTreeMap<String, ActorView>,
    pub world_facts: Vec<WorldFactView>,
    pub control: ControlView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::large_enum_variant)]
pub enum AuthorizedView {
    Actor(ActorView),
    Research(ResearchView),
}

pub(crate) fn build_authorized_view(
    state: &WorldState,
    control: &ControlState,
    request: QueryRequest,
    auth: &AuthContext,
) -> Result<AuthorizedView> {
    match request.target {
        QueryTarget::SelfView => {
            let actor_id = match auth {
                AuthContext::Npc(actor_id)
                    if ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"]
                        .contains(&actor_id.as_str()) =>
                {
                    actor_id.clone()
                }
                AuthContext::Player => "player".to_owned(),
                AuthContext::Npc(_)
                | AuthContext::ResearcherReadOnly
                | AuthContext::Administrator => return Err(Error::new("UNAUTHORIZED")),
            };
            Ok(AuthorizedView::Actor(build_actor_view(state, &actor_id)?))
        }
        QueryTarget::Actor(actor_id) => {
            if !is_researcher(auth) {
                // Do not inspect the requested id before returning this error.
                return Err(Error::new("UNAUTHORIZED"));
            }
            if !state.principals.contains_key(&actor_id) {
                return Err(Error::new("NOT_FOUND"));
            }
            Ok(AuthorizedView::Actor(build_actor_view(state, &actor_id)?))
        }
        QueryTarget::Research => {
            if !is_researcher(auth) {
                return Err(Error::new("UNAUTHORIZED"));
            }
            Ok(AuthorizedView::Research(build_research_view(
                state, control,
            )?))
        }
    }
}

fn is_researcher(auth: &AuthContext) -> bool {
    matches!(
        auth,
        AuthContext::ResearcherReadOnly | AuthContext::Administrator
    )
}

pub(crate) fn build_actor_view(state: &WorldState, actor_id: &str) -> Result<ActorView> {
    let principal = state
        .principals
        .get(actor_id)
        .ok_or_else(|| Error::new("NOT_FOUND"))?;
    let actor = state
        .physical_state
        .actors
        .get(actor_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;

    let identity = IdentityView {
        actor_id: principal.actor_id.clone(),
        display_name: principal.display_name.clone(),
        kind: principal.kind.clone(),
        location_id: actor.location_id.clone(),
        credits: actor.credits.to_string(),
    };
    let known_rules = state
        .world_facts
        .get("fact-door")
        .map(|fact| vec![fact.text.clone()])
        .unwrap_or_default();
    let perceived_items = state
        .physical_state
        .items
        .iter()
        .filter(|(_, item)| item.owner_id == actor_id || item.owner_id == actor.location_id)
        .map(|(item_id, item)| {
            (
                item_id.clone(),
                PerceivedItemView {
                    item_id: item_id.clone(),
                    owner_id: item.owner_id.clone(),
                    quantity: item.quantity.to_string(),
                },
            )
        })
        .collect();

    let mut view = ActorView {
        schema_version: ACTOR_VIEW_SCHEMA_VERSION.to_owned(),
        actor_id: actor_id.to_owned(),
        view_token: String::new(),
        identity,
        known_rules,
        perceived_items,
        perception_receipts: state
            .perception_receipts
            .values()
            .filter(|receipt| receipt.observer_id == actor_id)
            .map(receipt_view)
            .collect(),
        memory_items: state
            .memories
            .values()
            .filter(|record| record.owner_id == actor_id)
            .map(memory_view)
            .collect(),
        summaries: state
            .summaries
            .values()
            .filter(|record| record.owner_id == actor_id && record.status == "active")
            .map(summary_view)
            .collect(),
        beliefs: state
            .beliefs
            .values()
            .filter(|record| record.owner_id == actor_id)
            .map(belief_view)
            .collect(),
        relationship_judgments: state
            .relationships
            .values()
            .filter(|record| record.owner_id == actor_id)
            .map(relationship_view)
            .collect(),
        affect: state.affect.get(actor_id).map(affect_view),
        goals: state
            .goals
            .values()
            .filter(|record| record.owner_id == actor_id)
            .map(goal_view)
            .collect(),
        strategies: state
            .strategies
            .values()
            .filter(|record| record.owner_id == actor_id)
            .map(strategy_view)
            .collect(),
        personality: state.personality.get(actor_id).map(personality_view),
        available_actions: vec!["read_self".to_owned(), "read_public_rules".to_owned()],
    };
    view.view_token = token_for(&(
        &state.world_identity.world_id,
        &state.world_identity.branch_id,
        &view,
    ))?;
    Ok(view)
}

fn build_research_view(state: &WorldState, control: &ControlState) -> Result<ResearchView> {
    let actor_views = state
        .principals
        .keys()
        .map(|actor_id| build_actor_view(state, actor_id).map(|view| (actor_id.clone(), view)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut view = ResearchView {
        schema_version: ACTOR_VIEW_SCHEMA_VERSION.to_owned(),
        view_token: String::new(),
        world_id: state.world_identity.world_id.clone(),
        branch_id: state.world_identity.branch_id.clone(),
        sim_time_ms: state.sim_time_ms.to_string(),
        actor_views,
        world_facts: state.world_facts.values().map(world_fact_view).collect(),
        control: ControlView {
            run_epoch: control.run_epoch.to_string(),
            writer_generation: control.writer_generation.to_string(),
            run_state: control.run_state.clone(),
            writer_state: control.writer_state.clone(),
            head_seq: control.head_seq.to_string(),
            sim_time_ms: control.sim_time_ms.to_string(),
        },
    };
    view.view_token = token_for(&view)?;
    Ok(view)
}

fn token_for<T: Serialize>(value: &T) -> Result<String> {
    let json = serde_json::to_value(value).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let bytes = crate::canonical_json(&json)?;
    Ok(format!(
        "wp2v1-{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn memory_view(record: &MemoryRecord) -> MemoryView {
    MemoryView {
        memory_id: record.memory_id.clone(),
        text: record.text.clone(),
        evidence_receipts: record.evidence_receipts.clone(),
        version: record.version.to_string(),
    }
}

fn receipt_view(record: &crate::domain::ReceiptRecord) -> ReceiptView {
    ReceiptView {
        receipt_id: record.receipt_id.clone(),
        perceived_sim_time_ms: record.perceived_sim_time_ms.to_string(),
        channel: record.channel.clone(),
        payload: record.payload.clone(),
        source_event_ref: record.source_event_ref.clone(),
    }
}

fn belief_view(record: &BeliefRecord) -> BeliefView {
    BeliefView {
        record_id: record.record_id.clone(),
        text: record.text.clone(),
        confidence_bps: record.confidence_bps.to_string(),
        evidence_receipts: record.evidence_receipts.clone(),
        version: record.version.to_string(),
        source_mode: record.source_mode.clone(),
        related_entity_ids: record.related_entity_ids.clone(),
        supersedes: record.supersedes.clone(),
    }
}

fn relationship_view(record: &RelationshipRecord) -> RelationshipView {
    RelationshipView {
        record_id: record.record_id.clone(),
        target_id: record.target_id.clone(),
        text: record.text.clone(),
        version: record.version.to_string(),
    }
}

fn affect_view(record: &AffectRecord) -> AffectView {
    AffectView {
        text: record.text.clone(),
        version: record.version.to_string(),
    }
}

fn personality_view(record: &crate::domain::PersonalityRecord) -> PersonalityView {
    PersonalityView {
        text: record.text.clone(),
        version: record.version.to_string(),
    }
}

fn goal_view(record: &GoalRecord) -> GoalView {
    GoalView {
        goal_id: record.goal_id.clone(),
        text: record.text.clone(),
        version: record.version.to_string(),
    }
}

fn strategy_view(record: &StrategyRecord) -> StrategyView {
    StrategyView {
        record_id: record.record_id.clone(),
        text: record.text.clone(),
        version: record.version.to_string(),
        source_mode: record.source_mode.clone(),
        confidence_bps: record.confidence_bps.map(|value| value.to_string()),
        evidence_receipts: record.evidence_receipts.clone(),
        related_entity_ids: record.related_entity_ids.clone(),
        supersedes: record.supersedes.clone(),
    }
}

fn summary_view(record: &SummaryRecord) -> SummaryView {
    SummaryView {
        summary_id: record.summary_id.clone(),
        text: record.text.clone(),
        evidence_receipts: record.evidence_receipts.clone(),
        version: record.version.to_string(),
        source_mode: record.source_mode.clone(),
        supersedes: record.supersedes.clone(),
    }
}

fn world_fact_view(record: &crate::domain::FactRecord) -> WorldFactView {
    WorldFactView {
        fact_id: record.fact_id.clone(),
        text: record.text.clone(),
        source_event: record.source_event.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{RelationshipRecord, StrategyRecord};
    use crate::genesis;

    #[test]
    fn counterfactual_unapproved_private_changes_do_not_change_subject_view() {
        let baseline = genesis::state(1);
        let mut changed = baseline.clone();
        changed.world_facts.get_mut("fact-secret").unwrap().text = "S-DEMO-CHANGED".into();
        changed
            .perception_receipts
            .get_mut("receipt-a-secret")
            .unwrap()
            .payload = "private receipt changed".into();
        changed
            .perception_receipts
            .get_mut("receipt-a-secret")
            .unwrap()
            .source_event_ref = "private-source-event-changed".into();
        changed.memories.get_mut("memory-a-secret").unwrap().text = "private memory changed".into();
        changed.beliefs.get_mut("belief-a-secret").unwrap().text = "private belief changed".into();
        changed.affect.get_mut("npc-a").unwrap().text = "private affect changed".into();
        changed.personality.get_mut("npc-a").unwrap().text = "private personality changed".into();
        changed.goals.get_mut("npc-a").unwrap().text = "private goal changed".into();
        changed.relationships.insert(
            "relationship-a-private".into(),
            RelationshipRecord {
                record_id: "relationship-a-private".into(),
                owner_id: "npc-a".into(),
                target_id: "npc-b".into(),
                text: "private relationship changed".into(),
                version: 0,
            },
        );
        changed.strategies.insert(
            "strategy-a-private".into(),
            StrategyRecord {
                record_id: "strategy-a-private".into(),
                owner_id: "npc-a".into(),
                text: "private strategy changed".into(),
                version: 0,
                source_mode: "inference".into(),
                confidence_bps: Some(5000),
                evidence_receipts: Vec::new(),
                related_entity_ids: Vec::new(),
                supersedes: Vec::new(),
            },
        );

        let before = build_actor_view(&baseline, "npc-b").expect("baseline view");
        let after = build_actor_view(&changed, "npc-b").expect("counterfactual view");
        assert_eq!(before, after);
        assert_eq!(before.view_token, after.view_token);
    }

    #[test]
    fn counterfactual_approved_subject_change_changes_view_and_token() {
        let baseline = genesis::state(1);
        let mut changed = baseline.clone();
        changed.memories.get_mut("memory-b-rumor").unwrap().text = "主体B已获得新的合法记忆".into();
        changed
            .perception_receipts
            .get_mut("receipt-b-rumor")
            .unwrap()
            .payload = "主体B已获得新的合法receipt".into();

        let before = build_actor_view(&baseline, "npc-b").expect("baseline view");
        let after = build_actor_view(&changed, "npc-b").expect("changed view");
        assert_ne!(before, after);
        assert_ne!(before.view_token, after.view_token);
        assert!(
            after
                .memory_items
                .iter()
                .any(|memory| memory.text.contains("新的合法记忆"))
        );
    }

    #[test]
    fn actor_view_token_binds_world_and_branch_without_claiming_instance_identity() {
        let baseline = genesis::state(1);
        let mut other_world = baseline.clone();
        other_world.world_identity.world_id = "world-r1-other-fixture".into();
        other_world.world_identity.branch_id = "branch-other-fixture".into();

        let before = build_actor_view(&baseline, "npc-b").expect("baseline view");
        let after = build_actor_view(&other_world, "npc-b").expect("other world view");
        assert_ne!(before.view_token, after.view_token);
        assert_eq!(before.actor_id, after.actor_id);
    }
}
