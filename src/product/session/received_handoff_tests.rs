//! Ordinary ferry input after an explicitly guarded, fictional delivery.
use super::*;

#[test]
fn a_received_item_can_be_forwarded_after_cold_return() {
    let (root, mut parent) = role_tests::life("noor");
    let before = root.join("before delivery");
    let after = root.join("after delivery");
    let absent = root.join("listener elsewhere");
    parent.fork(before.to_str().unwrap()).unwrap();
    role_tests::act_as(
        &mut parent,
        "liv",
        Action::Transfer {
            item_id: "key".into(),
            to_actor_id: "player".into(),
        },
    );
    let look = parent.handle_line("/look");
    assert!(
        look.contains("你手里有key。") && !look.contains("Iron key"),
        "{look}"
    );
    parent.fork(after.to_str().unwrap()).unwrap();
    parent.fork(absent.to_str().unwrap()).unwrap();
    parent.quit().unwrap();
    drop(parent);

    let mut distant = ProductSession::open(&absent, None).unwrap();
    role_tests::act_as(
        &mut distant,
        "kit",
        Action::Move {
            destination_id: "loft".into(),
        },
    );
    assert_eq!(
        read_product_actor(&distant.runtime, &distant.fixture, "kit")
            .unwrap()
            .location_id
            .as_deref(),
        Some("loft")
    );
    let before_attempt = distant.runtime.projection().unwrap().seq;
    distant.handle_line("把key交给Kit");
    assert_eq!(distant.runtime.projection().unwrap().seq, before_attempt);
    assert!(distant.handle_line("/look").contains("你手里有key。"));
    assert!(
        !read_product_actor(&distant.runtime, &distant.fixture, "kit")
            .unwrap()
            .deliveries
            .iter()
            .any(|d| d.item_id == "key")
    );
    drop(distant);

    let mut sibling = ProductSession::open(&before, None).unwrap();
    let prior = sibling.runtime.projection().unwrap().seq;
    assert!(!sibling.handle_line("/look").contains("你手里有key。"));
    sibling.handle_line("把key交给Kit");
    assert_eq!(sibling.runtime.projection().unwrap().seq, prior);
    drop(sibling);

    let mut cold = ProductSession::open(&after, None).unwrap();
    let received = cold.runtime.projection().unwrap().seq;
    assert!(cold.handle_line("/look").contains("你手里有key。"));
    let hidden = cold.handle_line("把Iron key交给Kit");
    assert!(
        !hidden.contains("Iron key") && !hidden.contains("转归Kit"),
        "{hidden}"
    );
    assert_eq!(cold.runtime.projection().unwrap().seq, received);
    let out = cold.handle_line("把key交给Kit");
    assert!(out.contains("key 转归Kit持有。"), "{out}");
    assert!(!cold.handle_line("/look").contains("你手里有key。"));
    let forwarded = cold.runtime.projection().unwrap();
    assert_eq!(forwarded.seq, received + 1);
    let kit = read_product_actor(&cold.runtime, &cold.fixture, "kit").unwrap();
    assert!(
        kit.deliveries
            .iter()
            .any(|d| d.item_id == "key" && d.currently_held)
    );
    cold.quit().unwrap();
    drop(cold);

    let mut cold = ProductSession::open(&after, None).unwrap();
    assert!(
        cold.handle_line("/look find key")
            .contains("key 转归Kit持有。")
    );
    cold.resume().unwrap();
    let stale = cold.handle_line("把key交给Kit");
    assert!(!stale.contains("转归Kit"), "{stale}");
    assert_eq!(cold.runtime.replay_offline().unwrap(), forwarded);
    drop(cold);
    for save in [&root, &before, &after, &absent] {
        assert_eq!(replay_session(save).unwrap()["live_posts"], 0);
    }
    fs::remove_dir_all(root).unwrap();
}
