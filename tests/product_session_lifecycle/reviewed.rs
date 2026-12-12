//! Drive fresh Demo processes; inspect saved wire evidence, not the responder.
use super::*;

const HARBOR: &str = include_str!("../../docs/examples/reflection.json");
const ICEHOUSE: &str = include_str!("../../docs/examples/messenger.json");

fn init(root: &Path, material: &str) -> Output {
    let source = root.with_extension("json");
    fs::write(&source, material).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .arg("init")
        .arg("--session")
        .arg(root)
        .arg("--reviewed-world")
        .arg(&source)
        .output_with_input(&[])
        .unwrap();
    // No caller-owned source survives to help a reader or child.
    fs::remove_file(source).unwrap();
    output
}

fn replay(f: &Fixture) -> Value {
    let before = snapshot(&f.0);
    let output = f.run("replay", "");
    assert_success(&output);
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["live_posts"], 0);
    assert_eq!(snapshot(&f.0), before);
    result
}

fn request(f: &Fixture, step: usize, actor: &str) -> String {
    let path =
        f.0.join("evidence")
            .join(format!("step-{step:03}-{actor}-ActorIntent.request.json"));
    let request: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let stable: Value =
        serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
    stable.to_string()
}

fn law_source(stable: &str) -> Value {
    let sections: Vec<Value> = serde_json::from_str(stable).unwrap();
    let matches: Vec<_> = sections
        .iter()
        .filter(|section| section["section"] == "stable_sources")
        .flat_map(|section| section["sources"].as_array().unwrap())
        .filter(|source| {
            source["kind"] == "pack_rule"
                && source["local_id"] == "reviewed:law:reflection:effective-ms:0"
        })
        .collect();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["read_scope"], "public");
    assert_eq!(matches[0]["content_scope"], "public");
    matches[0]["payload"]["text"].clone()
}

#[test]
fn renamed_origins_preserve_the_scoped_law_on_the_wire() {
    for (input, destination) in [(HARBOR, "yard"), (ICEHOUSE, "study")] {
        let mut world: Value = serde_json::from_str(input).unwrap();
        let law = world["material"][0]["text"].clone();
        world["locations"][1]["name"] = json!("Bright Terrace");
        world["locations"][1]["aliases"] = json!(["balcony"]);
        world["actors"][1]["name"] = json!("Sam");
        let f = Fixture::empty("renamed");
        assert_success(&init(&f.0, &world.to_string()));
        assert_success(&f.run("play", "/look\ngo balcony\n/step\n/quit\n"));
        assert_eq!(law_source(&request(&f, 0, "player")), law);
        assert_eq!(law_source(&request(&f, 1, "porter")), law);
        assert_eq!(replay(&f)["player_view"]["location_id"], destination);
    }
}

