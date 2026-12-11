use super::*;
use realworld::{CompletionDisposition, RunState};

#[test]
fn deadline_order_agrees_on_exhaustion_retry_and_on_time_progress() {
    for limit in [1, 2] {
        for timer_first in [true, false] {
            let path = std::env::temp_dir().join(format!(
                "realworld-deadline-{}-{limit}-{timer_first}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            let policy = MockExecutionPolicy {
                max_calls_per_job: limit,
                call_timeout_ms: 15,
                run_timeout_ms: 250,
                ..Default::default()
            };
            let (mut host, run, session) = prepare(&path, policy).unwrap();
            let now = |ms| ExecutionClockSample {
                session_id: session.clone(),
                monotonic_ms: ms,
            };
            let auth = AuthContext::Administrator;
            let call = host.next_calls(&auth, &run, now(0)).unwrap().pop().unwrap();
            if timer_first {
                host.advance_deadlines(&auth, &run, now(15)).unwrap();
            }
            let late = host
                .record_completion(&auth, completion(&call), now(15))
                .unwrap();
            assert_eq!(late.disposition, CompletionDisposition::IgnoredLate);
            let snap = host.advance_deadlines(&auth, &run, now(16)).unwrap();
            assert_eq!(snap.in_flight, 0);
            assert_eq!(host.runtime().replay_offline().unwrap().seq, 0);
            if limit == 1 {
                assert_eq!(snap.state, RunState::Stopped);
                assert_eq!(snap.stop_reason, Some(StopReason::TransportExhausted));
            } else {
                let retry = host
                    .next_calls(&auth, &run, now(16))
                    .unwrap()
                    .pop()
                    .unwrap();
                // Re-delivering the old response must not consume the new reservation.
                assert_eq!(
                    host.record_completion(&auth, completion(&call), now(17))
                        .unwrap()
                        .disposition,
                    CompletionDisposition::Duplicate
                );
                assert_eq!(
                    host.record_completion(&auth, completion(&retry), now(18))
                        .unwrap()
                        .disposition,
                    CompletionDisposition::Applied
                );
                assert_eq!(host.runtime().replay_offline().unwrap().seq, 1);
            }
            drop(host);
            fs::remove_dir_all(path).unwrap();
        }
    }
}

#[test]
fn exhaustion_rolls_back_with_failed_stop_and_recovers_through_either_observer() {
    for timer_first in [true, false] {
        let path = std::env::temp_dir().join(format!(
            "realworld-deadline-stop-{}-{timer_first}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let policy = MockExecutionPolicy {
            max_calls_per_job: 1,
            call_timeout_ms: 15,
            run_timeout_ms: 250,
            ..Default::default()
        };
        let (mut host, run, session) = prepare(&path, policy).unwrap();
        let now = |ms| ExecutionClockSample {
            session_id: session.clone(),
            monotonic_ms: ms,
        };
        let auth = AuthContext::Administrator;
        let call = host.next_calls(&auth, &run, now(0)).unwrap().pop().unwrap();
        let before = host.read_run(&auth, &run).unwrap();
        let db = rusqlite::Connection::open(path.join("target.db")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER suspend_stop BEFORE UPDATE OF state ON open_exec_v1_runs
             WHEN NEW.state='stopped' BEGIN SELECT RAISE(ABORT,'test stop write cut'); END;",
        )
        .unwrap();
        let err = if timer_first {
            host.advance_deadlines(&auth, &run, now(15)).unwrap_err()
        } else {
            host.record_completion(&auth, completion(&call), now(15))
                .unwrap_err()
        };
        assert_eq!(err.code(), "STORAGE_ERROR");
        let after_failure = host.read_run(&auth, &run).unwrap();
        db.execute_batch("DROP TRIGGER suspend_stop").unwrap();
        drop(db);

        if !timer_first {
            host.advance_deadlines(&auth, &run, now(16)).unwrap();
        }
        let late = host
            .record_completion(&auth, completion(&call), now(17))
            .unwrap();
        let final_state = host.advance_deadlines(&auth, &run, now(18)).unwrap();
        assert_eq!(
            (
                final_state.state,
                final_state.stop_reason,
                final_state.in_flight
            ),
            (RunState::Stopped, Some(StopReason::TransportExhausted), 0),
            "failed stop must not strand an exhausted run; timer first: {timer_first}"
        );
        assert_eq!(
            after_failure, before,
            "timeout and fence roll back together"
        );
        assert_eq!(late.disposition, CompletionDisposition::IgnoredLate);
        assert_eq!(late.run_state, RunState::Stopped);
        assert_eq!(
            host.record_completion(&auth, completion(&call), now(19))
                .unwrap()
                .disposition,
            CompletionDisposition::Duplicate
        );
        assert_eq!(final_state.issued_calls, 1);
        assert_eq!(final_state.reserved_tokens, before.reserved_tokens);
        assert_eq!(host.runtime().replay_offline().unwrap().seq, 0);
        let evidence = host.evidence_snapshot(&auth, &run).unwrap();
        assert_eq!(evidence["meta"]["paused"], "1");
        assert_eq!(evidence["dispatch"]["state"], "CLOSED");
        assert_eq!(evidence["journal"].as_array().unwrap().len(), 1);
        assert_eq!(evidence["journal"][0]["state"], "cleaned");
        drop(host);
        fs::remove_dir_all(path).unwrap();
    }
}
