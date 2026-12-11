use super::*;
use crate::{
    Action, ActionStep,
    product_world::{PRODUCT_WORLD_ID, ProductWorldFixture, seed_open_runtime},
};
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn typed_occurrence_survives_a_failed_commit_and_replays_exactly_once() {
    let dir = std::env::temp_dir().join(format!(
        "rw-input-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("open.db");
    let fixture = ProductWorldFixture::for_world_id(PRODUCT_WORLD_ID).unwrap();
    let open =
        || OpenRuntime::create_with_branch(&path, fixture.open_pack().clone(), "branch").unwrap();
    let mut runtime = open();
    seed_open_runtime(&mut runtime, &fixture).unwrap();
    let base = runtime.projection().unwrap().seq;
    let instance = runtime.allocate_product_input_occurrence().unwrap();
    let wait = |id: &str, duration| {
        ActionIntent::with_id(
            id,
            vec![ActionStep {
                step_id: "wait".into(),
                depends_on: vec![],
                action: Action::wait(duration),
            }],
        )
        .unwrap()
    };
    let input = "wait 1";
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER cut BEFORE INSERT ON open_v1_action_intents BEGIN SELECT RAISE(ABORT,'cut'); END").unwrap();
    assert!(
        runtime
            .product_submit_player_occurrence(input, wait(&instance, 1))
            .is_err()
    );
    assert_eq!(runtime.projection().unwrap().seq, base);
    drop(runtime);
    db.execute_batch("DROP TRIGGER cut").unwrap();
    let mut runtime = open();
    assert!(
        runtime
            .product_submit_player_occurrence(input, wait(&instance, 2))
            .is_err()
    );
    assert!(
        runtime
            .product_submit_player_occurrence("different", wait(&instance, 1))
            .is_err()
    );
    let committed = runtime
        .product_submit_player_occurrence(input, wait(&instance, 1))
        .unwrap();
    assert_eq!(committed.status, OpenSubmissionStatus::Accepted);
    assert!(
        runtime
            .research_action_intent_execution(&instance)
            .unwrap()
            .is_some()
    );
    drop(runtime);
    let mut runtime = open();
    let duplicate = runtime
        .product_submit_player_occurrence(input, wait(&instance, 1))
        .unwrap();
    assert_eq!(duplicate.status, OpenSubmissionStatus::IdempotentReplay);
    assert_eq!(
        duplicate.event.unwrap().event_id,
        committed.event.unwrap().event_id
    );
    assert_eq!(
        runtime
            .product_submit_player_occurrence("different", wait(&instance, 1))
            .unwrap_err()
            .code(),
        "IDEMPOTENCY_MISMATCH"
    );
    assert!(
        runtime
            .product_submit_player_occurrence(input, wait(&instance, 2))
            .is_err()
    );
    let second = runtime.allocate_product_input_occurrence().unwrap();
    assert_ne!(instance, second);
    assert_eq!(
        runtime
            .product_submit_player_occurrence(input, wait(&second, 1))
            .unwrap()
            .status,
        OpenSubmissionStatus::Accepted
    );
    assert_eq!(runtime.replay_offline().unwrap().seq, base + 2);
    // The CLI, unlike the retained-token caller above, cannot retry an
    // occurrence after surfacing an error. Only its own rolled-back job is retired.
    let failed = runtime.allocate_product_input_occurrence().unwrap();
    db.execute_batch("CREATE TRIGGER cut BEFORE INSERT ON open_v1_action_intents BEGIN SELECT RAISE(ABORT,'cut'); END").unwrap();
    assert!(
        runtime
            .submit_new_player_input(input, wait(&failed, 1))
            .is_err()
    );
    db.execute_batch("DROP TRIGGER cut").unwrap();
    let next = runtime.allocate_product_input_occurrence().unwrap();
    assert_eq!(
        runtime
            .submit_new_player_input("wait 2", wait(&next, 2))
            .unwrap()
            .status,
        OpenSubmissionStatus::Accepted
    );
    assert_eq!(runtime.replay_offline().unwrap().seq, base + 3);
    drop(runtime);
    drop(db);
    fs::remove_dir_all(dir).unwrap();
}

#[path = "../../../tests/support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;
const CUT_INPUT: &str = "REALWORLD_UNIT_TEST_INPUT_CUT";
const INPUT_DB: &str = "REALWORLD_UNIT_TEST_INPUT_DB";
pub(super) fn cut_after_product_enqueue() {
    if std::env::var_os(CUT_INPUT).is_some() {
        std::process::exit(97);
    }
}
fn sample_intent(id: &str) -> ActionIntent {
    ActionIntent::with_id(
        id,
        vec![ActionStep {
            step_id: "wait".into(),
            depends_on: vec![],
            action: Action::wait(1),
        }],
    )
    .unwrap()
}
#[test]
fn child_enqueues_product_input_for_process_cut() {
    let Some(path) = std::env::var_os(INPUT_DB) else {
        return;
    };
    let fixture = ProductWorldFixture::for_world_id(PRODUCT_WORLD_ID).unwrap();
    let mut rt =
        OpenRuntime::open_existing_with_branch(path, fixture.open_pack().clone(), "branch")
            .unwrap();
    let intent = sample_intent("interrupted");
    match std::env::var(CUT_INPUT).unwrap().as_str() {
        "one-shot" => {
            rt.submit_new_player_input("wait", intent).unwrap();
        }
        "retained" => {
            rt.product_submit_player_occurrence("wait", intent).unwrap();
        }
        _ => panic!("unknown cut"),
    }
    panic!("missed enqueue cut");
}
#[test]
fn cold_writer_retires_only_interrupted_one_shot_input() {
    for mode in ["one-shot", "retained", "one-shot-with-peer"] {
        let dir = std::env::temp_dir().join(format!(
            "rw-input-loss-{}-{}-{mode}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("open.db");
        let fixture = ProductWorldFixture::for_world_id(PRODUCT_WORLD_ID).unwrap();
        let open = || {
            OpenRuntime::create_with_branch(&path, fixture.open_pack().clone(), "branch").unwrap()
        };
        let mut rt = open();
        seed_open_runtime(&mut rt, &fixture).unwrap();
        let seq = rt.projection().unwrap().seq;
        drop(rt);
        let child_name =
            "open_runtime::product_occurrence_tests::child_enqueues_product_input_for_process_cut";
        let child_mode = if mode == "retained" {
            "retained"
        } else {
            "one-shot"
        };
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", child_name])
            .env(CUT_INPUT, child_mode)
            .env(INPUT_DB, &path)
            .output_bounded()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(97),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        let mut rt = open();
        assert_eq!(rt.projection().unwrap().seq, seq);
        assert_eq!(
            rt.store
                .pending_jobs()
                .unwrap()
                .iter()
                .filter(|r| r.status == "queued")
                .count(),
            1
        );
        // Paused sessions must not discard work until the owner resumes.
        if mode == "one-shot" {
            rt.pause().unwrap();
            rt.recover_abandoned_player_inputs().unwrap();
            assert_eq!(
                rt.store
                    .pending_jobs()
                    .unwrap()
                    .iter()
                    .filter(|r| r.status == "queued")
                    .count(),
                1
            );
            rt.reopen().unwrap();
        }
        let peer = if mode == "one-shot-with-peer" {
            Some(
                rt.submit_text(AuthContext::Player, "ordinary independent job")
                    .unwrap()
                    .job_id,
            )
        } else {
            None
        };
        rt.recover_abandoned_player_inputs().unwrap();
        rt.recover_abandoned_player_inputs().unwrap();
        if let Some(peer) = peer {
            let live: Vec<_> = rt
                .store
                .pending_jobs()
                .unwrap()
                .into_iter()
                .filter(|r| r.status == "queued")
                .map(|r| r.job_id)
                .collect();
            assert_eq!(live, [peer.clone()]);
            assert!(
                rt.submit_new_player_input("next", sample_intent("next"))
                    .is_err()
            );
            rt.cancel_job(&peer, "control releases its own independent job")
                .unwrap();
        }
        if mode == "retained" {
            assert!(
                rt.submit_new_player_input("next", sample_intent("next"))
                    .is_err()
            );
            assert_eq!(
                rt.product_submit_player_occurrence("wait", sample_intent("interrupted"))
                    .unwrap()
                    .status,
                OpenSubmissionStatus::Accepted
            );
        }
        assert_eq!(
            rt.submit_new_player_input("next", sample_intent("next"))
                .unwrap()
                .status,
            OpenSubmissionStatus::Accepted
        );
        assert_eq!(
            rt.replay_offline().unwrap().seq,
            seq + if mode == "retained" { 2 } else { 1 }
        );
        drop(rt);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn retired_player_input_does_not_block_an_independent_provider_actor() {
    for with_queued_peer in [false, true] {
        actor_after_retired_input(with_queued_peer);
    }
}

fn actor_after_retired_input(with_queued_peer: bool) {
    use crate::actor_request::actor_decision_request_with_contract;
    use crate::provider::{ProviderResult, ProviderUsage};
    use crate::research_domain::{RESEARCH_PROTOCOL_VERSION, RoleOutput};

    let dir = std::env::temp_dir().join(format!(
        "rw-actor-after-input-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("open.db");
    let fixture = ProductWorldFixture::for_world_id(PRODUCT_WORLD_ID).unwrap();
    let mut runtime =
        OpenRuntime::create_with_branch(&path, fixture.open_pack().clone(), "branch").unwrap();
    seed_open_runtime(&mut runtime, &fixture).unwrap();
    let base = runtime.projection().unwrap().seq;
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER stop_player_commit BEFORE INSERT ON open_v1_action_intents
         BEGIN SELECT RAISE(ABORT,'test action write cut'); END;",
    )
    .unwrap();
    assert_eq!(
        runtime
            .submit_new_player_input("wait 1", sample_intent("retire-before-other-actor"))
            .unwrap_err()
            .code(),
        "STORAGE_ERROR"
    );
    db.execute_batch("DROP TRIGGER stop_player_commit").unwrap();
    drop(db);
    drop(runtime);
    let mut runtime =
        OpenRuntime::open_existing_with_branch(&path, fixture.open_pack().clone(), "branch")
            .unwrap();
    let retired = runtime.store.pending_jobs().unwrap().pop().unwrap();
    assert_eq!(retired.status, "rejected");
    assert_eq!(runtime.projection().unwrap().seq, base);

    let actor = fixture.npc_ids()[0];
    let mut host =
        ResearchHost::new_mock(fixture.research_pack().clone(), "branch", "offline").unwrap();
    let material = host.head().pack_digest.clone();
    let label = "typed-npc-after-player";
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
            &mut host,
            ResearchRole::ActorIntent,
            label,
            actor,
            &material,
            &[],
        )
        .unwrap();
    let model = "fixture:offline";
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        model,
        &pending.request_bytes,
    )
    .unwrap();
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)
        .unwrap();
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: pending.job_id.clone(),
        kind: "act".into(),
        text: serde_json::to_string(&sample_intent(label)).unwrap(),
        requested_listener_ids: Vec::new(),
    };
    let mocked = ProviderResult::mock(
        &pending.call_id,
        &request.request_digest,
        model,
        serde_json::to_vec(&output).unwrap(),
        ProviderUsage::default(),
    )
    .unwrap();
    let outcome = host
        .accept_provider_result(&pending.call_id, &pending.request_digest, mocked)
        .unwrap();
    let ticket = host.prepare_provider_commit(&outcome).unwrap();
    let research = ResearchCommitRequest {
        record_id: format!("{label}-record"),
        scheduler_key: format!("{label}-scheduler"),
        actor_id: actor.into(),
        mind_update: None,
    };
    let commit = |rt: &mut OpenRuntime, host: &mut ResearchHost| {
        rt.commit_provider_role_outcome(host, &ticket, &outcome, research.clone())
    };

    // A real queued foreign job still owns its place, including across reopen.
    if with_queued_peer {
        let foreign = runtime
            .submit_text(AuthContext::Player, "other job")
            .unwrap();
        drop(runtime);
        runtime =
            OpenRuntime::open_existing_with_branch(&path, fixture.open_pack().clone(), "branch")
                .unwrap();
        assert_eq!(
            commit(&mut runtime, &mut host).unwrap_err().code(),
            "PROVIDER_CONCURRENCY_BLOCKED"
        );
        assert_eq!(runtime.projection().unwrap().seq, base);
        assert_eq!(
            runtime.jobs.record(&foreign.job_id).unwrap().status,
            "queued"
        );
        // Explicitly resolve the peer through its owner, rather than deleting a row.
        runtime
            .cancel_job(&foreign.job_id, "independent test work finished")
            .unwrap();
    }
    let accepted = commit(&mut runtime, &mut host).unwrap();
    assert_eq!(accepted.status, OpenSubmissionStatus::Accepted);
    assert_eq!(accepted.event.unwrap().seq, base + 1);
    assert_eq!(runtime.replay_offline().unwrap().seq, base + 1);
    assert_eq!(
        runtime.jobs.record(&retired.job_id).unwrap().status,
        "rejected"
    );
    drop(runtime);
    fs::remove_dir_all(dir).unwrap();
}
