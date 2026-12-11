use super::*;
use crate::open_storage::OpenStore;
use crate::product_world::seed_open_runtime;
use crate::{Action, ActionIntent, ActionStep};
use std::time::{SystemTime, UNIX_EPOCH};

fn tell_player(
    runtime: &mut OpenRuntime,
    fixture: &ProductWorldFixture,
    id: &str,
    text: &str,
) -> String {
    let listeners = vec!["player".into()];
    validate_product_communication(runtime, fixture, "npc-a", "speech", &listeners).unwrap();
    let intent = ActionIntent::with_id(
        id.to_owned(),
        vec![ActionStep {
            step_id: format!("step-{id}"),
            depends_on: vec![],
            action: Action::Communicate {
                recipient_ids: listeners,
                channel: "speech".into(),
                speech_text: text.into(),
            },
        }],
    )
    .unwrap();
    runtime
        .product_submit_actor_action(AuthContext::Npc("npc-a".into()), id, intent, None)
        .unwrap()
        .event
        .unwrap()
        .event_id
}

#[test]
fn fork_and_replay_keep_authorized_occurrences_in_source_order() {
    let fixture = ProductWorldFixture::new().unwrap();
    let pack = fixture.open_pack().clone();
    let mut parent = OpenRuntime::new_in_memory(pack.clone()).unwrap();
    seed_open_runtime(&mut parent, &fixture).unwrap();
    // The same words are valid in independent events. Cross the 9/10 boundary.
    let texts = ["bell", "bell", "third", "fourth"];
    let mut ids = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        ids.push(tell_player(
            &mut parent,
            &fixture,
            &format!("parent-{index}"),
            text,
        ));
    }
    let before = read_product_player(&parent, &fixture).unwrap();
    assert!(
        before
            .received_messages
            .iter()
            .map(|m| &m.receipt.event_id)
            .eq(&ids)
    );
    let seed = before.location_receipt.as_ref().unwrap();
    assert!(seed.seed_not_live);
    let dir = std::env::temp_dir().join(format!(
        "realworld-fork-observations-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let db = dir.join("child.sqlite");
    let mut child = OpenRuntime::create_fork_from_projection(
        &db,
        pack.clone(),
        &parent.projection().unwrap(),
        "child",
        "checkpoint",
    )
    .unwrap();
    let immediately = read_product_player(&child, &fixture).unwrap();
    assert!(
        immediately
            .received_messages
            .iter()
            .map(|m| &m.receipt.event_id)
            .eq(&ids)
    );
    let inherited_location = immediately.location_receipt.unwrap();
    assert_eq!(inherited_location.receipt_id, seed.receipt_id);
    assert!(inherited_location.seed_not_live);

    ids.push(tell_player(&mut child, &fixture, "local", "bell"));
    let mixed = read_product_player(&child, &fixture).unwrap();
    assert!(
        mixed
            .received_messages
            .iter()
            .map(|m| &m.receipt.event_id)
            .eq(&ids)
    );
    assert!(
        mixed
            .received_messages
            .iter()
            .map(|m| m.text.as_str())
            .eq(texts.into_iter().chain(["bell"]))
    );
    for (index, message) in mixed.received_messages.iter().enumerate() {
        assert_eq!(message.speaker_id, "npc-a");
        assert_eq!(message.channel, "speech");
        assert!(!message.intra_event_order_unknown);
        assert!(
            serde_json::to_value(message)
                .unwrap()
                .get("intra_event_order_unknown")
                .is_none()
        );
        assert!(!message.receipt.seed_not_live);
        assert_eq!(
            message.receipt.event_digest.starts_with("fork-origin:"),
            index < texts.len()
        );
        if let Some(origin) = before.received_messages.get(index) {
            assert_eq!(message.receipt.receipt_id, origin.receipt.receipt_id);
        }
    }
    drop(child);
    let snapshot = OpenStore::read_replay_snapshot(&db, &pack, "child").unwrap();
    let replayed = read_replayed_player(&snapshot, &fixture).unwrap();
    assert_eq!(
        serde_json::to_value(&replayed).unwrap(),
        serde_json::to_value(&mixed).unwrap()
    );
    let reopened = OpenRuntime::open_with_branch(&db, pack, "child").unwrap();
    assert_eq!(
        serde_json::to_value(read_product_player(&reopened, &fixture).unwrap()).unwrap(),
        serde_json::to_value(&mixed).unwrap()
    );
    drop(reopened);

    let speech = |step_id: &str, channel: &str, depends_on: Vec<String>| ActionStep {
        step_id: step_id.into(),
        depends_on,
        action: Action::Communicate {
            recipient_ids: vec!["player".into()],
            channel: channel.into(),
            speech_text: "same words".into(),
        },
    };
    let pair = ActionIntent::with_id(
        "pair",
        vec![
            speech("first", "speech", vec![]),
            speech("second", "whisper", vec!["first".into()]),
        ],
    )
    .unwrap();
    parent
        .product_submit_actor_action(AuthContext::Npc("npc-a".into()), "both", pair, None)
        .unwrap()
        .event
        .unwrap();
    let movement = ActionIntent::with_id(
        "move",
        vec![ActionStep {
            step_id: "walk".into(),
            depends_on: vec![],
            action: Action::Move {
                destination_id: "loc-mirror".into(),
            },
        }],
    )
    .unwrap();
    parent
        .product_submit_actor_action(AuthContext::Player, "walk", movement, None)
        .unwrap()
        .event
        .unwrap();
    let local = read_product_player(&parent, &fixture).unwrap();
    assert!(
        local
            .received_messages
            .iter()
            .filter(|m| m.text == "same words")
            .map(|m| m.channel.as_str())
            .eq(["speech", "whisper"])
    );
    let moved = local.location_receipt.as_ref().unwrap();
    assert!(!moved.seed_not_live);
    let db = dir.join("ambiguous.sqlite");
    let fork = OpenRuntime::create_fork_from_projection(
        &db,
        fixture.open_pack().clone(),
        &parent.projection().unwrap(),
        "ambiguous",
        "checkpoint",
    )
    .unwrap();
    let ambiguous = read_product_player(&fork, &fixture).unwrap();
    assert!(ambiguous.blocked.is_empty());
    let tied: Vec<_> = ambiguous
        .received_messages
        .iter()
        .filter(|m| m.text == "same words")
        .collect();
    assert_eq!(tied.len(), 2);
    assert_eq!(tied[0].receipt.receipt_id, tied[1].receipt.receipt_id);
    assert!(tied.iter().all(|m| m.intra_event_order_unknown));
    assert_eq!(
        tied.iter()
            .map(|m| m.channel.as_str())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["speech", "whisper"])
    );
    assert!(
        ambiguous
            .received_messages
            .iter()
            .take(texts.len())
            .map(|m| m.text.as_str())
            .eq(texts)
    );
    let nonseed = ambiguous.location_receipt.unwrap();
    assert_eq!(nonseed.event_id, moved.event_id);
    assert!(!nonseed.seed_not_live);
    drop(fork);
    std::fs::remove_dir_all(dir).unwrap();
}
