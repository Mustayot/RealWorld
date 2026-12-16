//! Offline-only fault and consequence controls. No runtime selector.
mod continuity;
mod interrupted_plan;
pub(super) mod recall;
use super::*;
use crate::research_store::ResearchStore;
use rusqlite::{Connection, OpenFlags};
use std::cell::{Cell, RefCell};

thread_local! {
    pub(super) static CHECK_REPLY: Cell<bool> = const { Cell::new(false) };
    static CHECK_RECOGNITION: Cell<bool> = const { Cell::new(false) };
    static PLAYER: RefCell<Option<Value>> = const { RefCell::new(None) };
    static STARTS:Cell<u64>=const{Cell::new(0)};
    static STOP:Cell<&'static str>=const{Cell::new("")};
    static SIGNAL:RefCell<Option<PauseSignal>>=const{RefCell::new(None)};
    static IDLE_CONTROL:Cell<bool>=const{Cell::new(false)};
    static RETURN_POLICY:Cell<bool>=const{Cell::new(false)};
}
pub(super) fn compare_recognition() {
    CHECK_RECOGNITION.set(true);
}

pub(super) fn pause_after_capture(signal: PauseSignal) {
    SIGNAL.set(Some(signal));
    STOP.set("after-capture");
}

pub(super) fn next_player(reply: Value) {
    PLAYER.set(Some(reply));
}

fn setup_transfer(session: &mut ProductSession) {
    let intent = ActionIntent::with_id(
        "setup",
        vec![ActionStep {
            step_id: "setup-step".into(),
            depends_on: vec![],
            action: Action::Transfer {
                item_id: "note-paper".into(),
                to_actor_id: "npc-a".into(),
            },
        }],
    )
    .unwrap();
    let occurrence = session.runtime.allocate_product_input_occurrence().unwrap();
    let intent =
        player_input::bind_typed_occurrence(&session.meta.session_id, &occurrence, intent).unwrap();
    assert_eq!(
        session
            .player_typed_action("把纸条交给林岑", "TRANSFER", intent)
            .unwrap()["status"],
        "Accepted"
    );
}

pub(crate) fn cut(stage: &str) {
    if stage == "after-start" {
        STARTS.set(STARTS.get() + 1);
    }
    if STOP.get() == stage {
        STOP.set("");
        if let Some(signal) = SIGNAL.take() {
            signal.request();
        } else {
            panic!("synthetic cut: {stage}");
        }
    }
}

/// One policy over actual serialized fields. Never read a path, arm or
/// producer-side projection; an utterance claiming ownership is not enough.
pub(super) fn response(request: &ModelRequest, normal: Value) -> Result<Value> {
    if let Some(respond) = continuity::POLICY.get() {
        return respond(request, normal);
    }
    if let Some(reply) = PLAYER.take() {
        assert_eq!(request.role, ResearchRole::ActorIntent);
        return Ok(reply);
    }
    if request.role == ResearchRole::ActorIntent && interrupted_plan::FOLLOW.replace(false) {
        return interrupted_plan::decide(request);
    }
    if request.role == ResearchRole::ActorIntent && CHECK_REPLY.replace(false) {
        return source_tests::answer_at_cutoff(request);
    }
    if request.role == ResearchRole::ActorIntent && CHECK_RECOGNITION.replace(false) {
        // One offline control, driven solely by the actual scoped wire.
        let body = parse_json_persisted(&request.body)?;
        let sources = body["messages"][1]["content"].as_str().unwrap();
        let words = if sources.contains("Liv taught me to read the tides.") {
            "Will you still check my tide table?"
        } else {
            "Is this the ferry queue?"
        };
        return Ok(json!({"kind":"speak","text":words}));
    }
    if request.role == ResearchRole::MindInterpreter && recall::CITE.replace(false) {
        return recall::cite(&parse_json_persisted(&request.body)?, normal);
    }
    if request.role == ResearchRole::ActorIntent && recall::ACT.replace(false) {
        return recall::decide(&parse_json_persisted(&request.body)?);
    }
    if !RETURN_POLICY.get() || request.role != ResearchRole::ActorIntent {
        return Ok(normal);
    }
    if IDLE_CONTROL.get() {
        return Ok(json!({"kind":"idle"}));
    }
    let (fields, _) = offline::ordered_input(&parse_json_persisted(&request.body)?)?;
    let holds = fields
        .get("deliveries")
        .and_then(Value::as_array)
        .is_some_and(|ds| {
            ds.iter().any(|d| {
                d["item_id"] == "note-paper"
                    && d["currently_held"] == true
                    && d["receipt"]["receipt_id"].is_string()
            })
        });
    Ok(if holds {
        json!({"kind":"act","action":{"kind":"TRANSFER","item_id":"note-paper","to_actor_id":"player"}})
    } else {
        json!({"kind":"idle"})
    })
}

