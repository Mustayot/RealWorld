use super::*;

const MESSENGER: &str = include_str!("../../docs/examples/messenger.json");
const WORDS: &str = "The old bell broke.";
const HIDDEN: &str = "A hidden copper bell below the deck";

#[test]
fn visible_namesakes_can_be_distinguished_without_naming_an_unseen_person() {
    for (variant, pilot_name, pilot_role, labels) in [
        (
            "distinct roles",
            "Ira",
            "river pilot",
            ["Ira（station attendant）", "Ira（river pilot）"],
        ),
        (
            "shared role",
            "Ira",
            "station attendant",
            ["Ira（station attendant 1）", "Ira（station attendant 2）"],
        ),
        ("unseen namesake", "Yves", "river pilot", ["Ira", "Yves"]),
    ] {
        let f = Fixture::empty("ordinary-attribution");
        let source = f.0.with_extension("json");
        let mut origin: Value = serde_json::from_str(MESSENGER).unwrap();
        for actor in origin["actors"].as_array_mut().unwrap() {
            match actor["id"].as_str().unwrap() {
                "porter" => {
                    actor["name"] = json!("Ira");
                    actor["role"] = json!("station attendant");
                    actor["profile"]["secret"] = json!(HIDDEN);
                }
                "boatman" => {
                    actor["name"] = json!(pilot_name);
                    actor["role"] = json!(pilot_role);
                }
                // The host shares this name but has not been witnessed.
                "host" => {
                    actor["name"] = json!("Ira");
                    actor["role"] = json!("study owner");
                }
                _ => {}
            }
        }
        fs::write(&source, origin.to_string()).unwrap();
        let init = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
            .args(["init", "--session"])
            .arg(&f.0)
            .arg("--reviewed-world")
            .arg(&source)
            .output_with_input(&[])
            .unwrap();
        fs::remove_file(source).unwrap();
        assert_success(&init);

        let projection = |f: &Fixture| -> realworld::OpenProjection {
            serde_json::from_str(snapshot(&f.0)["world_projection"].as_str().unwrap()).unwrap()
        };
        let before = projection(&f);
        let output = f.run("play", &format!("/say {WORDS}\n/quit\n"));
        assert_success(&output);
        let text = String::from_utf8(output.stdout).unwrap();
        let line = text.lines().find(|line| line.contains(WORDS)).unwrap();
        let audience = line
            .strip_prefix("你对")
            .and_then(|text| text.strip_suffix(&format!("说：「{WORDS}」")))
            .expect("ordinary output attributes the statement without asserting it as fact");
        let mut actual: Vec<_> = audience.split('、').collect();
        actual.sort_unstable();
        let mut labels = labels;
        labels.sort_unstable();
        assert_eq!(actual, labels, "{variant}");
        let after = projection(&f);
        assert_eq!(after.current_facts, before.current_facts);
        let spoken: Vec<_> = after
            .utterances
            .values()
            .filter(|u| u.exact_text == WORDS)
            .collect();
        assert_eq!(spoken.len(), 1);
        assert_eq!(spoken[0].speaker_ref, "player");
        let mut listeners = spoken[0].listener_refs.clone();
        listeners.sort_unstable();
        assert_eq!(listeners, ["boatman", "porter"]);

        let reopened = f.run("play", "/look\n/quit\n");
        assert_success(&reopened);
        let reopened = String::from_utf8(reopened.stdout).unwrap();
        assert!(
            reopened.lines().any(|row| row == line),
            "{variant}: {reopened}"
        );
        for hidden in [HIDDEN, "study owner", "boatman", "porter"] {
            assert!(
                !text.contains(hidden) && !reopened.contains(hidden),
                "{variant}: {hidden}"
            );
        }
        assert_eq!(projection(&f), after);
    }
}
