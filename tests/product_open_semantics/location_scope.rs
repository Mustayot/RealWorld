//! Identity-matching control, not a test that a model discovered the seeded ID.
use super::fixture::{
    Wire, Workspace, bind, cli, event_bytes, events, init_pack, proposal, replay, withhold,
};
use realworld::product_world::{ARCHIVE_WORLD_ID, MOUNTAIN_INN_WORLD_ID};
use serde_json::{Value, json};

const PUBLISH: &str = "Compare the two places with the same name.";
const INSPECT: &str = "Which of those conventions applies here?";

fn precedent(source: &str, key: &str, scope: &str) -> Value {
    json!({"op":"precedent_add","op_key":key,"scope_refs":[scope],"source_refs":[source],
        "evidence_refs":[source],"conditions_text":"working hours","exclusions_text":"after closing","result_text":key})
}

#[test]
fn canonical_seed_location_is_not_an_unrelated_runtime_entity_with_the_same_name() {
    for (pack, location) in [
        (ARCHIVE_WORLD_ID, "loc-commons"),
        (MOUNTAIN_INN_WORLD_ID, "loc-inn"),
    ] {
        let root = Workspace::new();
        let world = root.0.join("world");
        init_pack(&world, pack);
        // Only the publishing fixture knows these independently verified reference IDs.
        // The reading fixture enumerates the actual role-scoped product field instead.
        let log = events(&event_bytes(&world));
        let rooms: Vec<_> = log
            .iter()
            .flat_map(|e| e["normalized_changes"].as_array().unwrap())
            .filter(|c| {
                c["op"] == "entity_create"
                    && c["data"]["semantic_kind"] == "location"
                    && c["data"]["label"] == location
            })
            .collect();
        assert_eq!(rooms.len(), 1);
        let original = rooms[0]["data"]["entity_id"].as_str().unwrap().to_owned();
        let seeded = original.clone();
        let server = bind(&world, 2, move |w: &Wire| {
            let source = format!("entity:location:{location}");
            assert_eq!(w.state("current_location"), location);
            assert!(w.stable_rule(&source).is_some());
            match w.input() {
                Some(PUBLISH) => proposal(
                    &source,
                    json!([
                        {"op":"entity_create","op_key":"signboard","local_ref":"$other","source_refs":[source],
                           "semantic_kind":"location","label":location,"profile_text":"A separate newly named place."},
                        precedent(&source,"original",&seeded),precedent(&source,"other","$other"),
                        precedent(&source,"logical",location)
                    ]),
                ),
                Some(INSPECT) => {
                    let applicable = w.state("scoped_precedents").as_array().unwrap();
                    let mut names: Vec<_> = applicable
                        .iter()
                        .map(|r| r["result_text"].as_str().unwrap())
                        .collect();
                    names.sort_unstable();
                    assert_eq!(names, ["logical", "original"]);
                    withhold("clarify") // This read-only probe must not write another world fact.
                }
                _ => panic!("unplanned location scope test"),
            }
        });
        cli(&world, "play", &format!("{PUBLISH}\n/quit\n"), true);
        let published = event_bytes(&world);
        let last = events(&published).pop().unwrap();
        let changes = last["normalized_changes"].as_array().unwrap();
        assert_eq!(changes.len(), 4);
        let decoy = &changes[0]["data"]["entity_id"];
        assert_ne!(decoy, &json!(original));
        assert_eq!(changes[1]["data"]["scope_refs"], json!([original]));
        assert_eq!(changes[2]["data"]["scope_refs"], json!([decoy]));
        cli(
            &world,
            "play",
            &format!("/resume\n{INSPECT}\n/quit\n"),
            true,
        );
        assert_eq!(event_bytes(&world), published);
        assert_eq!(
            replay(&world)["player_view"]["scoped_precedents"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(server.request_count(), 2);
    }
}
