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
        // Stable ID resolves the initial tie, independently of source order.
        let mut ids: Vec<_> = world["actors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|a| a["id"].as_str())
            .filter(|id| *id != "player")
            .collect();
        ids.sort_unstable();
        assert!(ids.contains(&"porter"));
        let steps = "/step\n".repeat(ids.len());
        assert_success(&f.run("play", &format!("/look\ngo balcony\n{steps}/quit\n")));
        assert_eq!(law_source(&request(&f, 0, "player")), law);
        for (step, id) in ids.iter().enumerate() {
            assert_eq!(law_source(&request(&f, step + 1, id)), law);
        }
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

fn demo(options: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(options)
        .output_with_input(&[])
        .unwrap()
}

fn ferry() -> Value {
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/examples/ferry-roles.json"
    );
    let review = demo(&["source-review", "--input", source, "--entry", "dawn"]);
    assert_success(&review);
    let preview: Value = serde_json::from_slice(&review.stdout).unwrap();
    let compiled = demo(&[
        "source-compile",
        "--input",
        source,
        "--entry",
        "dawn",
        "--accept",
        preview["accept"].as_str().unwrap(),
    ]);
    assert_success(&compiled);
    serde_json::from_slice(&compiled.stdout).unwrap()
}

#[test]
fn reviewed_role_is_selected_once_then_follows_the_history() {
    let origin = ferry();
    let f = Fixture::empty("ferry");
    let child = Fixture::empty("ferry-branch");
    let path = f.0.with_extension("json");
    fs::write(&path, origin.to_string()).unwrap();
    let source = path.to_str().unwrap();
    let cast = demo(&["roles", "--reviewed-world", source]);
    assert_success(&cast);
    assert_eq!(
        serde_json::from_slice::<Value>(&cast.stdout).unwrap(),
        json!([{"id":"liv","name":"Liv","role":"ferry keeper"},{"id":"noor","name":"Noor","role":"apprentice"}])
    );
    let dir = f.0.to_str().unwrap();
    assert_success(&demo(&[
        "init",
        "--session",
        dir,
        "--reviewed-world",
        source,
        "--role",
        "liv",
    ]));
    fs::remove_file(path).unwrap();
    let before = replay(&f);
    assert_eq!(before["player_view"]["location_id"], "pier");
    let output = f.run(
        "play",
        "/recall\n/say I am staying here.\ngo upstairs\n/quit\n",
    );
    assert_success(&output);
    let text = String::from_utf8(output.stdout).unwrap();
    for term in [
        "你是Liv",
        "旧日关系",
        "upstairs steps",
        "当时以为",
        "仍不确定",
        "Noor当时说",
        "Noor、Kit",
    ] {
        assert!(text.contains(term), "{text}");
    }
    for term in [
        "fifth board",
        "Willow Bank",
        "Liv taught me",
        "first morning here",
    ] {
        assert!(!text.contains(term), "{text}");
    }
    let after = replay(&f);
    assert_eq!(after["player_view"]["location_id"], "loft");
    let session = ProductSession::open(&f.0, None).unwrap();
    let principal = session.banner()["player_identity"].clone();
    drop(session);
    for verb in ["replay", "play", "command-stream"] {
        assert!(
            !demo(&[verb, "--session", dir, "--role", "noor"])
                .status
                .success()
        );
    }
    let fork = f.run(
        "command-stream",
        &format!("/resume\n/recall\n/fork {}\n/quit\n", child.0.display()),
    );
    assert_success(&fork);
    assert!(
        String::from_utf8(fork.stdout)
            .unwrap()
            .contains("upstairs steps")
    );
    let binding = fs::read(f.0.join("reviewed-world.json")).unwrap();
    assert_eq!(
        binding,
        fs::read(child.0.join("reviewed-world.json")).unwrap()
    );
    let mut origin: Value = serde_json::from_slice(&binding).unwrap();
    assert_eq!(origin["casting"]["selected"], "liv");
    let child_session = ProductSession::open(&child.0, None).unwrap();
    assert_ne!(child_session.banner()["player_identity"], principal);
    assert_eq!(child_session.banner()["player_role"]["id"], "liv");
    drop(child_session);
    assert_success(&child.run("command-stream", "/recall\ngo wharf\n/quit\n"));
    assert_eq!(replay(&child)["player_view"]["location_id"], "pier");
    assert_eq!(replay(&f), after);
    origin["casting"]["selected"] = json!("noor");
    fs::write(f.0.join("reviewed-world.json"), origin.to_string()).unwrap();
    let checkpoint = snapshot(&f.0);
    for verb in ["replay", "play"] {
        assert!(!f.run(verb, "/quit\n").status.success());
        assert_eq!(snapshot(&f.0), checkpoint);
    }
    fs::write(f.0.join("reviewed-world.json"), binding).unwrap();
    let ledger = f.0.join("product_slots.json");
    let mut slots = checkpoint["slots"].clone();
    slots["slots"]["product-player-slot-r0-s0"]["actor_id"] = json!("liv");
    fs::write(ledger, slots.to_string()).unwrap();
    assert!(!f.run("play", "/quit\n").status.success());
    assert_eq!(
        snapshot(&f.0)["world_projection"],
        checkpoint["world_projection"]
    );
}

