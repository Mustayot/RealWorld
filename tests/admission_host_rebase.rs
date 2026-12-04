use realworld::research_context::ResearchSource;
use realworld::{ResearchHost, ResearchRole, ResearchWorldPack, WorldPackSnapshot, WorldRule};
use serde_json::json;

const WORLD_ID: &str = "g2-b03-rebase-test-world";
const BRANCH_ID: &str = "g2-b03-rebase-test-branch";

fn test_host() -> ResearchHost {
    let actors = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
    let locations = ["loc-archive", "loc-mirror", "loc-commons"];
    let mut rules = vec![WorldRule::public(
        "world:g2-b03",
        "synthetic B03 test world",
    )];
    for location in locations {
        rules.push(WorldRule::public(
            format!("entity:location:{location}"),
            format!("test location {location}"),
        ));
    }
    for actor in actors {
        rules.push(WorldRule::public(
            format!("entity:actor:{actor}"),
            format!("test actor {actor}"),
        ));
        rules.push(WorldRule::public(
            format!("position:{actor}:loc-archive"),
            format!("initial test position {actor}"),
        ));
        rules.push(WorldRule {
            rule_ref: format!("private:{actor}:secret"),
            text: format!("P0_PRIVATE_SENTINEL_{}", actor.to_ascii_uppercase()),
            access_scope: format!("private:{actor}"),
            formal_constraint: None,
        });
    }
    let pack =
        WorldPackSnapshot::new(WORLD_ID, "g2-b03-rebase-test-pack", rules).expect("world pack");
    let research_pack = ResearchWorldPack::from_pack(pack, actors, locations);
    ResearchHost::new_mock(research_pack, BRANCH_ID, "g2-b03-rebase-test-session")
        .expect("research host")
}

#[test]
fn public_private_prefix_is_rejected_before_pending_call() {
    let mut host = test_host();
    let forged_public_source = ResearchSource::new_public(
        WORLD_ID,
        BRANCH_ID,
        "private:npc-b:forged-public",
        "pack_rule",
        json!({"text": "P0_PRIVATE_SENTINEL_NPC_B"}),
    )
    .expect("forged source");

    let result = host.prepare_call_for_actor_with_material_and_public_sources(
        ResearchRole::ActorIntent,
        "g2-b03-forged-public-source",
        "npc-a",
        &host.head().pack_digest.clone(),
        &[forged_public_source],
    );

    let error = result.expect_err("public private-prefix source must fail closed");
    assert_eq!(error.code(), "UNAUTHORIZED_SOURCE");
    assert_eq!(
        host.call_state("research-call-0").expect("call state"),
        None
    );
}

#[test]
fn accepted_g2_scoped_entrypoint_remains_in_rebased_host() {
    let source = include_str!("../src/research_host.rs");
    assert!(source.contains("prepare_call_for_actor_with_material_and_scoped_sources"));
    assert!(source.contains("\"scoped_memory\" | \"scoped_belief\" | \"scoped_retrieval\""));
}
