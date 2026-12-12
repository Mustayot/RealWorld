//! Bounded, test-only compiler. The static pack ABI requires a process-lifetime
//! arena, so this intentionally cannot be used as a runtime or network loader.
use super::*;
use crate::{Action, ActionIntent, ActionStep};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviewed {
    source: &'static str,
    origin: u64,
    effective: u64,
    world: Input,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "'de: 'static"))]
struct Vocabulary {
    location_aliases: Vec<(&'static str, Vec<&'static str>)>,
    investigations: Vec<Shortcut>,
    interactions: Vec<Shortcut>,
    transfer_items: Vec<(&'static str, Vec<&'static str>)>,
    transfer_recipients: Vec<&'static str>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shortcut {
    target_id: &'static str,
    affordance_id: &'static str,
    phrases: Vec<&'static str>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    world_id: &'static str,
    revision: &'static str,
    seed_actor: &'static str,
    seed_ref: &'static str,
    seed_mode: &'static str,
    npc_ids: Vec<&'static str>,
    location_ids: Vec<&'static str>,
    locations: Vec<(&'static str, &'static str, &'static str)>,
    routes: Vec<(&'static str, &'static str)>,
    actors: Vec<(&'static str, &'static str, &'static str, &'static str)>,
    profiles: Vec<(
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    )>,
    objects: Vec<ObjectSpec>,
    environments: Vec<EnvironmentSpec>,
    conflicts: Vec<ConflictSpec>,
    semantic_rules: Vec<SemanticRuleSpec>,
    affordances: Vec<AffordanceSpec>,
    affordance_rule_order: Vec<(&'static str, &'static str)>,
    initial_facts: Vec<InitialFactSpec>,
    entity_rule_ids: Vec<&'static str>,
    additional_rules: Vec<AdditionalRuleSpec>,
    extended_material: bool,
    player_vocabulary: Vocabulary,
}

fn freeze<T>(v: Vec<T>) -> &'static [T] {
    Box::leak(v.into_boxed_slice())
}
fn compile(value: Value) -> Result<ProductWorldFixture> {
    let invalid = || Error::new("INVALID_PRODUCT_FIXTURE");
    let bytes = Box::leak(
        serde_json::to_string(&value)
            .map_err(|_| invalid())?
            .into_boxed_str(),
    );
    let reviewed: Reviewed = serde_json::from_str(bytes).map_err(|_| invalid())?;
    let w = reviewed.world;
    if reviewed.effective > reviewed.origin
        || reviewed.source != w.seed_ref
        || w.seed_actor != SEED_ACTOR
        || w.seed_mode != PRODUCT_SEED_MODE
        || w.profiles.len() != w.npc_ids.len()
    {
        return Err(invalid());
    }
    let aliases = |v: Vec<(&'static str, Vec<&'static str>)>| {
        freeze(v.into_iter().map(|(k, v)| (k, freeze(v))).collect())
    };
    let shortcuts = |v: Vec<Shortcut>| {
        freeze(
            v.into_iter()
                .map(|s| InteractionShortcut {
                    target_id: s.target_id,
                    affordance_id: s.affordance_id,
                    phrases: freeze(s.phrases),
                })
                .collect(),
        )
    };
    let v = w.player_vocabulary;
    let definition = Box::leak(Box::new(WorldDefinition {
        world_id: w.world_id,
        revision: w.revision,
        seed_actor: w.seed_actor,
        seed_ref: w.seed_ref,
        seed_mode: w.seed_mode,
        npc_ids: freeze(w.npc_ids),
        location_ids: freeze(w.location_ids),
        locations: freeze(w.locations),
        routes: freeze(w.routes),
        actors: freeze(w.actors),
        profiles: freeze(w.profiles),
        objects: freeze(w.objects),
        environments: freeze(w.environments),
        conflicts: freeze(w.conflicts),
        semantic_rules: freeze(w.semantic_rules),
        affordances: freeze(w.affordances),
        affordance_rule_order: freeze(w.affordance_rule_order),
        initial_facts: freeze(w.initial_facts),
        entity_rule_ids: freeze(w.entity_rule_ids),
        additional_rules: freeze(w.additional_rules),
        extended_material: w.extended_material,
        player_vocabulary: PlayerVocabularySpec {
            location_aliases: aliases(v.location_aliases),
            investigations: shortcuts(v.investigations),
            interactions: shortcuts(v.interactions),
            transfer_items: aliases(v.transfer_items),
            transfer_recipients: freeze(v.transfer_recipients),
        },
    }));
    let fixture = ProductWorldFixture {
        definition: Definition::Builtin(definition),
        research_pack: build_research_pack(definition)?,
    };
    fixture.validate()?;
    let public = fixture.public_material().to_string();
    for &(actor, _, _, _, secret) in definition.profiles {
        if !secret.is_empty()
            && (public.contains(secret)
                || fixture.open_pack().rules.iter().any(|rule| {
                    rule.access_scope != format!("private:{actor}") && rule.text.contains(secret)
                }))
        {
            return Err(invalid());
        }
    }
    Ok(fixture)
}

