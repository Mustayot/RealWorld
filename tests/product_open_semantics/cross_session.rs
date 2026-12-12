//! Synthetic rehearsal of the cross-session player-value card. The first
//! decision reads actual authorized wire; the reply runs only after readback.
use super::fixture::{Wire, Workspace, bind, cli, event_bytes, events, read, replay, traces};
use serde_json::{Value, json};

const PROMISE: &str = "I can bring a second reader at noon.";
const EARLIER: &str = "Update: the second reader can only come at dusk.";
const UNCHANGED: &str = "Confirmation: the second reader can still come at noon.";
const NEUTRAL: &str = "The entrance sign and its lettering are unchanged.";
const CUE: &str = "What arrangement can we make for the review?";
const REPLY: &str = "Please offer a preliminary review without asking me to commit.";
const CORRECTED_FRAME: &str = "I can hold the review until dusk. Can you bring the second reader?";
const UNCHANGED_FRAME: &str = "I can plan the review at noon. Can you bring the second reader?";
const NEUTRAL_FRAME: &str = "We can discuss a review. Is a second reader available?";
const PRIVATE: &str = "RW121_ACTOR_PRIVATE_CANARY";

fn response(wire: &Wire) -> Value {
    let task = &wire.task()["task"];
    if task["schema"] == "realworld-demo.mind-update/1" {
        return json!({"schema":"realworld-demo.mind-update/1","actor_id":wire.actor(),
            "interpretation":"The review offer is not a commitment.","current_goal":PRIVATE,
            "strategy":"Wait for the visitor to choose.","personality":"Unchanged.",
            "beliefs":[],"relationships":[],"completed_items":[],"unresolved_questions":[],
            "source_receipt_refs":task["source_receipt_refs"]});
    }
    if wire.actor() == "player" {
        assert!(!wire.contains(PRIVATE));
        assert_eq!(wire.input(), Some(REPLY));
        return json!({"kind":"act","action":{"kind":"COMMUNICATE","recipient_ids":["npc-a"],
            "channel":"speech","speech_text":REPLY},"player_choice":{"speech":REPLY,"channel":"speech","listeners":["npc-a"]}});
    }
    assert_eq!(wire.actor(), "npc-a");
    assert!(wire.input().is_none());
    let messages = wire.state("received_messages").as_array().unwrap();
    assert_eq!(messages.last().unwrap()["text"], CUE);
    let witnessed = |text: &str| {
        messages.iter().any(|row| {
            row["text"] == text
                && row["speaker_id"] == "player"
                && row["receipt"]["receipt_id"].is_string()
        }) && wire.claims().any(|(_, claim)| claim == text)
    };
    let text = if witnessed(PROMISE) && witnessed(EARLIER) {
        CORRECTED_FRAME
    } else if witnessed(PROMISE) && witnessed(UNCHANGED) {
        UNCHANGED_FRAME
    } else {
        NEUTRAL_FRAME
    };
    json!({"kind":"speak","text":text})
}