#[test]
fn reviewed_role_rejects_ambiguous_and_unauthorized_origins_before_publication() {
    let origin = ferry();
    let f = Fixture::empty("unbound");
    let path = f.0.with_extension("json");
    let start = |doc: &Value, options: &[&str]| {
        fs::write(&path, doc.to_string()).unwrap();
        let mut args = vec![
            "init",
            "--session",
            f.0.to_str().unwrap(),
            "--reviewed-world",
            path.to_str().unwrap(),
        ];
        args.extend(options);
        assert!(!demo(&args).status.success(), "{options:?}");
        assert!(!f.0.exists());
    };
    for options in [
        &[][..],
        &["--role", "kit"],
        &["--role", "Liv"],
        &["--role", "player"],
        &["--role", "liv", "--role", "noor"],
        &["--world", "any"],
    ] {
        start(&origin, options);
    }
    for (pointer, value) in [
        ("/casting/playable", json!(["liv", "liv"])),
        ("/casting/playable", json!(["liv", "ghost"])),
        ("/casting/selected", json!("noor")),
        ("/actors/1/id", json!("liv")),
        ("/actors/1/id", json!("player")),
        ("/material/2/scope", json!("private:player")),
        ("/index/units/0/owner", json!("player")),
        ("/schema_version", json!("realworld.reviewed-world/2")),
        (
            "/material/2/text",
            json!("A shell lies beneath the fifth board."),
        ),
    ] {
        let mut bad = origin.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        start(&bad, &["--role", "liv"]);
    }
    start(
        &serde_json::from_str(HARBOR).unwrap(),
        &["--role", "porter"],
    );
    fs::remove_file(path).unwrap();
}

fn visit(input: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .arg("visit")
        .output_with_input(input.as_bytes())
        .unwrap()
}