fn calls(path: &Path) -> Value {
    serde_json::to_value(ResearchStore::product_call_index(&path.join(RESEARCH_DB)).unwrap())
        .unwrap()
}

#[test]
fn interrupted_calls_never_repeat_an_effect_to_repair_a_mind() {
    for (stage, reserved, captured, committed) in [
        ("before-reserve", 0, 0, 0),
        ("after-start", 1, 0, 0),
        ("after-capture", 1, 1, 0),
        ("after-world", 1, 1, 1),
        ("before-mind", 2, 2, 1),
    ] {
        let (root, mut session) = tests::test_session(stage);
        let base = session.runtime.projection().unwrap().seq;
        STARTS.set(0);
        STOP.set(stage);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session.advance(1)));
        assert!(result.is_err() && STOP.get().is_empty());
        drop(session);
        let mut last = None;
        for _ in 0..2 {
            let session = ProductSession::open(&root, None).unwrap();
            let status = session.status().unwrap();
            let c = &status["call_settlement"];
            assert_eq!(c["reservations"], reserved, "{stage}: {status}");
            assert_eq!(STARTS.get(), reserved, "{stage}");
            assert_eq!(c["captured"], captured, "{stage}");
            assert_eq!(c["protocol_rejected"], 0);
            assert_eq!(c["outcome_unknown"], u64::from(stage != "after-world"));
            assert_eq!(c["unsettled"], reserved > committed);
            assert_eq!(status["open_seq"], base + committed);
            assert_eq!(status["http_response_count"], 0);
            let ledger = calls(&root);
            if let Some(prior) = last {
                assert_eq!(ledger, prior);
            }
            last = Some(ledger);
            eprintln!("{stage}: {c}");
        }
    }
}

#[test]
fn host_focus_and_input_stop_before_another_decision() {
    let (root, mut session) = tests::test_session("focus");
    let original = session.runtime.projection().unwrap().seq;
    for event in [PlayEvent::FocusLost, PlayEvent::InputStarted] {
        assert_eq!(session.handle_event(event).unwrap().stop, StepStop::Paused);
        assert_eq!(session.advance(2).unwrap().stop, StepStop::Paused);
        assert_eq!(calls(&root), json!([]));
        session.handle_event(PlayEvent::Resume).unwrap();
    }
    session.pause_signal().request();
    assert_eq!(session.advance(2).unwrap().stop, StepStop::Paused);
    assert_eq!(calls(&root), json!([]));
    session.handle_event(PlayEvent::Resume).unwrap();
    SIGNAL.set(Some(session.pause_signal()));
    STOP.set("after-capture");
    assert_eq!(session.advance(3).unwrap().stop, StepStop::Paused);
    assert_eq!(session.runtime.projection().unwrap().seq, original);
    assert_eq!(calls(&root).as_array().unwrap().len(), 1);
    let (boundary_path, mut boundary) = tests::test_session("pre-reservation");
    SIGNAL.set(Some(boundary.pause_signal()));
    STOP.set("before-reserve");
    assert_eq!(boundary.advance(3).unwrap().stop, StepStop::Paused);
    assert_eq!(
        boundary.status().unwrap()["call_settlement"]["reservations"],
        0
    );
    assert!(calls(&boundary_path).as_array().unwrap().len() <= 1);
    let (held_path, mut held) = tests::test_session("held-before-capture");
    SIGNAL.set(Some(held.pause_signal()));
    STOP.set("after-start");
    assert_eq!(held.advance(3).unwrap().stop, StepStop::Paused);
    assert_eq!(held.runtime.projection().unwrap().seq, original);
    assert_eq!(calls(&held_path).as_array().unwrap().len(), 1);
    assert_eq!(held.status().unwrap()["call_settlement"]["captured"], 1);
    let (path, mut session) = tests::test_session("after-effect");
    SIGNAL.set(Some(session.pause_signal()));
    STOP.set("after-world");
    assert_eq!(session.advance(3).unwrap().stop, StepStop::Paused);
    assert_eq!(session.runtime.projection().unwrap().seq, original + 1);
    assert_eq!(calls(&path).as_array().unwrap().len(), 1);
    drop(session);
    let mut restored = ProductSession::open(&path, None).unwrap();
    assert_eq!(restored.advance(1).unwrap().stop, StepStop::Paused);
    assert_eq!(calls(&path).as_array().unwrap().len(), 1);
    restored.handle_event(PlayEvent::Resume).unwrap();
    assert_eq!(restored.advance(1).unwrap().stop, StepStop::QuietBound);
    assert_eq!(calls(&path).as_array().unwrap().len(), 3);
}