#[test]
fn receipt_grounded_arrangement_survives_close_and_the_player_can_choose() {
    let root = Workspace::new();
    let source = root.0.join("source");
    cli(&source, "init", "", false);
    let before = event_bytes(&source);
    let starting = replay(&source);
    let materials = [
        ("revised", [PROMISE, EARLIER], CORRECTED_FRAME),
        ("unchanged", [PROMISE, UNCHANGED], UNCHANGED_FRAME),
        (
            "neutral",
            ["The public reading desk has a brass plate.", NEUTRAL],
            NEUTRAL_FRAME,
        ),
    ];
    let forks = materials
        .iter()
        .map(|(name, _, _)| format!("/fork {}\n", root.0.join(name).display()))
        .collect::<String>();
    cli(&source, "command-stream", &format!("{forks}/quit\n"), false);
    assert_eq!(event_bytes(&source), before);

    for (name, treatment, expected_frame) in materials {
        let world = root.0.join(name);
        let origin = read(&world.join("world.json"));
        assert_eq!(
            origin["fork_origin"]["source_open_seq"],
            starting["replayed_seq"]
        );
        let input = format!("/resume\n/say {}\n/say {}\n", treatment[0], treatment[1]);
        let input = (0..9).fold(input, |mut commands, n| {
            commands.push_str(&format!("/say The next docket number is {}.\n", 100 + n));
            commands
        });
        let input = format!("{input}/say {CUE}\n/pause\n/quit\n");
        cli(&world, "command-stream", &input, false);
        let after_first = replay(&world);
        assert_eq!(
            after_first["replayed_seq"],
            starting["replayed_seq"].as_u64().unwrap() + 12
        );
        assert_eq!(
            after_first["player_view"]["location_id"],
            starting["player_view"]["location_id"]
        );
        assert_eq!(
            after_first["player_view"]["deliveries"],
            starting["player_view"]["deliveries"]
        );
        let frozen_prefix = event_bytes(&world);
        let reopened = cli(&world, "command-stream", "/look\n/quit\n", false);
        assert!(!reopened.contains(expected_frame));
        assert_eq!(event_bytes(&world), frozen_prefix);
        let server = bind(&world, 3, response);
        let printed = cli(
            &world,
            "command-stream",
            "/resume\n/step\n/pause\n/quit\n",
            true,
        );
        assert!(printed.contains(expected_frame), "{name}: {printed}");
        assert!(!printed.contains(PRIVATE));
        let locked = event_bytes(&world);
        assert_eq!(&locked[..frozen_prefix.len()], &frozen_prefix);
        // One public interaction and a separate private mind commit.
        assert_eq!(locked.len(), frozen_prefix.len() + 2);
        let committed = events(&locked[frozen_prefix.len()..]);
        let accepted = &committed[0];
        let store = rusqlite::Connection::open_with_flags(
            world.join("open.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let mind: String = store
            .query_row(
                "SELECT json FROM open_v1_mind_state WHERE actor_id = ?1",
                ["npc-a"],
                |row| row.get(0),
            )
            .unwrap();
        assert!(mind.contains(PRIVATE));
        assert!(
            !committed[1]["visibility_receipt_observers"]
                .to_string()
                .contains("player")
        );
        assert!(
            accepted["visibility_receipt_observers"]
                .as_object()
                .unwrap()
                .values()
                .any(|v| v == "player")
        );
        let trace = traces(&world);
        let actor = trace
            .iter()
            .find(|row| row["kind"] == "product_actor_step")
            .unwrap();
        assert_eq!(actor["summary"]["decision"]["text"], expected_frame);
        assert_eq!(
            actor["summary"]["authority"]["event_id"],
            accepted["event_id"]
        );
        assert_eq!(server.request_count(), 2);
        let visible = replay(&world);
        assert_eq!(
            visible["player_view"]["received_messages"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["text"],
            expected_frame
        );
        assert_eq!(visible["live_posts"], 0);
        assert_eq!(server.request_count(), 2, "cold replay cannot send");

        let printed = cli(
            &world,
            "command-stream",
            &format!("/resume\n{REPLY}\n/quit\n"),
            true,
        );
        assert!(!printed.contains(PRIVATE));
        let replied = event_bytes(&world);
        assert_eq!(&replied[..locked.len()], &locked);
        assert_eq!(replied.len(), locked.len() + 1);
        let reply = events(&replied).pop().unwrap();
        assert_eq!(reply["actor_ref_or_none"], "player");
        assert!(
            reply["visibility_receipt_observers"]
                .as_object()
                .unwrap()
                .values()
                .any(|v| v == "npc-a")
        );
        assert_eq!(traces(&world).last().unwrap()["input"], REPLY);
        assert_eq!(server.request_count(), 3);
        assert!(
            replay(&world)["player_view"]
                .to_string()
                .find(PRIVATE)
                .is_none()
        );
    }
    assert_eq!(event_bytes(&source), before);
}
