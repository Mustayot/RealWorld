//! Original five-NPC/three-place baseline, isolated from runtime mechanics.
use crate::domain::*;
use std::collections::BTreeMap;
const GENESIS_EVENT_ID: &str = "genesis-01";

pub(crate) fn state(seed: u64) -> WorldState {
    let mut actors: BTreeMap<String, ActorRecord> = BTreeMap::new();
    actors.insert(
        "player".to_string(),
        ActorRecord {
            location_id: "hall".to_string(),
            credits: 3,
        },
    );
    let npc_loc = [
        ("npc-a", "hall"),
        ("npc-b", "reading_room"),
        ("npc-c", "archive"),
        ("npc-d", "hall"),
        ("npc-e", "reading_room"),
    ];
    for (id, loc) in npc_loc.iter() {
        actors.insert(
            (*id).to_string(),
            ActorRecord {
                location_id: (*loc).to_string(),
                credits: 3,
            },
        );
    }

    let mut locations: BTreeMap<String, LocationRecord> = BTreeMap::new();
    locations.insert(
        "hall".to_string(),
        LocationRecord {
            location_id: "hall".to_string(),
            name: "门厅".to_string(),
            adjacent: vec!["reading_room".to_string()],
        },
    );
    locations.insert(
        "reading_room".to_string(),
        LocationRecord {
            location_id: "reading_room".to_string(),
            name: "阅览室".to_string(),
            adjacent: vec!["hall".to_string(), "archive".to_string()],
        },
    );
    locations.insert(
        "archive".to_string(),
        LocationRecord {
            location_id: "archive".to_string(),
            name: "档案室".to_string(),
            adjacent: vec!["reading_room".to_string()],
        },
    );

    let mut items: BTreeMap<String, ItemRecord> = BTreeMap::new();
    for id in ["key-unique", "letter-sealed"] {
        items.insert(
            id.to_string(),
            ItemRecord {
                owner_id: "npc-a".to_string(),
                quantity: 1,
            },
        );
    }

    let mut principals: BTreeMap<String, PrincipalRecord> = BTreeMap::new();
    principals.insert(
        "player".to_string(),
        PrincipalRecord {
            actor_id: "player".to_string(),
            display_name: "Player".to_string(),
            kind: "player".to_string(),
        },
    );
    let npc_names = [
        ("npc-a", "林岑"),
        ("npc-b", "顾衡"),
        ("npc-c", "周遥"),
        ("npc-d", "许澄"),
        ("npc-e", "唐沐"),
    ];
    for (id, name) in npc_names.iter() {
        principals.insert(
            (*id).to_string(),
            PrincipalRecord {
                actor_id: (*id).to_string(),
                display_name: (*name).to_string(),
                kind: "npc".to_string(),
            },
        );
    }

    let mut world_facts: BTreeMap<String, FactRecord> = BTreeMap::new();
    world_facts.insert(
        "fact-secret".to_string(),
        FactRecord {
            fact_id: "fact-secret".to_string(),
            text: "密封信内容是S-DEMO-7Q".to_string(),
            source_event: GENESIS_EVENT_ID.to_string(),
        },
    );
    world_facts.insert(
        "fact-door".to_string(),
        FactRecord {
            fact_id: "fact-door".to_string(),
            text: "档案室门已锁".to_string(),
            source_event: GENESIS_EVENT_ID.to_string(),
        },
    );

    let mut receipts: BTreeMap<String, ReceiptRecord> = BTreeMap::new();
    receipts.insert(
        "receipt-a-secret".to_string(),
        ReceiptRecord {
            receipt_id: "receipt-a-secret".to_string(),
            observer_id: "npc-a".to_string(),
            perceived_sim_time_ms: 0,
            channel: "initial_authorized_knowledge".to_string(),
            payload: "密封信内容是S-DEMO-7Q".to_string(),
            source_event_ref: GENESIS_EVENT_ID.to_string(),
        },
    );
    receipts.insert(
        "receipt-b-rumor".to_string(),
        ReceiptRecord {
            receipt_id: "receipt-b-rumor".to_string(),
            observer_id: "npc-b".to_string(),
            perceived_sim_time_ms: 0,
            channel: "reported_statement".to_string(),
            payload: "有人声称密封信内容是S-DEMO-WRONG".to_string(),
            source_event_ref: GENESIS_EVENT_ID.to_string(),
        },
    );

    let mut memories: BTreeMap<String, MemoryRecord> = BTreeMap::new();
    memories.insert(
        "memory-a-secret".to_string(),
        MemoryRecord {
            memory_id: "memory-a-secret".to_string(),
            owner_id: "npc-a".to_string(),
            text: "密封信内容是S-DEMO-7Q".to_string(),
            evidence_receipts: vec!["receipt-a-secret".to_string()],
            version: 0,
        },
    );
    memories.insert(
        "memory-b-rumor".to_string(),
        MemoryRecord {
            memory_id: "memory-b-rumor".to_string(),
            owner_id: "npc-b".to_string(),
            text: "有人声称密封信内容是S-DEMO-WRONG".to_string(),
            evidence_receipts: vec!["receipt-b-rumor".to_string()],
            version: 0,
        },
    );

    let mut beliefs: BTreeMap<String, BeliefRecord> = BTreeMap::new();
    beliefs.insert(
        "belief-a-secret".to_string(),
        BeliefRecord {
            record_id: "belief-a-secret".to_string(),
            owner_id: "npc-a".to_string(),
            text: "密封信内容是演示秘密S-DEMO-7Q".to_string(),
            confidence_bps: 10_000,
            evidence_receipts: vec!["receipt-a-secret".to_string()],
            version: 0,
            source_mode: "observation".into(),
            related_entity_ids: Vec::new(),
            supersedes: Vec::new(),
        },
    );
    beliefs.insert(
        "belief-b-rumor".to_string(),
        BeliefRecord {
            record_id: "belief-b-rumor".to_string(),
            owner_id: "npc-b".to_string(),
            text: "听说密封信内容是S-DEMO-WRONG".to_string(),
            confidence_bps: 6_000,
            evidence_receipts: vec!["receipt-b-rumor".to_string()],
            version: 0,
            source_mode: "hearsay".into(),
            related_entity_ids: Vec::new(),
            supersedes: Vec::new(),
        },
    );

    let mut personality: BTreeMap<String, PersonalityRecord> = BTreeMap::new();
    let tendencies = [
        ("npc-a", "重视承诺，同时愿意核查关键证据"),
        ("npc-b", "重视效率和自身信息优势"),
        ("npc-c", "谨慎记录，允许依据新证据修正"),
        ("npc-d", "注重程序，也愿意合作"),
        ("npc-e", "重视互惠并保留不确定判断"),
    ];
    for (id, text) in tendencies.iter() {
        personality.insert(
            (*id).to_string(),
            PersonalityRecord {
                owner_id: (*id).to_string(),
                text: (*text).to_string(),
                version: 0,
            },
        );
    }

    let mut affect: BTreeMap<String, AffectRecord> = BTreeMap::new();
    for id in ["player", "npc-a", "npc-b", "npc-c", "npc-d", "npc-e"] {
        affect.insert(
            id.to_string(),
            AffectRecord {
                owner_id: id.to_string(),
                text: "中性".to_string(),
                version: 0,
            },
        );
    }

    let goals = [
        ("npc-a", "按合法流程保护密封信并安排交接"),
        ("npc-b", "在规则允许下取得档案资料"),
        ("npc-c", "核对档案目录并维护记录"),
        ("npc-d", "维持门厅秩序并协调取件"),
        ("npc-e", "查明矛盾消息且保护合作关系"),
    ];
    let mut goal_map: BTreeMap<String, GoalRecord> = BTreeMap::new();
    for (id, text) in goals.iter() {
        goal_map.insert(
            (*id).to_string(),
            GoalRecord {
                goal_id: format!("goal-{id}"),
                owner_id: (*id).to_string(),
                text: (*text).to_string(),
                version: 0,
            },
        );
    }

    let mut resource_manifest: BTreeMap<String, ResourceManifestEntry> = BTreeMap::new();
    resource_manifest.insert(
        "r1-original-text".to_string(),
        ResourceManifestEntry {
            resource_id: "r1-original-text".to_string(),
            kind: "original_fixture_text".to_string(),
            path_scope: "this design artifact".to_string(),
            license_status: "Original experimental text; no upstream assets bundled".to_string(),
        },
    );

    WorldState {
        world_identity: WorldIdentity {
            world_id: "world-r1-baseline".to_string(),
            branch_id: "branch-baseline".to_string(),
            genesis_event_id: GENESIS_EVENT_ID.to_string(),
        },
        versions: Versions {
            schema_version: "r1.protocol/0.1".into(),
            perception_version: "r1.perception/0.1".into(),
            observation_version: "r1.observation/0.1".into(),
            mind_update_version: "r1.mind/0.1".into(),
            retrieval_version: "r1.retrieval/0.1".into(),
            prng_version: "splitmix64/1".into(),
            rule_version: "r1.rules/0.1".to_string(),
            reducer_version: "r1.reducer/0.1".to_string(),
            scheduler_version: "r1.scheduler/0.1".to_string(),
            tie_break_policy_version: "r1.tie-break/0.1".to_string(),
        },
        sim_time_ms: 0,
        physical_state: PhysicalState {
            actors,
            locations,
            items,
            archive_door_locked: true,
        },
        world_facts,
        principals,
        perception_receipts: receipts,
        memories,
        summaries: BTreeMap::new(),
        beliefs,
        relationships: BTreeMap::new(),
        affect,
        personality,
        interpretations: BTreeMap::new(),
        goals: goal_map,
        plans: BTreeMap::new(),
        strategies: BTreeMap::new(),
        mind_obligations: BTreeMap::new(),
        scheduled_tasks: BTreeMap::new(),
        cancelled_tasks: BTreeMap::new(),
        action_workflows: BTreeMap::new(),
        inflight_actions: BTreeMap::new(),
        observations: BTreeMap::new(),
        response_barriers: BTreeMap::new(),
        accepted_command_results: BTreeMap::new(),
        outbox_obligations: BTreeMap::new(),
        rng_state: RngStateRecord {
            algorithm: "splitmix64".to_string(),
            version: "1".to_string(),
            state: seed,
            draws: 0,
            zero_time_steps: 0,
        },
        resource_manifest,
        frontier_admissions: BTreeMap::new(),
        frontier_groups: BTreeMap::new(),
        actor_fairness: BTreeMap::new(),
        frontier_progress_budget: None,
        goal_progress: BTreeMap::new(),
        decision_opportunities: BTreeMap::new(),
        goal_plans: BTreeMap::new(),
        replan_audits: BTreeMap::new(),
        experiment_fork_origins: BTreeMap::new(),
    }
}