#[test]
fn visit_selects_the_reviewed_person_then_resumes_each_life_independently() {
    let original = Fixture::empty("first life");
    let alternate = Fixture::empty("second life");
    let fork = Fixture::empty("third life");
    let shipped = include_bytes!("../../docs/examples/ferry-dawn.json");
    let opening: Value = serde_json::from_slice(shipped).unwrap();
    assert_eq!(opening, ferry(), "shipped ferry opening changed");
    let path = original.0.with_extension("json");
    fs::write(&path, shipped).unwrap();
    let start = |life: &Fixture, answers: &str| {
        visit(&format!(
            "1\n{}\n{}\n{answers}",
            path.display(),
            life.0.display()
        ))
    };
    for bad in ["", "0\n", "3\n", "liv\n", "1 extra\n"] {
        assert!(!start(&original, bad).status.success());
        assert!(!original.0.exists());
    }
    let first = start(
        &original,
        &format!(
            "1\n/recall\n/resume\n/say I am postponing the crossing.\n/fork {}\ngo upstairs\n/quit\n",
            fork.0.display()
        ),
    );
    assert_success(&first);
    let text = String::from_utf8(first.stdout).unwrap();
    for visible in [
        "dawn",
        "Liv",
        "Noor",
        "你是Liv",
        "已暂停",
        "旧日关系（当时的记忆）：「Noor was my apprentice",
        "/resume 开始",
        "已从这里另存",
        "Bell Loft",
    ] {
        assert!(text.contains(visible), "{text}");
    }
    for hidden in [
        "fifth board",
        "Willow Bank",
        "Liv taught me",
        "first morning here",
        "product-demo-main",
        "session_id",
        "slot_id",
    ] {
        assert!(!text.contains(hidden), "{text}");
    }
    let second = start(
        &alternate,
        "2\n/recall\n/resume\n/say You can go without me.\n/quit\n",
    );
    assert_success(&second);
    let text = String::from_utf8(second.stdout).unwrap();
    assert!(text.contains("你是Noor") && text.contains("Liv taught me"));
    assert!(!text.contains("Noor was my apprentice") && !text.contains("postponing"));
    fs::remove_file(path).unwrap();
    let again = |life: &Fixture, commands: &str| {
        let output = visit(&format!("2\n{}\n{commands}\n/quit\n", life.0.display()));
        assert_success(&output);
        String::from_utf8(output.stdout).unwrap()
    };
    let before = replay(&original);
    let returned = again(&original, "/look\n/recall");
    let (scene, recall) = returned.split_once("Liv的过往").unwrap();
    for visible in ["你是Liv", "Bell Loft", "postponing", "/resume 继续"] {
        assert!(scene.contains(visible), "{returned}");
    }
    assert!(!scene.contains("Noor was my apprentice"), "{returned}");
    assert!(!scene.contains("/resume 开始"), "{returned}");
    assert!(recall.contains("Noor was my apprentice"), "{returned}");
    assert_eq!(replay(&original), before);
    assert_eq!(before["player_view"]["location_id"], "loft");
    assert_eq!(replay(&fork)["player_view"]["location_id"], "pier");
    let branch = again(&fork, "/resume\n/say I will wait here.");
    assert!(branch.contains("你是Liv") && branch.contains("I will wait here."));
    assert!(branch.contains("South Pier"), "{branch}");
    assert!(!branch.contains("旧日关系（当时的记忆）"), "{branch}");
    assert_eq!(replay(&original), before);
    assert_eq!(replay(&alternate)["player_view"]["location_id"], "pier");
}

#[test]
fn cold_visit_retains_only_the_roles_travels_before_the_fork() {
    let parent = Fixture::empty("travelling player");
    let early = Fixture::empty("before travel");
    let late = Fixture::empty("after travel");
    let grandchild = Fixture::empty("nested traveller");
    let path = parent.0.with_extension("json");
    fs::write(&path, include_bytes!("../../docs/examples/ferry-dawn.json")).unwrap();
    let created = visit(&format!(
        "1\n{}\n{}\n1\n/resume\n/fork {}\ngo Bell Loft\ngo South Pier\n/fork {}\ngo Bell Loft\n/quit\n",
        path.display(),
        parent.0.display(),
        early.0.display(),
        late.0.display(),
    ));
    fs::remove_file(path).unwrap();
    assert_success(&created);
    let forked = visit(&format!(
        "2\n{}\n/resume\n/fork {}\n/quit\n",
        late.0.display(),
        grandchild.0.display(),
    ));
    assert_success(&forked);

    for (save, position, arrivals) in [
        (
            &parent,
            "loft",
            vec!["Bell Loft", "South Pier", "Bell Loft"],
        ),
        (&early, "pier", vec![]),
        (&late, "pier", vec!["Bell Loft", "South Pier"]),
        (&grandchild, "pier", vec!["Bell Loft", "South Pier"]),
    ] {
        let before = replay(save);
        let out = visit(&format!(
            "2\n{}\n/look find 你到了\n/quit\n",
            save.0.display()
        ));
        assert_success(&out);
        let text = String::from_utf8(out.stdout).unwrap();
        let query = text
            .split_once("匹配的过往见闻（不代表现状）：")
            .map(|(_, rest)| rest.split("> ").next().unwrap());
        let found: Vec<_> = query
            .into_iter()
            .flat_map(str::lines)
            .filter_map(|line| line.strip_prefix("你到了 "))
            .map(|line| line.strip_suffix('。').unwrap())
            .collect();
        assert_eq!(found, arrivals, "{text}");
        assert_eq!(text.contains("没有匹配的见闻。"), arrivals.is_empty());
        assert!(!text.contains("open-event-"));
        assert_eq!(before["player_view"]["location_id"], position);
        assert_eq!(replay(save), before);
    }
}