#[test]
fn reviewed_origins_resolve_independently_across_processes_and_forks() {
    let harbor = Fixture::empty("harbor");
    let icehouse = Fixture::empty("icehouse");
    assert_success(&init(&harbor.0, HARBOR));
    assert_success(&init(&icehouse.0, ICEHOUSE));
    let a: Value = serde_json::from_str(HARBOR).unwrap();
    let b: Value = serde_json::from_str(ICEHOUSE).unwrap();
    for (parent, world, other, destination, alias) in [
        (&harbor, &a, &b, "yard", "workshop"),
        (&icehouse, &b, &a, "study", "porch"),
    ] {
        let start = &world["actors"][0]["location"];
        let law = world["material"][0]["text"].as_str().unwrap();
        let profile = &world["actors"][1]["profile"];
        let seed = replay(parent);
        assert_eq!(seed["world_id"], world["world_id"]);
        assert_eq!(seed["player_view"]["location_id"], *start);
        let count = world["actors"].as_array().unwrap().len() - 1;
        assert_eq!(seed["replayed_seq"], count + 2);
        assert_success(&parent.run("play", "/wait\n/quit\n"));
        let child = Fixture::empty("reviewed-child");
        let output = parent.run(
            "play",
            &format!("/resume\n/fork {}\ngo {alias}\n/quit\n", child.0.display()),
        );
        assert_success(&output);
        let player = request(parent, count, "player");
        let owner = request(parent, 0, "porter");
        for wire in [&owner, &player] {
            assert_eq!(law_source(wire), law);
            assert!(!wire.contains(other["material"][0]["text"].as_str().unwrap()));
            for key in ["goal", "secret"] {
                assert!(!wire.contains(other["actors"][1]["profile"][key].as_str().unwrap()));
            }
        }
        for key in ["goal", "secret"] {
            let private = profile[key].as_str().unwrap();
            assert!(owner.contains(private));
            assert!(!player.contains(private));
            assert!(!seed.to_string().contains(private));
        }
        if count == 1 {
            assert!(
                owner.contains("reviewed:rumor:sighting:effective-ms:490:attributed-to:player")
            );
            assert!(!player.contains("A lantern crossed the channel alone."));
        } else {
            assert!(request(parent, 1, "boatman").contains("The weir may yet freeze."));
            assert!(!owner.contains("The weir may yet freeze."));
            assert!(!player.contains("The weir may yet freeze."));
            assert!(request(parent, 5, "weatherman").contains(law));
        }
        let after = replay(parent);
        assert_eq!(after["player_view"]["location_id"], destination);
        assert_eq!(replay(&child)["player_view"]["location_id"], *start);
        assert_success(&child.run("play", "/wait\n/quit\n"));
        assert_eq!(replay(parent), after);
        assert_eq!(replay(&child)["player_view"]["location_id"], *start);
        assert!(request(&child, count, "porter").contains(law));
    }
}

#[test]
fn destination_terms_are_unique_as_actually_looked_up() {
    let f = Fixture::empty("reviewed-terms");
    for (first, second) in [
        ("Harbor", "Harbor!"),
        ("Harbor", "Harbor。！"),
        ("pier", "pier！"),
        ("quay", "quay!"),
        ("quay", "！!"),
    ] {
        let mut world: Value = serde_json::from_str(HARBOR).unwrap();
        if first == "Harbor" {
            world["locations"][0]["name"] = json!(first);
        }
        world["locations"][1]["aliases"] = json!([second]);
        let bad = init(&f.0, &world.to_string());
        assert!(!bad.status.success(), "{first} vs {second}");
        assert!(!f.0.exists());
    }
    let unique = HARBOR.replace("workshop", "Market!");
    assert_success(&init(&f.0, &unique));
    assert_success(&f.run("play", "go Market！\n/quit\n"));
    assert_eq!(replay(&f)["player_view"]["location_id"], "yard");
}

#[test]
fn invalid_or_missing_reviewed_material_never_selects_a_registered_world() {
    let f = Fixture::empty("reviewed-errors");
    for bad in [
        HARBOR.replace("private:porter", "private:ghost"),
        HARBOR.replace("reviewed-harbor", "product-demo-archive-v1"),
        HARBOR.replace("workshop", "pier"),
        HARBOR.replace("500,", "20,"),
        HARBOR.replace("origin_ms\": 500", "origin_ms\": 400, \"origin_ms\": 500"),
        " ".repeat(65537),
    ] {
        assert!(!init(&f.0, &bad).status.success());
        assert!(!f.0.exists());
    }
    assert_success(&init(&f.0, HARBOR));
    let path = f.0.join("reviewed-world.json");
    let original = fs::read(&path).unwrap();
    let before = snapshot(&f.0);
    for replacement in [
        Some(ICEHOUSE.to_owned()),
        Some(HARBOR.replace("pier", "berth")),
        Some(HARBOR.replace("f0277bb5", "00277bb5")),
        None,
    ] {
        if let Some(contents) = replacement {
            fs::write(&path, contents).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        assert!(!f.run("replay", "").status.success());
        assert!(!f.run("play", "/quit\n").status.success());
        assert_eq!(snapshot(&f.0), before);
    }
    fs::write(path, original).unwrap();
    assert_eq!(replay(&f)["world_id"], "reviewed-harbor");
}
