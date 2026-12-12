//! Durable publication and retry controls through the public offline APIs.
use realworld::{
    AuthContext, DeterministicOpenReplay, LegacyMigrator, OpenReplay, OpenRuntime,
    OpenSubmissionStatus, Runtime, WorldPackSnapshot, WorldRule,
    product_world::{ProductWorldFixture, available_product_world_ids, seed_open_runtime},
};
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

struct FixtureDir(PathBuf);
impl FixtureDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("rw-{label}-{}-{stamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn pack() -> WorldPackSnapshot {
    WorldPackSnapshot::new(
        "recovery-world",
        "1",
        vec![WorldRule::public("world-rule:public", "public")],
    )
    .unwrap()
}
fn proposal(job_id: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"schema_version":"r1.open/1.0","job_ref":job_id,"candidate_id":format!("candidate-{job_id}"),"candidate_kind":"semantic_outcome","disposition":"propose","reasoning_summary":"offline control","evidence_refs":["world-rule:public"],"unknowns":[],"changes":[{"op_key":"new-fact","op":"fact_assert","source_refs":["world-rule:public"],"subject_ref":"player","predicate":"holds","object":{"kind":"text","value":job_id},"qualifiers":{}}]})).unwrap()
}
fn pair(runtime: &mut OpenRuntime) -> (String, String) {
    let left = runtime
        .submit_text(AuthContext::Player, "left")
        .unwrap()
        .job_id;
    let right = runtime
        .submit_text(AuthContext::Player, "right")
        .unwrap()
        .job_id;
    (left, right)
}
#[test]
fn terminal_group_does_not_strand_next_same_head_cohort() {
    let dir = FixtureDir::new("group");
    let path = dir.0.join("world.db");
    let mut runtime = OpenRuntime::create(&path, pack()).unwrap();
    let (a, b) = pair(&mut runtime);
    assert_eq!(
        runtime.mock_return(&a, &proposal(&a)).unwrap().status,
        OpenSubmissionStatus::Queued
    );
    runtime.cancel_job(&a, "withdraw").unwrap();
    runtime.cancel_job(&b, "withdraw").unwrap();
    assert_eq!(runtime.projection().unwrap().seq, 0);
    drop(runtime);
    let mut runtime = OpenRuntime::create(&path, pack()).unwrap();
    let (a, b) = pair(&mut runtime);
    assert_eq!(
        runtime.mock_return(&b, &proposal(&b)).unwrap().status,
        OpenSubmissionStatus::Queued
    );
    runtime.mock_return(&a, &proposal(&a)).unwrap();
    assert_eq!(runtime.events().unwrap().len(), 1);
    let live_replay = runtime.replay_offline().unwrap();
    let live_projection = runtime.projection().unwrap();
    assert_eq!(live_replay.head_digest, live_projection.head_digest);
    assert_eq!(live_replay.current_facts, live_projection.current_facts);
    // Offline replay includes the pending-job control ledger; projection()
    // deliberately returns only the canonical world row.
    assert_eq!(live_replay.pending_jobs.len(), 3);
    assert!(
        live_replay
            .pending_jobs
            .values()
            .all(|status| status == "rejected")
    );
    drop(runtime);
    let restored = OpenRuntime::create(&path, pack()).unwrap();
    assert_eq!(restored.replay_offline().unwrap(), live_replay);
    assert_eq!(restored.projection().unwrap(), live_projection);
    assert_eq!(restored.projection().unwrap().seq, 1);
}
#[test]
fn withdrawing_one_peer_still_settles_the_genuine_staged_survivor() {
    let mut runtime = OpenRuntime::new_in_memory(pack()).unwrap();
    let (a, b) = pair(&mut runtime);
    assert_eq!(
        runtime.mock_return(&a, &proposal(&a)).unwrap().status,
        OpenSubmissionStatus::Queued
    );
    runtime.cancel_job(&b, "withdraw").unwrap();
    assert_eq!(runtime.events().unwrap().len(), 1);
    assert_eq!(runtime.events().unwrap()[0].job_ref, a);
}
#[test]
fn returned_migration_anchor_matches_cold_replay_before_and_after_first_event() {
    let dir = FixtureDir::new("migration");
    let source = dir.0.join("legacy.db");
    let target = dir.0.join("open.db");
    drop(Runtime::create(&source, 7).unwrap());
    let bytes = fs::read(&source).unwrap();
    let anchor = LegacyMigrator::copy_to_target(&source, &target, &pack(), "branch").unwrap();
    let mut open = OpenRuntime::open_with_branch(&target, pack(), "branch").unwrap();
    assert_eq!(anchor.initial_projection, open.replay_offline().unwrap());
    let a = open
        .submit_text(AuthContext::Player, "first event")
        .unwrap()
        .job_id;
    assert_eq!(
        open.mock_return(&a, &proposal(&a)).unwrap().status,
        OpenSubmissionStatus::Accepted
    );
    drop(open);
    let open = OpenRuntime::open_with_branch(&target, pack(), "branch").unwrap();
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&anchor, &open.events().unwrap())
            .unwrap(),
        open.replay_offline().unwrap()
    );
    assert_eq!(fs::read(source).unwrap(), bytes);
}
#[test]
fn interrupted_seed_batch_resumes_its_own_job_and_preserves_exact_history() {
    for world in available_product_world_ids() {
        let fixture = ProductWorldFixture::for_world_id(world).unwrap();
        let dir = FixtureDir::new("seed");
        let mut control = OpenRuntime::create_with_branch(
            dir.0.join("control.db"),
            fixture.open_pack().clone(),
            "branch",
        )
        .unwrap();
        let expected = seed_open_runtime(&mut control, &fixture).unwrap().event_ids;
        let expected_events = control.events().unwrap();
        for seq in [1, 2, expected.len()] {
            let path = dir.0.join(format!("cut-{seq}.db"));
            let make = || {
                OpenRuntime::open_with_branch(&path, fixture.open_pack().clone(), "branch").unwrap()
            };
            let mut runtime = make();
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("CREATE TRIGGER cut BEFORE INSERT ON open_v1_events WHEN NEW.seq='{seq}' BEGIN SELECT RAISE(ABORT,'injected cut'); END")).unwrap();
            assert!(seed_open_runtime(&mut runtime, &fixture).is_err());
            assert_eq!(runtime.events().unwrap(), expected_events[..seq - 1]);
            drop(runtime);
            conn.execute_batch("DROP TRIGGER cut").unwrap();
            for _ in 0..2 {
                let mut runtime = make();
                assert_eq!(
                    seed_open_runtime(&mut runtime, &fixture).unwrap().event_ids,
                    expected
                );
                assert_eq!(runtime.events().unwrap(), expected_events);
                assert_eq!(
                    runtime.replay_offline().unwrap(),
                    control.projection().unwrap()
                );
                let pending:i64=conn.query_row("SELECT COUNT(*) FROM open_v1_pending_jobs WHERE status IN ('queued','rejudging','candidate_staged')",[],|r|r.get(0)).unwrap();
                assert_eq!(pending, 0);
            }
        }
    }
}

#[test]
fn retry_does_not_reinitialize_an_existing_unmarked_or_managed_store() {
    for marker in [None, Some("1")] {
        let dir = FixtureDir::new("registry-control");
        let path = dir.0.join("open.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE open_v1_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);")
            .unwrap();
        if let Some(marker) = marker {
            conn.execute(
                "INSERT INTO open_v1_meta VALUES ('registry_managed',?1)",
                [marker],
            )
            .unwrap();
        }
        drop(conn);
        let before = fs::read(&path).unwrap();
        let err = OpenRuntime::create(&path, pack())
            .err()
            .expect("must preserve registry gate");
        assert_eq!(
            err.code(),
            if marker.is_none() {
                "REGISTRY_MIGRATION_REQUIRED"
            } else {
                "REGISTRY_REQUIRED"
            }
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[path = "open_recovery_contracts/event_append.rs"]
mod event_append;