#[test]
fn ferry_can_handoff_the_held_key_locally_after_a_cold_return() {
    let life = Fixture::empty("ferry-handoff");
    let sibling = Fixture::empty("ferry-before-handoff");
    let opening = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ferry-dawn.json");
    let started = visit(&format!(
        "1\n{}\n{}\n1\n/resume\ngo upstairs\n/wait\n/fork {}\n/quit\n",
        opening.display(),
        life.0.display(),
        sibling.0.display(),
    ));
    assert_success(&started);
    let again = |save: &Fixture, commands: &str| {
        let out = visit(&format!("2\n{}\n{commands}\n/quit\n", save.0.display()));
        assert_success(&out);
        String::from_utf8(out.stdout).unwrap()
    };
    let owned = "你手里有Iron key。";
    let transferred = "Iron key 转归Noor持有。";
    let choice = "把Iron key交给Noor";
    let witness = "Would you hold this while I stay upstairs?";
    let before = replay(&sibling);
    let played = again(&life, &format!("/resume\n/say {witness}\n{choice}\n/look"));
    let (entry, result) = played.split_once(transferred).unwrap();
    assert!(entry.contains("你在 Bell Loft。"), "{played}");
    assert!(entry.contains(owned), "{played}");
    assert!(
        entry
            .lines()
            .any(|line| line.contains("Noor") && line.contains(witness)),
        "{played}"
    );
    assert!(!result.contains(owned), "{played}");

    let after = replay(&life);
    let returned = again(&life, &format!("/look\n/resume\n{choice}"));
    assert!(returned.contains("你在 Bell Loft。"), "{returned}");
    assert!(returned.contains(transferred), "{returned}");
    assert!(!returned.contains(owned), "{returned}");
    assert!(returned.contains("离线模拟无法判断这次尝试"), "{returned}");
    assert_eq!(replay(&life), after);
    let different = again(&sibling, "/look");
    assert!(different.contains(owned), "{different}");
    assert!(!different.contains(transferred), "{different}");
    assert_eq!(replay(&sibling), before);
    for save in [&life, &sibling] {
        let history = replay(save);
        assert_eq!(history["player_view"]["location_id"], "loft");
        assert_eq!(history["live_posts"], 0);
    }
}