// Real private source from the common origin, not a test-only injected field.
const PRIVATE_CANARY: &str = "登记表有一条尚未核对的记录";

fn actor_request(path: &Path, step: usize, actor: &str) -> Value {
    read_json(
        &path
            .join(EVIDENCE_DIR)
            .join(format!("step-{step:03}-{actor}-ActorIntent.request.json")),
    )
    .unwrap()
}

#[test]
fn bounded_decision_reopens_with_old_obligation_correction_and_no_private_decoy() {
    let (root, mut s) = tests::test_session("bounded");
    // Keep the candidate and recency inputs byte-for-byte comparable.
    // Seed slots 8 and 9 have one fewer digit than the measured history.
    for _ in 0..2 {
        s.player_speech(&format!("{:.<40}", "same words")).unwrap();
    }
    for msg in [
        "I promise to meet you at dawn.",
        "Correction: meet at noon instead.",
        "Someone said the bridge is closed.",
    ] {
        s.player_speech(&format!("{msg:.<40}")).unwrap();
    }
    for _ in 0..31 {
        s.player_speech(&format!("{:.<40}", "same words")).unwrap();
    }
    let select = |s: &ProductSession| {
        let full = read_product_actor(&s.runtime, &s.fixture, "npc-a").unwrap();
        assert_eq!(full.received_messages.len(), 36);
        let selected = product_actor_sources(&s.runtime, &s.fixture, "npc-a").unwrap();
        assert!(selected.scoped_sources.len() <= 16);
        let chosen = &selected.view.received_messages;
        let recent = &full.received_messages[36 - chosen.len()..];
        let bytes = serde_json::to_vec(chosen).unwrap().len();
        assert_eq!(bytes, serde_json::to_vec(recent).unwrap().len());
        assert!(chosen.iter().any(|m| m.text.starts_with("Someone said")));
        assert_eq!(
            selected.view.historical_receipt_ids.len(),
            selected.scoped_sources.len()
        );
        eprintln!(
            "equal observation bytes: {bytes}, receipts: {:?}",
            selected.view.historical_receipt_ids
        );
        assert!(
            selected
                .view
                .received_messages
                .iter()
                .any(|m| m.text.starts_with("Correction:"))
        );
        assert!(
            selected
                .view
                .received_messages
                .iter()
                .any(|m| m.text.starts_with("I promise"))
        );
        assert!(
            !full
                .received_messages
                .iter()
                .rev()
                .take(16)
                .any(|m| m.text.starts_with("I promise"))
        );
        selected
            .view
            .received_messages
            .into_iter()
            .map(|m| m.receipt.receipt_id)
            .collect::<Vec<_>>()
    };
    let before = select(&s);
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    assert_eq!(select(&s), before);
    s.advance(1).unwrap();
    for role in ["ActorIntent", "MindInterpreter"] {
        let raw = fs::read(
            s.root
                .join(EVIDENCE_DIR)
                .join(format!("step-000-npc-a-{role}.request.json")),
        )
        .unwrap();
        let text = std::str::from_utf8(&raw).unwrap();
        assert!(text.contains("historical_receipt_ids"));
        assert!(text.contains("at noon instead") && text.contains("at dawn"));
        assert!(!text.contains(PRIVATE_CANARY));
        assert!(raw.len() <= 128 * 1024);
        eprintln!("bounded {role}: {} bytes; selected {before:?}", raw.len());
    }
}