fn coast() -> Value {
    json!({"source":"product:quay:SEED/NOT_LIVE","origin":20,"effective":15,"world":{
        "world_id":"product-demo-quay","revision":"1","seed_actor":"product-seed","seed_ref":"product:quay:SEED/NOT_LIVE","seed_mode":"SEED/NOT_LIVE",
        "npc_ids":["porter","clerk","pilot","guard","cook"],"location_ids":["dock","hall","yard"],
        "locations":[["dock","Quay","The tide mark is unknown."],["hall","Customs","No arrival is registered."],["yard","Shipyard","A bell rings."]],
        "routes":[["dock","hall"],["hall","dock"],["hall","yard"],["yard","hall"]],
        "actors":[["player","Visitor","traveller","dock"],["porter","Pia","porter","dock"],["clerk","Ren","clerk","hall"],["pilot","Sky","pilot","dock"],["guard","Ari","guard","yard"],["cook","Jo","cook","hall"]],
        "profiles":[["porter","Check the bell.","The ship arrived.","calm","Rumor: coral freight"],["clerk","Audit the board.","The ship never arrived.","curious",""],["pilot","Check lines.","Wind veers.","steady",""],["guard","Wait.","Shift ends soon.","alert",""],["cook","Gather food.","Guests expected.","patient",""]],
        "objects":[],"environments":[],"conflicts":[],"semantic_rules":[],"affordances":[],"affordance_rule_order":[],
        "initial_facts":[],"entity_rule_ids":[],"additional_rules":[],"extended_material":true,
        "player_vocabulary":{"location_aliases":[["dock",["pier"]]],"investigations":[],"interactions":[],"transfer_items":[],"transfer_recipients":[]}
    }})
}

#[test]
fn reviewed_pack_is_strict_and_preserves_archive_identity() {
    let archive = ProductWorldFixture::new().unwrap();
    let compiled=compile(json!({"source":archive.builtin().seed_ref,"origin":0,"effective":0,"world":archive.builtin()})).unwrap();
    assert_eq!(compiled.open_pack().digest, archive.open_pack().digest);
    let seed = |f: &ProductWorldFixture| {
        let mut world = OpenRuntime::new_in_memory(f.open_pack().clone()).unwrap();
        seed_open_runtime(&mut world, f).unwrap();
        let views: Vec<_> = f
            .npc_ids()
            .iter()
            .map(|actor| json!(crate::product_view::read_product_actor(&world, f, actor).unwrap()))
            .collect();
        (
            world.events().unwrap(),
            views,
            json!(crate::product_view::read_product_player(&world, f).unwrap()),
        )
    };
    assert_eq!(seed(&compiled), seed(&archive));
    for (pointer, value) in [
        ("/effective", json!(21)),
        ("/world/actors/1/0", json!("clerk")),
        ("/world/actors/2/3", json!("nowhere")),
        (
            "/world/player_vocabulary/location_aliases/0/1/0",
            json!("hall"),
        ),
        ("/world/locations/0/2", json!("Rumor: coral freight")),
    ] {
        let mut bad = coast();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(compile(bad).is_err(), "{pointer}");
    }
}

#[test]
fn third_setting_acts_reopens_replays_and_forks_without_a_registered_loader() {
    let f = compile(coast()).unwrap();
    let mut changed = coast();
    changed["world"]["actors"][1][3] = json!("hall");
    assert_ne!(
        compile(changed).unwrap().open_pack().digest,
        f.open_pack().digest
    );
    assert!(ProductWorldFixture::for_world_id(f.world_id()).is_err());
    assert_eq!(f.player_vocabulary().location_id("pier"), Some("dock"));
    let root = std::env::temp_dir().join(format!(
        "reviewed-world-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("parent");
    let pack = f.open_pack().clone();
    let mut world = OpenRuntime::create(&path, pack.clone()).unwrap();
    seed::commit_first_reviewed(&mut world, &f).unwrap();
    let original = world.events().unwrap();
    drop(world);
    let mut world = OpenRuntime::open(&path, pack.clone()).unwrap();
    seed_open_runtime(&mut world, &f).unwrap();
    assert!(world.events().unwrap().starts_with(&original));
    for actor in &f.npc_ids() {
        let sources = pack.authorized_source_refs(Some(actor));
        assert_eq!(
            sources.iter().any(|id| id == "private:porter:secret"),
            *actor == "porter"
        );
    }
    let initial = world.projection().unwrap();
    let mapping: std::collections::BTreeMap<_, _> = initial
        .entities
        .values()
        .map(|e| (&e.label, &e.entity_id))
        .collect();
    assert_eq!(mapping.len(), 9);
    assert_eq!(
        Some(mapping[&"dock".to_owned()].as_str()),
        f.canonical_location(&initial, "dock")
    );
    let mut futures = Vec::new();
    for (branch, action) in [
        (
            "move",
            Action::Move {
                destination_id: "hall".into(),
            },
        ),
        ("stay", Action::wait(10)),
    ] {
        let child = root.join(branch);
        let mut runtime = OpenRuntime::create_fork_from_projection(
            &child,
            pack.clone(),
            &initial,
            branch,
            "quay-origin",
        )
        .unwrap();
        let intent = ActionIntent::with_id(
            "choice",
            vec![ActionStep {
                step_id: "choose".into(),
                depends_on: vec![],
                action,
            }],
        )
        .unwrap();
        runtime
            .product_submit_player_action("choose", intent)
            .unwrap();
        drop(runtime);
        let runtime = OpenRuntime::open_with_branch(&child, pack.clone(), branch).unwrap();
        assert_eq!(
            runtime.replay_offline().unwrap(),
            runtime.projection().unwrap()
        );
        futures.push(
            crate::product_view::read_product_player(&runtime, &f)
                .unwrap()
                .location_id
                .unwrap(),
        );
    }
    assert_eq!(futures, ["hall", "dock"]);
    drop(world);
    let parent = OpenRuntime::open(&path, pack).unwrap();
    assert_eq!(parent.replay_offline().unwrap(), initial);
}