#[test]
fn cold_reviewed_forks_keep_exactly_one_player_controller() {
    let origin = ferry();
    let words = "I will stay on the pier.";
    for (selected, other, holder) in [("liv", "noor", "player"), ("noor", "liv", "liv")] {
        let parent = Fixture::empty("reviewed-controller");
        let child = Fixture::empty("reviewed-controller-child");
        let source = parent.0.with_extension("json");
        fs::write(&source, origin.to_string()).unwrap();
        assert_success(&demo(&[
            "init",
            "--session",
            parent.0.to_str().unwrap(),
            "--reviewed-world",
            source.to_str().unwrap(),
            "--role",
            selected,
        ]));
        fs::remove_file(source).unwrap();
        assert_success(&parent.run(
            "command-stream",
            &format!("/fork {}\n/quit\n", child.0.display()),
        ));
        let parent_at_fork = snapshot(&parent.0);

        // Fresh player-facing process. Literal speech exercises the controller;
        // the following round must schedule only the unoccupied cast.
        let output = visit(&format!(
            "2\n{}\n/resume\n/say {words}\n/wait\n/quit\n",
            child.0.display()
        ));
        assert_success(&output);
        let child_state = snapshot(&child.0);
        let projected: realworld::OpenProjection =
            serde_json::from_str(child_state["world_projection"].as_str().unwrap()).unwrap();
        let mut cast = vec!["kit", other, "player"];
        cast.sort_unstable();
        let mut bodies: Vec<_> = projected
            .entities
            .values()
            .filter(|e| e.active && e.semantic_kind == "actor")
            .map(|e| e.label.as_str())
            .collect();
        bodies.sort_unstable();
        assert_eq!(bodies, cast);
        let mut positions: Vec<_> = projected
            .current_facts
            .values()
            .filter(|f| !f.retired && f.predicate == "position_changed")
            .map(|f| f.subject_ref.as_str())
            .collect();
        positions.sort_unstable();
        assert_eq!(positions, cast);
        let owners: Vec<_> = projected
            .current_facts
            .values()
            .filter(|f| {
                !f.retired && f.predicate == "ownership_transferred" && f.subject_ref == "key"
            })
            .map(|f| f.object.value.as_str())
            .collect();
        assert_eq!(owners, [holder]);
        let spoken: Vec<_> = projected
            .utterances
            .values()
            .filter(|u| u.exact_text == words)
            .collect();
        assert_eq!(spoken.len(), 1);
        assert_eq!(spoken[0].speaker_ref, "player");
        let mut listeners = spoken[0].listener_refs.clone();
        listeners.sort_unstable();
        assert_eq!(listeners, ["kit", other]);

        let mut scheduled = Vec::new();
        for entry in fs::read_dir(child.0.join("evidence")).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_str().unwrap();
            let Some(kind) = ["ActorIntent", "MindInterpreter"]
                .into_iter()
                .find(|kind| name.ends_with(&format!("-{kind}.request.json")))
            else {
                continue;
            };
            let wire: Value = serde_json::from_slice(&fs::read(entry.path()).unwrap()).unwrap();
            let task: Value = serde_json::from_str(
                wire["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(task["section"], "current_task");
            let actor = task["task"]["actor_id"].as_str().unwrap();
            assert!(name.ends_with(&format!("-{actor}-{kind}.request.json")));
            scheduled.push((actor.to_owned(), kind));
        }
        scheduled.sort_unstable();
        let mut expected = ["kit", other]
            .into_iter()
            .flat_map(|actor| {
                [
                    (actor.to_owned(), "ActorIntent"),
                    (actor.to_owned(), "MindInterpreter"),
                ]
            })
            .collect::<Vec<_>>();
        expected.sort_unstable();
        assert_eq!(scheduled, expected);
        assert_eq!(replay(&child)["replayed_seq"], projected.seq);
        assert_eq!(snapshot(&parent.0), parent_at_fork);
    }
}

#[test]
fn visit_does_not_guess_a_role_or_fall_back_to_offline() {
    for flag in ["--role", "--session"] {
        let output = demo(&["visit", flag, "unused"]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("INVALID_SCHEMA"));
    }
    #[cfg(not(feature = "live-model"))]
    {
        let output = demo(&["visit", "--config", "unused"]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("LIVE_MODEL_UNAVAILABLE"));
        assert!(output.stdout.is_empty());
    }
    for options in [
        &["visit", "--config"][..],
        &["visit", "--config", "--terminal"][..],
        &["visit", "--config", "a", "--config", "b"][..],
        &["visit", "--terminal", "xterm", "--terminal", "xterm"][..],
    ] {
        let output = demo(options);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("INVALID_SCHEMA"));
        assert!(output.stdout.is_empty());
    }
    let life = Fixture::empty("ambiguous");
    let file = life.0.with_extension("json");
    let input = format!(
        "1\n{}\n{}\n2\n/recall\n/quit\n",
        file.display(),
        life.0.display()
    );
    let mut origin = ferry();
    fs::write(&file, include_str!("../../docs/examples/ferry-roles.json")).unwrap();
    assert!(!visit(&input).status.success());
    assert!(!life.0.exists());

    origin["actors"][1]["name"] = origin["actors"][0]["name"].clone();
    origin["actors"][1]["role"] = origin["actors"][0]["role"].clone();
    fs::write(&file, origin.to_string()).unwrap();
    let output = visit(&input);
    assert_success(&output);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("[liv]") && text.contains("[noor]"));
    assert!(text.contains("Liv taught me") && !text.contains("Noor was my apprentice"));
    let before = snapshot(&life.0);
    assert!(!visit(&input).status.success());
    assert_eq!(snapshot(&life.0), before);
    fs::remove_file(file).unwrap();
}