fn check_arm(packet: &Value) -> bool {
    let give = packet["choice"] == "give";
    let Some(transfers) = packet["transfers"].as_array() else {
        return false;
    };
    if packet["branch"] != packet["host_branch"]
        || packet["branch"] != packet["origin_branch"]
        || packet["head"] != packet["cold_head"]
        || packet["host_head"] != packet["cold_host"]
        || packet.to_string().contains(PRIVATE_CANARY)
        || packet["bystander"].to_string().contains("currently_held")
        || packet["calls"] != 2
        || packet["live"] != 0
    {
        return false;
    }
    let received = packet["request"]["deliveries"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if !give {
        return transfers.is_empty()
            && received.is_empty()
            && packet["output"].as_array().is_some_and(Vec::is_empty)
            && (packet["choice"] != "claim"
                || packet["request"]["received_messages"]
                    .to_string()
                    .contains("gave you the note"));
    }
    let [given, returned] = transfers.as_slice() else {
        return false;
    };
    let [row] = received else {
        return false;
    };
    let reference = &row["receipt"]["receipt_id"];
    given["actor"] == "player"
        && given["to"] == "npc-a"
        && given["job"] == packet["occurrence"]
        && given["item"] == "note-paper"
        && given["fact"] == row["fact_id"]
        && row["item_id"] == given["item"]
        && row["currently_held"] == true
        && reference.is_string()
        && reference == &given["receipt"]
        && given["event"] == row["receipt"]["event_id"]
        && given["digest"] == row["receipt"]["event_digest"]
        && returned["actor"] == "npc-a"
        && returned["to"] == "player"
        && returned["item"] == given["item"]
        && returned["receipt"].is_string()
        && packet["output"] == json!([returned["receipt"]])
        && packet["cold_view"]["deliveries"][0]["receipt"]["receipt_id"] == returned["receipt"]
        && packet["text"]
            .as_str()
            .is_some_and(|t| t.contains("note-paper"))
}

fn inspect(root: &Path, choice: &str, frame: &PlayerFrame, expected: &Value) -> Value {
    let before = calls(root);
    let checked_head = ResearchStore::replay_test_ledger(root.join(RESEARCH_DB));
    for role in ["ActorIntent", "MindInterpreter"] {
        let path = root
            .join(EVIDENCE_DIR)
            .join(format!("step-000-npc-a-{role}.request.json"));
        let wire = fs::read(&path).unwrap();
        let conn =
            Connection::open_with_flags(root.join(RESEARCH_DB), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let matches: i64 = conn
            .query_row(
                "SELECT count(*) FROM open_research_v2_calls WHERE provider_request_bytes=?1",
                [&wire],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(matches, 1);
        assert!(!std::str::from_utf8(&wire).unwrap().contains(PRIVATE_CANARY));
    }
    let meta: SessionMeta = read_json(&root.join(META_FILE)).unwrap();
    let fixture = ProductWorldFixture::new().unwrap();
    let snap =
        OpenStore::read_replay_snapshot(root.join(OPEN_DB), fixture.open_pack(), &meta.branch_id)
            .unwrap();
    let host = ResearchStore::inspect_product_control(root.join(RESEARCH_DB)).unwrap();
    assert_eq!(checked_head, host.head.record_digest);
    let replay = replay_session(root).unwrap();
    let mut transfers = Vec::new();
    for event in &snap.events {
        for c in &event.normalized_changes {
            if c.data["predicate"] == "ownership_transferred" {
                let to = c.data["object"]["value"].as_str().unwrap();
                let receipt = event
                    .visibility_receipt_observers
                    .iter()
                    .find(|(_, actor)| *actor == to)
                    .map(|(id, _)| id);
                transfers.push(json!({"event":event.event_id,"digest":event.event_digest,"job":event.job_ref,"actor":event.actor_ref_or_none,
                    "fact":c.data["fact_id"],"item":c.data["subject_ref"],"to":to,"receipt":receipt}));
            }
        }
    }
    let conn =
        Connection::open_with_flags(root.join(OPEN_DB), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let occurrence:Option<String>=conn.query_row("SELECT job_id FROM open_v1_research_records WHERE actor_id='player' ORDER BY rowid LIMIT 1",[],|r|r.get(0)).ok();
    let request = actor_request(root, 0, "npc-a");
    let (fields, _) = offline::ordered_input(&request).unwrap();
    let listeners =
        crate::AuthorizedObservation::from_projection(&snap.projection, "npc-b").unwrap();
    let bystander: Vec<_> = listeners
        .iter()
        .map(|o| o.permitted_payload.clone())
        .collect();
    assert_eq!(before, calls(root));
    json!({"choice":choice,"transfers":transfers,"occurrence":occurrence,"request":fields,"bystander":bystander,"branch":meta.branch_id,
        "host_branch":host.head.branch_id,"origin_branch":snap.branch_origin.as_ref().unwrap()["branch_id"],
        "origin":snap.branch_origin.as_ref().unwrap()["source_head_digest"],
        "head":expected["open_head_digest"],"cold_head":snap.projection.head_digest,"host_head":expected["research_record_digest"],
        "cold_host":host.head.record_digest,"live":replay["live_posts"],"cold_view":replay["player_view"],
        "output":frame.receipts,"text":frame.text,"calls":before.as_array().unwrap().len()})
}

#[test]
fn choice_survives_silence_reopen_and_sibling_forks() {
    let (root, mut parent) = tests::test_session("three-arms");
    let origin = parent.runtime.projection().unwrap().head_digest;
    let controls = root.join("private-source-control");
    parent.fork(controls.to_str().unwrap()).unwrap();
    {
        let mut s = ProductSession::open(&controls, None).unwrap();
        assert_eq!(
            s.runtime.projection().unwrap().seq,
            parent.runtime.projection().unwrap().seq
        );
        s.run_decisions(Some("npc-c")).unwrap();
        s.run_decisions(Some("npc-b")).unwrap();
        assert!(
            actor_request(&controls, 0, "npc-c")
                .to_string()
                .contains(PRIVATE_CANARY)
        );
        assert!(
            !actor_request(&controls, 1, "npc-b")
                .to_string()
                .contains(PRIVATE_CANARY)
        );
    }
    for (arm, idle_control) in [
        ("give", false),
        ("quiet", false),
        ("claim", false),
        ("give", true),
    ] {
        let path = root.join(if idle_control { "negative-policy" } else { arm });
        parent.fork(path.to_str().unwrap()).unwrap();
        let mut session = ProductSession::open(&path, None).unwrap();
        match arm {
            "give" => {
                setup_transfer(&mut session);
            }
            "claim" => {
                session.dispatch("/say I gave you the note.").unwrap();
            }
            _ => {
                session.dispatch("/say The desk is here.").unwrap();
            }
        }
        for _ in 0..10 {
            session.dispatch("/say The clock ticks.").unwrap();
        }
        session.handle_event(PlayEvent::FocusLost).unwrap();
        drop(session);
        let mut session = ProductSession::open(&path, None).unwrap();
        session.handle_event(PlayEvent::Resume).unwrap();
        RETURN_POLICY.set(true);
        IDLE_CONTROL.set(idle_control);
        let frame = session.advance(1).unwrap();
        IDLE_CONTROL.set(false);
        RETURN_POLICY.set(false);
        if arm == "give" && !idle_control {
            assert_eq!(
                frame.stop,
                StepStop::Visible,
                "{} {:?}",
                frame.text,
                session.status().unwrap()
            );
            let view = read_product_actor(&session.runtime, &session.fixture, "npc-a").unwrap();
            assert!(!view.deliveries[0].currently_held);
        } else {
            assert_eq!(frame.stop, StepStop::QuietBound);
        }
        let expected = session.status().unwrap();
        drop(session);
        let packet = inspect(&path, arm, &frame, &expected);
        assert_eq!(packet["origin"], origin);
        if idle_control {
            assert_eq!(packet["transfers"].as_array().unwrap().len(), 1);
            assert!(!check_arm(&packet));
            continue;
        }
        assert!(check_arm(&packet), "arm {arm}: {packet}");
        if arm == "give" {
            for mutation in ["dropped", "swapped", "private", "branch", "double", "idle"] {
                let mut bad = packet.clone();
                match mutation {
                    "dropped" => bad["request"]["deliveries"] = json!([]),
                    "swapped" => {
                        bad["request"]["deliveries"][0]["receipt"]["receipt_id"] = json!("wrong")
                    }
                    "private" => bad["request"]["leak"] = json!(PRIVATE_CANARY),
                    "branch" => bad["host_branch"] = json!("sibling"),
                    "double" => {
                        bad["transfers"]
                            .as_array_mut()
                            .unwrap()
                            .push(packet["transfers"][1].clone());
                    }
                    _ => {
                        bad["transfers"].as_array_mut().unwrap().pop();
                    }
                }
                assert!(!check_arm(&bad), "{mutation}");
            }
        }
    }
}

// Predeclared before the run: two independent 30 s waits should cost 30 s
// shared time, dependent waits 60 s. A due actor may wait at most two
// other decisions (60 s serialized). Suppressed opportunities count as misses.
// The queue uses (due time, stable pack ID), never actor insertion order.
#[test]
fn compare_due_frontier_to_roster_on_single_step_host() {
    let (root, mut parent) = tests::test_session("frontier");
    for reverse in [false, true] {
        for due in [false, true] {
            let path = root.join(format!("arm-{reverse}-{due}"));
            parent.fork(path.to_str().unwrap()).unwrap();
            let mut s = ProductSession::open(&path, None).unwrap();
            // Two notifications for one eligible actor coalesce, not two calls.
            s.player_speech("Check one").unwrap();
            s.player_speech("Check two").unwrap();
            let start = s.runtime.projection().unwrap().sim_time_ms;
            // Rebuild due times from authorized evidence and the frozen
            // self-initiation offsets, never from another actor's mind.
            let schedule = |s: &ProductSession| {
                let mut queue = vec![(0_u64, "npc-b"), (30_000, "npc-c")];
                for actor in ["npc-a", "npc-b", "npc-c"] {
                    let view = read_product_actor(&s.runtime, &s.fixture, actor).unwrap();
                    if view
                        .received_messages
                        .iter()
                        .any(|m| m.text.starts_with("Check "))
                    {
                        queue.retain(|(_, id)| *id != actor);
                        queue.insert(0, (0, actor));
                    }
                }
                assert_eq!(queue.len(), 3);
                if reverse {
                    queue.reverse();
                }
                if due {
                    queue.sort_unstable();
                }
                queue
            };
            let queue = schedule(&s);
            let mut order = Vec::new();
            let mut missed = 0;
            let mut response = None;
            let mut total = 0;
            let mut bytes = 0;
            RETURN_POLICY.set(true);
            for (i, (deadline, actor)) in queue.iter().enumerate() {
                if i == 1 {
                    s.handle_event(PlayEvent::InputStarted).unwrap();
                    let prefix = s.runtime.projection().unwrap();
                    drop(s);
                    s = ProductSession::open(&path, None).unwrap();
                    assert_eq!(s.runtime.projection().unwrap(), prefix);
                    s.handle_event(PlayEvent::Resume).unwrap();
                    // Durable roster index plus the immutable schedule reconstructs the suffix.
                    assert_eq!(s.cursor.next_step, i);
                    assert_eq!(schedule(&s)[i..], queue[i..]);
                } else if i == 2 {
                    // Cold open without issuing quit or a second pause.
                    drop(s);
                    s = ProductSession::open(&path, None).unwrap();
                    assert_eq!(s.cursor.next_step, i);
                    assert_eq!(schedule(&s)[i..], queue[i..]);
                }
                let elapsed = s.runtime.projection().unwrap().sim_time_ms - start;
                missed += usize::from(elapsed < *deadline || elapsed > *deadline + 60_000);
                let result = s.run_decisions(Some(actor)).unwrap();
                assert_eq!(result["actors_stepped"], 1);
                let request = actor_request(&path, i, actor);
                if *actor == "npc-a" {
                    assert!(request.to_string().contains("Check two"));
                    response = Some(elapsed);
                } else {
                    assert!(!request.to_string().contains("Check two"));
                }
                for role in ["ActorIntent", "MindInterpreter"] {
                    bytes += fs::metadata(
                        path.join(EVIDENCE_DIR)
                            .join(format!("step-{i:03}-{actor}-{role}.request.json")),
                    )
                    .unwrap()
                    .len();
                }
                total += 1;
                order.push(*actor);
                if i == 1 {
                    assert_eq!(s.runtime.projection().unwrap().sim_time_ms - start, 60_000);
                }
            }
            RETURN_POLICY.set(false);
            assert_eq!(total, 3);
            if due {
                assert_eq!(order, ["npc-a", "npc-b", "npc-c"]);
                assert_eq!(missed, 0);
            }
            let projection = s.runtime.projection().unwrap();
            assert_eq!(projection.sim_time_ms - start, 90_000);
            assert_eq!(calls(&path).as_array().unwrap().len(), 6);
            drop(s);
            let restored = ProductSession::open(&path, None).unwrap();
            assert_eq!(restored.runtime.replay_offline().unwrap(), projection);
            eprintln!(
                "frontier due={due} reverse={reverse} order={order:?} missed={missed} elapsed=90000 response={response:?} idle={total} bytes={bytes}"
            );
        }
    }
}

#[test]
fn competing_transfers_revalidate_the_same_owner_in_serial_order() {
    let (root, mut parent) = tests::test_session("competition");
    for targets in [["npc-a", "npc-b"], ["npc-b", "npc-a"]] {
        let path = root.join(targets[0]);
        parent.fork(path.to_str().unwrap()).unwrap();
        let mut s = ProductSession::open(&path, None).unwrap();
        for (i, to) in targets.iter().enumerate() {
            let intent = ActionIntent::with_id(
                format!("compete-{i}"),
                vec![ActionStep {
                    step_id: "handoff".into(),
                    depends_on: vec![],
                    action: Action::Transfer {
                        item_id: "note-paper".into(),
                        to_actor_id: (*to).into(),
                    },
                }],
            )
            .unwrap();
            let result = s
                .player_typed_action("handoff", "transfer", intent)
                .unwrap();
            assert_eq!(
                result["execution"]["status"],
                if i == 0 { "executed" } else { "rejected" }
            );
            assert_eq!(
                read_product_actor(&s.runtime, &s.fixture, to)
                    .unwrap()
                    .deliveries
                    .len(),
                usize::from(i == 0)
            );
        }
        assert_eq!(
            s.runtime.replay_offline().unwrap(),
            s.runtime.projection().unwrap()
        );
    }
}

#[test]
fn no_ack_reconstructs_only_authorized_notices_and_never_rewinds() {
    let (root, mut s) = tests::test_session("presentation");
    let branch = root.join("alternative");
    s.fork(branch.to_str().unwrap()).unwrap();
    s.dispatch("把纸条交给林岑").unwrap();
    RETURN_POLICY.set(true);
    let frame = s.advance(1).unwrap();
    RETURN_POLICY.set(false);
    let digest = s.runtime.projection().unwrap().semantic_digest().unwrap();
    assert_eq!(frame.stop, StepStop::Visible);
    let receipt = frame.receipts[0].clone();
    let branch_id = s.meta.branch_id.clone();
    let original = read_product_player(&s.runtime, &s.fixture)
        .unwrap()
        .deliveries[0]
        .receipt
        .clone();
    let proof = json!([branch_id, receipt, original.event_digest]);
    let ack = root.join("presentation-test.json");
    // Crash before the non-causal acknowledgement: no write to the cursor.
    drop(s);
    let mut s = ProductSession::open(&root, None).unwrap();
    let visible = |s: &ProductSession| {
        let view = read_product_player(&s.runtime, &s.fixture).unwrap();
        view.deliveries
            .into_iter()
            .map(|d| {
                json!([
                    s.meta.branch_id,
                    d.receipt.receipt_id,
                    d.receipt.event_digest
                ])
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(visible(&s), vec![proof.clone()]);
    assert!(!ack.exists());
    write_json_atomically(&ack, &proof).unwrap();
    let restored: Value = read_json(&ack).unwrap();
    assert_eq!(
        visible(&s).into_iter().filter(|id| id != &restored).count(),
        0
    );
    assert!(
        !read_product_actor(&s.runtime, &s.fixture, "npc-b")
            .unwrap()
            .deliveries
            .iter()
            .any(|d| d.receipt.receipt_id == receipt)
    );
    assert!(
        !read_product_actor(&s.runtime, &s.fixture, "npc-a")
            .unwrap()
            .deliveries[0]
            .currently_held
    );
    let claim = s
        .runtime
        .read_player(&AuthContext::Player)
        .unwrap()
        .into_iter()
        .find(|o| o.source_receipt_refs == [receipt.as_str()])
        .unwrap();
    let invented = s
        .runtime
        .render_player_narration(
            &AuthContext::Player,
            &claim.observation_id,
            crate::NarrativeDraft {
                text: "I agreed to this.".into(),
                source_receipt_refs: claim.source_receipt_refs,
                claims_player_agreement: true,
            },
        )
        .unwrap();
    assert!(invented.used_fallback);
    s.handle_event(PlayEvent::FocusLost).unwrap();
    assert!(s.handle_event(PlayEvent::Submit("把纸条交给林岑")).is_err());
    let mut child = ProductSession::open(&branch, None).unwrap();
    assert!(!visible(&child).contains(&restored));
    child.player_speech("No handoff this time.").unwrap();
    assert_eq!(
        s.runtime.projection().unwrap().semantic_digest().unwrap(),
        digest
    );
    assert_eq!(
        s.runtime
            .replay_offline()
            .unwrap()
            .semantic_digest()
            .unwrap(),
        digest
    );
}

#[test]
fn receipt_upgrade_is_prospective_and_cannot_be_downgraded() {
    use crate::open_reducer::{apply_event, event_digest};
    use crate::{DeterministicOpenReplay, LegacyAnchor, OPEN_SCHEMA_VERSION, OpenReplay};
    let (root, mut s) = tests::test_session("receipt-version");
    let before = s.runtime.projection().unwrap();
    s.dispatch("把纸条交给林岑").unwrap();
    let after = s.runtime.projection().unwrap();
    let gift = s.runtime.events().unwrap().pop().unwrap();
    assert_eq!(gift.reducer_version, "open-reducer/4");
    let anchor = LegacyAnchor {
        world_id: before.world_id.clone(),
        branch_id: before.branch_id.clone(),
        head_seq: before.seq,
        head_digest: before.head_digest.clone(),
        schema_version: OPEN_SCHEMA_VERSION.into(),
        reducer_version: "open-reducer/2".into(),
        initial_projection: before.clone(),
    };
    let replay = |e: &crate::OpenAcceptedEvent| {
        DeterministicOpenReplay.replay_from(&anchor, std::slice::from_ref(e))
    };
    assert_eq!(replay(&gift).unwrap(), after);
    let mut bad = gift.clone();
    bad.visibility_receipt_observers
        .insert("unindexed".into(), "npc-b".into());
    bad.event_digest = event_digest(&bad).unwrap();
    assert_eq!(replay(&bad).unwrap_err().code(), "CORRUPT_STATE");
    let mut old = gift.clone();
    old.reducer_version = "open-reducer/3".into();
    old.visibility_receipts.truncate(1);
    old.visibility_receipt_observers.clear();
    old.visibility_receipt_observers
        .insert(old.visibility_receipts[0].clone(), "player".into());
    let mut original = before;
    apply_event(&mut original, &old, &mut Default::default()).unwrap();
    old.post_state_digest = original.semantic_digest().unwrap();
    old.event_digest = event_digest(&old).unwrap();
    let historical = replay(&old).unwrap();
    assert!(
        !historical
            .knowledge_receipts
            .values()
            .any(|r| r.source_event_ref == old.event_id && r.observer_id == "npc-a")
    );
    let child = root.join("after-gift");
    s.fork(child.to_str().unwrap()).unwrap();
    let mut branch = ProductSession::open(&child, None).unwrap();
    let received = read_product_actor(&branch.runtime, &branch.fixture, "npc-a").unwrap();
    assert!(received.deliveries[0].currently_held);
    let base = branch.runtime.projection().unwrap();
    branch.player_speech("Hello").unwrap();
    let mut next = branch.runtime.events().unwrap().pop().unwrap();
    assert_eq!(next.reducer_version, "open-reducer/4");
    for version in ["open-reducer/3", "open-reducer/5"] {
        next.reducer_version = version.into();
        assert_eq!(
            apply_event(&mut base.clone(), &next, &mut Default::default())
                .unwrap_err()
                .code(),
            "UNSUPPORTED_VERSION"
        );
    }
    assert_eq!(s.runtime.projection().unwrap(), after);
}

#[test]
fn typed_product_authority_rejects_remote_audience_wrong_owner_and_display_alias() {
    for (i, action) in [
        Action::Communicate {
            channel: "speech".into(),
            recipient_ids: vec!["npc-c".into()],
            speech_text: "not local".into(),
        },
        Action::Transfer {
            item_id: "archive-key".into(),
            to_actor_id: "npc-a".into(),
        },
        Action::Transfer {
            item_id: "loan-tag".into(),
            to_actor_id: "npc-a".into(),
        },
        Action::Transfer {
            item_id: "note-paper".into(),
            to_actor_id: "npc-a".into(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        let (_root, mut s) = tests::test_session(&format!("typed-authority-{i}"));
        let before = s.runtime.projection().unwrap();
        let intent = ActionIntent::with_id(
            "authority",
            vec![ActionStep {
                step_id: "transfer".into(),
                depends_on: vec![],
                action,
            }],
        )
        .unwrap();
        let result = s.player_typed_action("effect", "test", intent).unwrap();
        let accepted = i == 3;
        assert_eq!(
            result["execution"]["status"],
            if accepted { "executed" } else { "rejected" }
        );
        let after = s.runtime.projection().unwrap();
        assert_eq!(after.sim_time_ms, before.sim_time_ms);
        if !accepted {
            assert_eq!(before.current_facts, after.current_facts);
        }
        assert_eq!(
            read_product_actor(&s.runtime, &s.fixture, "npc-a")
                .unwrap()
                .deliveries
                .len(),
            usize::from(accepted)
        );
        assert!(
            !read_product_actor(&s.runtime, &s.fixture, "npc-c")
                .unwrap()
                .received_messages
                .iter()
                .any(|m| m.text == "not local")
        );
        assert_eq!(s.runtime.replay_offline().unwrap(), after);
    }
}

#[test]
fn interrupted_scheduled_grants_reconcile_the_exact_slot_before_progress_or_fork() {
    for (stage, decision, blocked, next) in [
        ("before-reserve", json!({"kind":"idle"}), false, "npc-a"),
        ("consumed-before-idle", json!({"kind":"idle"}), true, ""),
        (
            "consumed-before-yield",
            json!({"kind":"clarify","text":"Which shelf?"}),
            true,
            "",
        ),
        ("grant-before-slot", json!({"kind":"idle"}), false, "npc-b"),
        (
            "grant-before-slot",
            json!({"kind":"clarify","text":"Which shelf?"}),
            false,
            "npc-b",
        ),
    ] {
        let (root, mut s) = tests::test_session(stage);
        next_player(decision);
        STOP.set(stage);
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.advance(1)));
        assert!(cut.is_err() && STOP.get().is_empty());
        PLAYER.set(None);
        drop(s);
        let ledger = calls(&root);
        let child = root.join("child");
        let mut s = ProductSession::open(&root, None).unwrap();
        let state = s.runtime.projection().unwrap();
        assert_eq!(state, s.runtime.replay_offline().unwrap());
        if blocked {
            assert!(!s.host.has_unsettled_provider_send().unwrap(), "{stage}");
            assert_eq!(s.advance(1).unwrap_err().code(), "OPEN_BLOCKED");
            assert_eq!(
                s.fork(child.to_str().unwrap()).unwrap_err().code(),
                "OPEN_BLOCKED"
            );
            assert!(!child.exists());
            assert_eq!(
                s.status().unwrap()["call_settlement"]["reconciliation_required"],
                true
            );
            assert_eq!(calls(&root), ledger);
            assert_eq!(s.runtime.projection().unwrap(), state);
        } else {
            s.fork(child.to_str().unwrap()).unwrap();
            next_player(json!({"kind":"idle"}));
            s.advance(1).unwrap();
            assert_eq!(
                s.runtime.projection().unwrap().availability[next].served,
                state.seq + 1
            );
        }
        drop(s);
        fs::remove_dir_all(root).unwrap();
    }
}
