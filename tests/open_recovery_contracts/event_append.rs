//! Byte contracts at the SQL boundary; no writer or reducer helpers in the oracle.
use super::{FixtureDir, pack, proposal};
use realworld::{
    Action, ActionIntent, ActionStep, AuthContext, HostContextPlan, OpenFaultPoint, OpenRuntime,
    OpenSubmissionStatus, ResearchCommitRequest, ResearchMindUpdate,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

const ADMIN: AuthContext = AuthContext::Administrator;

// Hash the ordered rows, including the original JSON strings (no parse or
// canonicalization). Lengths and table boundaries are framed by JSON arrays.
// The pins below come from the independent writers at e69490f.
fn rows(path: &Path) -> String {
    let db = Connection::open(path).unwrap();
    let mut tables = Vec::new();
    for table in [
        "events",
        "projections",
        "visibility",
        "outbox",
        "audit",
        "jobs",
        "research_records",
        "action_intents",
        "mind_updates",
        "mind_state",
        "pending_mind_intents",
    ] {
        let mut query = db
            .prepare(&format!("SELECT * FROM open_v1_{table} ORDER BY 1"))
            .unwrap();
        let n = query.column_count();
        let values = query
            .query_map([], |row| {
                (0..n)
                    .map(|col| {
                        row.get::<_, rusqlite::types::Value>(col).map(|v| match v {
                            rusqlite::types::Value::Text(text) => Value::String(text),
                            rusqlite::types::Value::Integer(id) => Value::from(id),
                            _ => panic!("unexpected storage class in {table}"),
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        tables.push((table, values));
    }
    format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(serde_json::to_vec(&tables).unwrap()))
    )
}

fn assert_pin(path: &Path, route: &str, expected: &str) {
    assert_eq!(rows(path), expected, "{route}");
}

fn typed(runtime: &mut OpenRuntime, job: &str) -> realworld::Result<realworld::OpenSubmission> {
    let intent = ActionIntent::with_id(
        "pause-twice",
        vec![
            ActionStep {
                step_id: "first".into(),
                depends_on: vec![],
                action: Action::wait(7),
            },
            ActionStep {
                step_id: "second".into(),
                depends_on: vec!["first".into()],
                action: Action::wait(13),
            },
        ],
    )
    .unwrap();
    let research = ResearchCommitRequest {
        record_id: "r1".into(),
        scheduler_key: "k1".into(),
        actor_id: "player".into(),
        mind_update: Some(ResearchMindUpdate {
            actor_id: "player".into(),
            before_version: "0".into(),
            after_version: "1".into(),
            content: "I waited.".into(),
            receipt_refs: vec![],
        }),
    };
    runtime.mock_return_with_action_intent(job, &proposal(job), intent, research)
}

#[test]
fn ordinary_append_is_atomic_and_recoverable_at_every_cut() {
    use OpenFaultPoint::*;
    for fault in [
        None,
        Some(AfterEvent),
        Some(AfterProjection),
        Some(AfterReceipt),
        Some(AfterOutbox),
        Some(AfterResearchRecord),
        Some(AfterMindUpdate),
        Some(AfterWinnerCommitBeforeLosers),
    ] {
        let dir = FixtureDir::new("ordinary");
        let path = dir.0.join("open.db");
        let mut runtime = OpenRuntime::create(&path, pack()).unwrap();
        let job = runtime
            .submit_text(AuthContext::Player, "wait twice")
            .unwrap()
            .job_id;
        let before = rows(&path);
        runtime.set_fault(fault);
        let result = typed(&mut runtime, &job);
        let published = matches!(
            fault,
            None | Some(AfterMindUpdate | AfterWinnerCommitBeforeLosers)
        );
        if fault.is_none() {
            assert_eq!(result.unwrap().status, OpenSubmissionStatus::Accepted);
        } else {
            assert_eq!(result.unwrap_err().code(), "FAULT_INJECTED");
        }
        assert_eq!(runtime.events().unwrap().len(), usize::from(published));
        if !published {
            assert_eq!(rows(&path), before);
        }
        drop(runtime);
        for pass in 0..2 {
            let mut rt = OpenRuntime::open(&path, pack()).unwrap();
            if pass == 0 && !published {
                assert_eq!(rows(&path), before);
                assert_eq!(
                    typed(&mut rt, &job).unwrap().status,
                    OpenSubmissionStatus::Accepted
                );
            }
            assert_eq!(
                typed(&mut rt, &job).unwrap().status,
                OpenSubmissionStatus::IdempotentReplay
            );
            let p = rt.projection().unwrap();
            assert_eq!(p.sim_time_ms, 20);
            assert_eq!(p.seq, 1);
            assert_eq!(p, rt.replay_offline().unwrap());
            assert_eq!(rt.events().unwrap()[0].normalized_changes.len(), 3);
            assert_pin(
                &path,
                "typed",
                "0c7e9adcecf0542e5f25296f26d5e238dc9464c781cc5b4d74f86d386e1b4d79",
            );
        }
    }
}

fn send(rt: &mut OpenRuntime, name: &str, changes: Value) {
    let job = rt.submit_text(AuthContext::Player, name).unwrap().job_id;
    let mut raw: Value = serde_json::from_slice(&proposal(&job)).unwrap();
    raw["changes"] = changes;
    let status = rt
        .mock_return(&job, &serde_json::to_vec(&raw).unwrap())
        .unwrap()
        .status;
    assert_eq!(status, OpenSubmissionStatus::Accepted);
    assert_eq!(rt.projection().unwrap(), rt.replay_offline().unwrap());
}

#[test]
fn local_references_and_scoped_fork_match_original_writers() {
    let dir = FixtureDir::new("references");
    let path = dir.0.join("parent.db");
    let mut rt = OpenRuntime::create(&path, pack()).unwrap();
    send(
        &mut rt,
        "describe",
        json!([
            {"op":"entity_create","op_key":"desk","local_ref":"$desk","semantic_kind":"location","label":"desk","profile_text":"test desk","source_refs":["world-rule:public"]},
            {"op":"fact_assert","op_key":"surface","subject_ref":"$desk","predicate":"texture","object":{"kind":"text","value":"rough"},"qualifiers":{},"source_refs":["world-rule:public"]}
        ]),
    );
    let parent = rt.projection().unwrap();
    let desk = parent.entities.keys().next().unwrap();
    assert_eq!(
        &parent.current_facts.values().next().unwrap().subject_ref,
        desk
    );
    assert_eq!(rt.events().unwrap()[0].reducer_version, "open-reducer/2");
    assert_pin(
        &path,
        "local",
        "0a2dd67a7b9ad9670f0217182ff5cb51d0929f3a992a99c34352759522b61fbc",
    );
    let branch = dir.0.join("child.db");
    let mut child =
        OpenRuntime::create_fork_from_projection(&branch, pack(), &parent, "child", "cp").unwrap();
    send(
        &mut child,
        "scoped",
        json!([
            {"op":"precedent_add","op_key":"ruling","source_refs":["world-rule:public"],"scope_refs":[desk],"conditions_text":"at desk","result_text":"inspect surface","evidence_refs":["world-rule:public"],"exclusions_text":"other desks"}
        ]),
    );
    let job = child
        .submit_text(AuthContext::Player, "continue")
        .unwrap()
        .job_id;
    child.mock_return(&job, &proposal(&job)).unwrap();
    let events = child.events().unwrap();
    assert_eq!(events[0].parent_refs, [parent.head_digest]);
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.reducer_version == "open-reducer/3"));
    assert_eq!(child.projection().unwrap(), child.replay_offline().unwrap());
    drop(child);
    for _ in 0..2 {
        let reopened = OpenRuntime::open_with_branch(&branch, pack(), "child").unwrap();
        assert_eq!(reopened.events().unwrap(), events);
        assert_pin(
            &branch,
            "branch",
            "a164f2e073b140b1312907c10b2c873c53824875def751b8d24ec5ac01a5f61d",
        );
    }
    for version in ["open-reducer/2", "open-reducer/99"] {
        Connection::open(&branch).unwrap().execute("UPDATE open_v1_events SET json=json_set(json,'$.reducer_version',?1) WHERE seq='3'",[version]).unwrap();
        assert_eq!(
            OpenRuntime::open_with_branch(&branch, pack(), "child")
                .err()
                .unwrap()
                .code(),
            "UNSUPPORTED_VERSION"
        );
    }
}

#[test]
fn trusted_preview_batch_and_second_event_failure_are_atomic() {
    use OpenFaultPoint::*;
    for (fault, second) in [
        (None, false),
        (Some(AfterEvent), false),
        (Some(AfterProjection), false),
        (Some(AfterReceipt), false),
        (Some(AfterOutbox), false),
        (None, true),
        (Some(AfterTrustedCommitBeforeFinalize), false),
    ] {
        let dir = FixtureDir::new("trusted");
        let path = dir.0.join("open.db");
        let registry_path = dir.0.join("registry.db");
        let staged = dir.0.join("staged.db");
        drop(OpenRuntime::create(&staged, pack()).unwrap());
        let digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(std::fs::read(&staged).unwrap()))
        );
        let mut registry = realworld::ExternalBranchRegistry::open(&registry_path).unwrap();
        registry.begin("lease", &staged, &path, &digest).unwrap();
        registry.stage("lease").unwrap();
        registry.verify("lease").unwrap();
        registry.publish("lease").unwrap();
        registry
            .grant_writer("lease", &path, &pack().digest)
            .unwrap();
        drop(registry);
        let open = || {
            OpenRuntime::open_with_registry(&path, pack(), "branch-open", &registry_path, "lease")
                .unwrap()
        };
        let mut rt = open();
        rt.enable_trusted_batch(&ADMIN).unwrap();
        let dispatch = rt.begin_dispatch_set(&ADMIN, 10).unwrap().dispatch_set_id;
        let mut jobs = vec![];
        for name in ["first", "second"] {
            let job = rt
                .submit_text_with_host_context(
                    AuthContext::Player,
                    name,
                    HostContextPlan::for_read_keys(["source:world-rule:public"]),
                )
                .unwrap()
                .job_id;
            rt.register_dispatched_job(&ADMIN, &dispatch, &job).unwrap();
            let mut raw: Value = serde_json::from_slice(&proposal(&job)).unwrap();
            raw["changes"][0]["predicate"] = json!(name);
            let bytes = serde_json::to_vec(&raw).unwrap();
            jobs.push((job, bytes));
        }
        for (job, raw) in &jobs {
            rt.mock_return_trusted(job, raw).unwrap();
        }
        let before = rows(&path);
        if second {
            Connection::open(&path).unwrap().execute_batch("CREATE TRIGGER cut AFTER INSERT ON open_v1_outbox WHEN NEW.event_id='open-event-2' BEGIN SELECT RAISE(ABORT,'cut'); END").unwrap();
        }
        rt.set_fault(fault);
        let result = rt.seal_dispatch_set(&ADMIN, &dispatch);
        let published = matches!(fault, None | Some(AfterTrustedCommitBeforeFinalize)) && !second;
        if second {
            assert_eq!(result.unwrap_err().code(), "STORAGE_ERROR");
            Connection::open(&path)
                .unwrap()
                .execute_batch("DROP TRIGGER cut")
                .unwrap();
        } else if fault.is_some() {
            assert_eq!(result.unwrap_err().code(), "FAULT_INJECTED");
        } else {
            result.unwrap();
        }
        assert_eq!(rt.events().unwrap().len(), if published { 2 } else { 0 });
        if !published {
            assert_eq!(rows(&path), before);
        }
        drop(rt);
        for pass in 0..2 {
            let mut rt = open();
            if pass == 0 && !published {
                assert_eq!(rows(&path), before);
            }
            let seal = rt.seal_dispatch_set(&ADMIN, &dispatch).unwrap();
            for (job, raw) in &jobs {
                assert_eq!(
                    rt.mock_return_trusted(job, raw).unwrap().status,
                    OpenSubmissionStatus::IdempotentReplay
                );
            }
            let events = rt.events().unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(
                events.iter().map(|e| e.job_ref.clone()).collect::<Vec<_>>(),
                seal.ordered_job_ids
            );
            assert_eq!(rt.replay_offline().unwrap(), rt.projection().unwrap());
            assert_pin(
                &path,
                "trusted",
                "d4c0f15e2940301de1c3778ed826f7283d25dbf90fa99ded3e42656d04dfe81f",
            );
        }
    }
}

// A retained v1 prefix, synthesized independently of any writer. This is a
// real event (not merely an empty v1 anchor); no old bytes are updated.
#[test]
fn first_append_from_v1_preserves_retained_bytes() {
    let dir = FixtureDir::new("legacy");
    let path = dir.0.join("old.db");
    let rt = OpenRuntime::create(&path, pack()).unwrap();
    let mut state = rt.projection().unwrap();
    drop(rt);
    let pre = state.semantic_digest().unwrap();
    let entity = json!({"entity_id":"object","semantic_kind":"artifact","label":"old",
        "profile_text":"kept","source_refs":["world-rule:public"],"active":false});
    state.entities.insert(
        "object".into(),
        serde_json::from_value(entity.clone()).unwrap(),
    );
    state.seq = 1;
    let post = state.semantic_digest().unwrap();
    let mut legacy = json!({
        "schema_version":"r1.open/1.0","reducer_version":"open-reducer/1",
        "world_id":state.world_id,"branch_id":state.branch_id,"pack_digest":state.pack_digest,
        "event_id":"open-event-1","seq":"1","sim_time_ms":"0","origin_kind":"open_text",
        "actor_ref_or_none":null,"parent_refs":[],"job_ref":"legacy","attempt_ref":"legacy-0",
        "origin_command_digest":"fixture","semantic_verdict_ref":"verdict-legacy-0",
        "source_refs":["world-rule:public"],"visibility_receipts":[],"visibility_receipt_observers":{},
        "normalized_changes":[{"op":"entity_create","op_key":"object","data":entity,
            "resolved_refs":{"entity_id":"object"}}],"resolved_refs":{"entity_id":"object"},
        "expected_pre_state_digest":pre,"post_state_digest":post,"previous_event_digest":"genesis"
    });
    state.head_digest = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(realworld::canonical_json(&legacy).unwrap()))
    );
    legacy["event_digest"] = json!(state.head_digest);
    let bytes = legacy.to_string();
    let db = Connection::open(&path).unwrap();
    db.execute(
        "UPDATE open_v1_meta SET value='open-reducer/1' WHERE key='lineage_reducer_version'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE open_v1_projections SET json=?1,state_digest=?2 WHERE id=0",
        [&serde_json::to_string(&state).unwrap(), &post],
    )
    .unwrap();
    db.execute(
        "INSERT INTO open_v1_events VALUES ('1','open-event-1',?1,'genesis',?2)",
        [&state.head_digest, &bytes],
    )
    .unwrap();
    let mut rt = OpenRuntime::open(&path, pack()).unwrap();
    assert_eq!(rt.replay_offline().unwrap(), state);
    let job = rt
        .submit_text(AuthContext::Player, "continue")
        .unwrap()
        .job_id;
    rt.mock_return(&job, &proposal(&job)).unwrap();
    drop(rt);
    let reopened = OpenRuntime::open(&path, pack()).unwrap();
    let events = reopened.events().unwrap();
    assert_eq!(events[1].reducer_version, "open-reducer/2");
    assert_eq!(events[1].expected_pre_state_digest, post);
    assert_eq!(
        reopened.projection().unwrap(),
        reopened.replay_offline().unwrap()
    );
    assert_eq!(
        db.query_row("SELECT json FROM open_v1_events WHERE seq='1'", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        bytes
    );
    assert_pin(
        &path,
        "v1",
        "730d894b11edd852b1fc9ea5a5d4c4691d5f2dee0616fa4baa94e43d2efce4b6",
    );
}