const EDITION_FACT: &str = "The bell has a cracked rim.";

fn author_timed_edition(root: &Path) -> std::path::PathBuf {
    fs::create_dir_all(root).unwrap();
    let notes = root.join("notes.txt");
    fs::write(
        &notes,
        format!("Jun and Liv tend the Salt Yard.\n{EDITION_FACT}\n"),
    )
    .unwrap();
    let edition = root.join("edition");
    let output = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["create", "--output"])
        .arg(&edition)
        .args(["--timeline", "--source"])
        .arg(&notes)
        .output_with_input(
            b"499 500\nSalt Yard\nOpen kettles.\n\nJun\nworker\n\nLiv\nkeeper\n\n\n1 2\n\
              2\n\n1\n2\nI inspected the bell.\n10\n\n999\n500\n0\nyes\nyes\n",
        )
        .unwrap();
    assert_success(&output);
    edition
}

#[test]
fn visit_selects_a_compiled_edition_start_and_reopens_without_author_files() {
    let work = Fixture::empty("visit-reviewed-edition");
    let edition = author_timed_edition(&work.0);
    // A role picker needs neither the source nor the private editorial dossier.
    fs::remove_file(edition.join("review.json")).unwrap();
    fs::remove_file(work.0.join("notes.txt")).unwrap();
    let direct = Fixture::empty("unchanged-file-entry");
    assert_success(&visit(&format!(
        "1\n{}\n{}\n2\n/quit\n",
        edition.join("origin.json").display(),
        direct.0.display()
    )));

    let mut lives = vec![];
    for (start, file) in [(1, "origin.json"), (2, "origin-2.json")] {
        let life = Fixture::empty("edition-life");
        let compiled: Value =
            serde_json::from_slice(&fs::read(edition.join(file)).unwrap()).unwrap();
        let output = visit(&format!(
            "1\n{}\n{}\n{start}\n2\n/recall\n/quit\n",
            edition.display(),
            life.0.display(),
        ));
        assert_success(&output);
        let text = String::from_utf8(output.stdout).unwrap();
        let (menu, play) = text.split_once("输入起点序号").unwrap();
        assert!(menu.contains("1. 开局 499 毫秒") && menu.contains("2. 开局 500 毫秒"));
        assert!(!menu.contains(EDITION_FACT) && !menu.contains("I inspected"));
        assert_eq!(play.contains(EDITION_FACT), start == 2);
        assert!(play.contains("你是Liv"));
        assert_eq!(replay(&life)["world_id"], compiled["world_id"]);
        lives.push(life);
    }

    fs::remove_file(edition.join("origin.json")).unwrap();
    fs::remove_file(edition.join("origin-2.json")).unwrap();
    for (i, life) in lives.iter().enumerate() {
        let output = visit(&format!("2\n{}\n/recall\n/quit\n", life.0.display()));
        assert_success(&output);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).contains(EDITION_FACT),
            i == 1
        );
        assert_eq!(replay(life)["live_posts"], 0);
    }
}

#[test]
fn an_incomplete_or_aborted_edition_choice_never_creates_a_save() {
    let work = Fixture::empty("invalid-visit-edition");
    let edition = author_timed_edition(&work.0);
    let life = Fixture::empty("no-edition-life");
    let try_visit = |choices| {
        let output = visit(&format!(
            "1\n{}\n{}\n{choices}",
            edition.display(),
            life.0.display()
        ));
        assert!(!output.status.success(), "{choices}");
        assert!(!life.0.exists());
    };
    for choice in ["", "0\n", "3\n", "2\n", "2\n0\n", "2\n3\n"] {
        try_visit(choice);
    }

    let later = edition.join("origin-2.json");
    let bytes = fs::read(&later).unwrap();
    fs::write(&later, b"not a compiled origin").unwrap();
    try_visit("1\n2\n/quit\n");
    fs::write(&later, fs::read(edition.join("origin.json")).unwrap()).unwrap();
    try_visit("1\n2\n/quit\n");
    fs::remove_file(&later).unwrap();
    fs::write(edition.join("origin-3.json"), &bytes).unwrap();
    try_visit("1\n2\n/quit\n");

    #[cfg(unix)]
    {
        let elsewhere = work.0.join("separate-origin.json");
        fs::write(&elsewhere, &bytes).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &later).unwrap();
        try_visit("1\n2\n/quit\n");
    }
}

#[test]
fn a_cold_fork_cannot_guess_a_handoff_to_someone_left_behind() {
    let parent = Fixture::empty("pier-with-key");
    let away = Fixture::empty("upstairs-with-key");
    let opening = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ferry-dawn.json");
    let started = visit(&format!(
        "1\n{}\n{}\n1\n/resume\n/fork {}\n/quit\n",
        opening.display(),
        parent.0.display(),
        away.0.display(),
    ));
    assert_success(&started);
    let open = |save: &Fixture, commands: &str| {
        let result = visit(&format!("2\n{}\n{commands}\n/quit\n", save.0.display()));
        assert_success(&result);
        String::from_utf8(result.stdout).unwrap()
    };
    let pier = replay(&parent);
    let choice = "/resume\n把Iron key交给Noor\n/look";
    let held = "你手里有Iron key。";
    let given = "Iron key 转归Noor持有。";
    open(&away, "/resume\ngo upstairs");
    let loft = replay(&away);
    assert_eq!(loft["player_view"]["location_id"], "loft");

    // Same name and custody, but no local listener in this branch. Do
    // not invent a way to deliver it, or claim that delivery is impossible.
    let distant = open(&away, choice);
    assert!(distant.contains("离线模拟无法判断这次尝试"), "{distant}");
    assert!(!distant.contains(given), "{distant}");
    assert_eq!(replay(&away), loft);
    assert!(open(&away, "/look").contains(held));
    assert_eq!(replay(&parent), pier);

    let local = open(&parent, choice);
    assert!(local.contains(given), "{local}");
    let changed = replay(&parent);
    assert_eq!(
        changed["replayed_seq"].as_u64().unwrap(),
        pier["replayed_seq"].as_u64().unwrap() + 1
    );
    let cold = open(&parent, "/look");
    assert!(cold.contains(given) && !cold.contains(held), "{cold}");

    // The same choice is still available after physically returning.
    let restored = open(&away, "/resume\ngo South Pier\n把Iron key交给Noor\n/look");
    assert!(restored.contains(given), "{restored}");
    let returned = replay(&away);
    assert_eq!(returned["player_view"]["location_id"], "pier");
    assert_eq!(
        returned["replayed_seq"].as_u64().unwrap(),
        loft["replayed_seq"].as_u64().unwrap() + 2
    );
    assert_eq!(replay(&parent), changed);
}

#[test]
fn a_delayed_ferry_report_needs_a_listener_not_just_a_shared_destination() {
    let life = Fixture::empty("away-at-loft");
    let tell = Fixture::empty("relay-upstairs");
    let withhold = Fixture::empty("ordinary-conversation-upstairs");
    let origin = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ferry-dawn.json");
    let again = |save: &Fixture, commands: &str| {
        let out = visit(&format!("2\n{}\n{commands}\n/quit\n", save.0.display()));
        assert_success(&out);
        String::from_utf8(out.stdout).unwrap()
    };
    // /look shows the player's current location, not a list of occupants.
    // Use committed current position facts to check the test's participants.
    let positions = |state: &Value| {
        let projection: realworld::OpenProjection =
            serde_json::from_str(state["world_projection"].as_str().unwrap()).unwrap();
        ["player", "kit", "noor"].map(|actor| {
            let active: Vec<_> = projection
                .current_facts
                .values()
                .filter(|fact| {
                    !fact.retired
                        && fact.subject_ref == actor
                        && matches!(fact.predicate.as_str(), "position" | "position_changed")
                })
                .collect();
            assert_eq!(active.len(), 1, "{actor}: {active:?}");
            assert_eq!(active[0].object.kind, realworld::OpenObjectKind::Ref);
            active[0].object.value.clone()
        })
    };
    let left = visit(&format!(
        "1\n{}\n{}\n1\n/resume\ngo upstairs\n/quit\n",
        origin.display(),
        life.0.display()
    ));
    assert_success(&left);
    let away = replay(&life);
    assert_eq!(away["player_view"]["location_id"], "loft");
    assert_eq!(positions(&snapshot(&life.0)), ["loft", "pier", "pier"]);
    let report = "Noor told me the river may be closed; I have not checked.";
    let ordinary = "I came up here to look at the boats through the skylight.";
    let before_contact = again(&life, &format!("/recall\n/resume\n/whisper Kit | {report}"));
    assert!(
        before_contact.contains("Noor当时说：The river may be closed today."),
        "{before_contact}"
    );
    assert!(
        before_contact.contains("无法确认唯一在场的听者"),
        "{before_contact}"
    );
    assert_eq!(replay(&life), away);

    // The ordinary scheduler brings the other two residents upstairs.
    // Neither moving there nor being present gives Kit the player's memory.
    again(&life, "/resume\n/wait");
    let gathered = snapshot(&life.0);
    assert_eq!(positions(&gathered), ["loft", "loft", "loft"]);
    let look = again(&life, "/look");
    assert!(look.contains("你在 Bell Loft。"), "{look}");
    let after_look = snapshot(&life.0);
    for key in ["world_projection", "events", "research_calls", "slots"] {
        assert_eq!(after_look[key], gathered[key], "{key}");
    }
    again(
        &life,
        &format!(
            "/resume\n/fork {}\n/fork {}",
            tell.0.display(),
            withhold.0.display()
        ),
    );
    let parent = replay(&life);
    for (save, words, absent) in [(&tell, report, ordinary), (&withhold, ordinary, report)] {
        assert_eq!(positions(&snapshot(&save.0)), ["loft", "loft", "loft"]);
        let spoken = again(save, &format!("/resume\n/whisper Kit | {words}"));
        let line = format!("你对Kit低声说：「{words}」");
        assert!(spoken.contains(&line), "{spoken}");
        let at_rest = replay(save);
        let remembered = again(save, "/look with Kit");
        assert!(
            remembered.contains("你在 Bell Loft。") && remembered.contains(&line),
            "{remembered}"
        );
        assert!(!remembered.contains(absent), "{remembered}");
        assert_eq!(replay(save), at_rest);

        // Inspect the next cold scheduled decision, not a hand-built actor view.
        let requests = |actor: &str| -> std::collections::BTreeSet<PathBuf> {
            fs::read_dir(save.0.join("evidence"))
                .unwrap()
                .map(Result::unwrap)
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .unwrap()
                        .ends_with(&format!("-{actor}-ActorIntent.request.json"))
                })
                .map(|entry| entry.path())
                .collect()
        };
        let prior = [requests("kit"), requests("noor")];
        again(save, "/resume\n/wait");
        for (actor, old) in ["kit", "noor"].into_iter().zip(prior) {
            let current = requests(actor);
            let added: Vec<_> = current.difference(&old).collect();
            assert_eq!(added.len(), 1, "{actor}");
            let wire: Value = serde_json::from_slice(&fs::read(added[0]).unwrap()).unwrap();
            let dynamic = wire["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user")
                .map(|m| serde_json::from_str::<Value>(m["content"].as_str().unwrap()).unwrap())
                .find(|m| m["section"] == "dynamic_state")
                .unwrap();
            let field = |name: &str| {
                &dynamic["fields"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["name"] == name)
                    .unwrap()["value"]
            };
            assert_eq!(field("actor_id"), actor);
            let messages = field("received_messages").as_array().unwrap();
            let actual: Vec<_> = messages.iter().filter(|m| m["text"] == words).collect();
            assert_eq!(
                actual.len(),
                usize::from(actor == "kit"),
                "{actor}: {messages:?}"
            );
            assert!(!wire.to_string().contains(absent));
            if actor == "kit" {
                assert_eq!(actual[0]["speaker_id"], "player");
                assert_eq!(actual[0]["channel"], "whisper");
                assert!(actual[0]["receipt"]["receipt_id"].is_string());
            } else {
                assert!(!wire.to_string().contains(words));
            }
        }
        assert_eq!(replay(save)["player_view"]["location_id"], "loft");
    }
    assert_eq!(replay(&life), parent);
}
