//! Offline regressions at the actual product dispatch, durable store and presentation boundaries.
use super::tests::test_session;
use super::*;

#[test]
fn repeating_explicit_speech_records_distinct_authorized_occurrences_after_reopen() {
    let (root, mut session) = test_session("same-explicit-speech");
    let text = "I still have not verified the registration.";
    let first = session.dispatch(&format!("/say {text}")).unwrap();
    assert_eq!(first["recipients"], json!(["npc-a"]));
    let first_id = first["event_id"].as_str().unwrap().to_owned();
    session.dispatch("/quit").unwrap();
    drop(session);

    let mut session = ProductSession::open(&root, None).unwrap();
    session.dispatch("/resume").unwrap();
    let before = session.status().unwrap();
    let second = session.dispatch(&format!("/say {text}")).unwrap();
    assert_eq!(second["recipients"], first["recipients"]);
    let second_id = second["event_id"].as_str().unwrap().to_owned();
    assert_ne!(first_id, second_id);
    assert_eq!(
        session.status().unwrap()["open_seq"].as_u64().unwrap(),
        before["open_seq"].as_u64().unwrap() + 1
    );
    let view = read_product_actor(&session.runtime, &session.fixture, "npc-a").unwrap();
    let received: Vec<_> = view
        .received_messages
        .iter()
        .filter(|message| message.text == text)
        .map(|message| message.receipt.event_id.as_str())
        .collect();
    assert_eq!(received, [first_id.as_str(), second_id.as_str()]);
    let view = read_product_actor(&session.runtime, &session.fixture, "npc-b").unwrap();
    assert!(
        !view
            .received_messages
            .iter()
            .any(|message| message.text == text)
    );
    assert_eq!(session.host.reserved_provider_call_count().unwrap(), 0);
    session.dispatch("/quit").unwrap();
    drop(session);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeated_typed_commands_survive_reopen_and_do_not_stall_the_queue() {
    let (root, mut session) = test_session("intent-occurrence");
    let mut ids = std::collections::BTreeSet::new();
    let mut time = session.runtime.projection().unwrap().sim_time_ms;
    for duration in [6, 7, 6, 8] {
        let value = session.dispatch(&format!("wait {duration} ms")).unwrap();
        assert_eq!(value["status"], "Accepted");
        time += duration;
        assert_eq!(value["sim_time_ms"], time);
        assert!(ids.insert(value["intent_id"].as_str().unwrap().to_owned()));
    }
    session.dispatch("/quit").unwrap();
    drop(session);
    let mut reopened = ProductSession::open(&root, None).unwrap();
    reopened.dispatch("/resume").unwrap();
    let last = reopened.dispatch("wait 6 ms").unwrap();
    assert!(ids.insert(last["intent_id"].as_str().unwrap().to_owned()));
    assert_eq!(last["sim_time_ms"], time + 6);
    assert_eq!(last["status"], "Accepted");
    reopened.dispatch("/quit").unwrap();
    drop(reopened);
    let replay = replay_session(&root).unwrap();
    assert_eq!(replay["live_posts"], 0);
    assert_eq!(replay, replay_session(&root).unwrap());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn retrying_a_bound_occurrence_returns_the_original_effect_without_advancing() {
    let (root, mut session) = test_session("retry-bound-occurrence");
    let value = session.dispatch("wait 9 ms").unwrap();
    let intent: ActionIntent = serde_json::from_value(json!({
        "intent_id": value["intent_id"],
        "steps": value["intent"]["steps"],
    }))
    .unwrap();
    let before = session.status().unwrap();
    let retry = session
        .player_typed_action("wait 9 ms", "WAIT", intent.clone())
        .unwrap();
    assert_eq!(retry["status"], "IdempotentReplay");
    assert_eq!(retry["intent_id"], value["intent_id"]);
    assert_eq!(retry["execution"], value["execution"]);
    assert_eq!(session.status().unwrap(), before);
    session.dispatch("/quit").unwrap();
    drop(session);
    let mut session = ProductSession::open(&root, None).unwrap();
    session.dispatch("/resume").unwrap();
    let before = session.status().unwrap();
    let retry = session
        .player_typed_action("wait 9 ms", "WAIT", intent)
        .unwrap();
    assert_eq!(retry["status"], "IdempotentReplay");
    assert_eq!(retry["execution"], value["execution"]);
    assert_eq!(session.status().unwrap(), before);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_rolled_back_interactive_command_cannot_block_the_next_one() {
    let (root, mut session) = test_session("interactive-command-rollback");
    let conn = rusqlite::Connection::open(root.join(OPEN_DB)).unwrap();
    conn.execute_batch("CREATE TRIGGER fail_product_write BEFORE INSERT ON open_v1_action_intents BEGIN SELECT RAISE(ABORT,'fixture interruption'); END").unwrap();
    let before = session.runtime.projection().unwrap();
    assert!(session.dispatch("wait 11 ms").is_err());
    assert_eq!(session.runtime.projection().unwrap(), before);
    conn.execute_batch("DROP TRIGGER fail_product_write")
        .unwrap();
    let next = session.dispatch("wait 12 ms").unwrap();
    assert_eq!(next["status"], "Accepted");
    assert_eq!(next["sim_time_ms"], before.sim_time_ms + 12);
    assert_eq!(session.runtime.projection().unwrap().seq, before.seq + 1);
    drop(conn);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn explicit_wait_durations_are_exact_or_clarified_without_mutation() {
    let (root, mut session) = test_session("duration-contract");
    let before = session.status().unwrap();
    for invalid in [
        "wait 0 ms",
        "wait 3601 seconds",
        "wait 2 fortnights",
        "wait 1.75 seconds",
        "wait -5s",
        "wait 2s then 3s",
        "wait 9999999999999999999999999h",
    ] {
        assert_eq!(
            session.dispatch(invalid).unwrap()["player_action"],
            "CLARIFY",
            "{invalid}"
        );
        assert_eq!(session.status().unwrap(), before);
    }
    let mut time = session.runtime.projection().unwrap().sim_time_ms;
    for (command, delta) in [
        ("wait 1 ms", 1),
        ("wait 3600 seconds", 3_600_000),
        ("wait", 30_000),
    ] {
        let result = session.dispatch(command).unwrap();
        time += delta;
        assert_eq!(result["sim_time_ms"], time, "{command}");
        assert_eq!(result["player_action"], "WAIT");
    }
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_interactive_exact_slash_wait_never_runs_a_coarse_round() {
    let (root, mut session) = test_session("native-slash-duration");
    session.interactive_terminal = true;
    let before = session.runtime.projection().unwrap();
    let status = session.status().unwrap();
    for (mistyped, correct) in [("/wait 1ms", "wait 1ms"), ("/wait 2 秒", "wait 2 秒")] {
        let (text, error, response) = session.handle_console_line(mistyped);
        assert!(error.is_none(), "{text}");
        assert!(text.contains(correct) && text.contains("未推进"), "{text}");
        assert!(matches!(response, ResponseWindow::Unchanged));
        assert_eq!(session.runtime.projection().unwrap(), before);
        assert_eq!(session.status().unwrap(), status);
        assert!(!session.cursor.pending_interpretation);
    }
    // Even unrecognized arguments must not silently schedule a full round.
    for mistyped in [
        "/wait 0",
        "/wait -5s",
        "/wait until morning",
        "/wait 到明天",
    ] {
        let (text, error, response) = session.handle_console_line(mistyped);
        assert!(error.is_none(), "{text}");
        assert!(text.contains("未推进") && text.contains("/wait"), "{text}");
        assert!(matches!(response, ResponseWindow::Unchanged));
        assert_eq!(session.runtime.projection().unwrap(), before);
        assert_eq!(session.status().unwrap(), status);
    }
    let timed = session.dispatch("wait 1ms").unwrap();
    assert_eq!(timed["player_action"], "WAIT");
    let current = session.runtime.projection().unwrap();
    assert_eq!(current.seq, before.seq + 1);
    assert_eq!(current.sim_time_ms, before.sim_time_ms + 1);
    assert_eq!(
        session.status().unwrap()["attempted_slots"],
        status["attempted_slots"]
    );
    assert_eq!(session.dispatch("/wait").unwrap()["actors_stepped"], 5);
    session.quit().unwrap();
    drop(session);
    assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();

    let (script_root, mut script) = test_session("piped-slash-duration-retains-round");
    assert!(!script.interactive_terminal);
    assert_eq!(script.dispatch("/wait 1ms").unwrap()["actors_stepped"], 5);
    script.quit().unwrap();
    drop(script);
    fs::remove_dir_all(script_root).unwrap();
}

#[test]
fn mandarin_imperative_wait_preserves_both_worlds_and_conditional_routing() {
    for world in [PRODUCT_WORLD_ID, SNOWBOUND_INN_WORLD_ID] {
        let (root, mut session) = super::tests::test_session_for_world("zh-wait", world);
        let before = session.status().unwrap();
        let start = session.runtime.projection().unwrap().sim_time_ms;
        for (index, command) in ["等待4秒", "等4秒", "休息4秒"].into_iter().enumerate() {
            let outcome = session.dispatch(command).unwrap();
            assert_eq!(outcome["player_action"], "WAIT", "{world}:{command}");
            assert_eq!(outcome["sim_time_ms"], start + 4000 * (index as u64 + 1));
        }
        assert_eq!(
            session.status().unwrap()["attempted_slots"],
            before["attempted_slots"]
        );
        let conditional = session.dispatch("等他回来再去阅览室").unwrap();
        assert_eq!(conditional["player_action"], "MODEL_PROPOSED");
        assert!(
            !conditional["intent"]["conditions"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn modeled_step_gets_credit_only_for_its_committed_action() {
    for (command, matched) in [
        ("请去阅览室", true),
        ("请去档案室", false),
        ("等他回来再去阅览室", false),
        ("先观察天气，然后去阅览室", false),
    ] {
        let (root, mut session) = test_session("intent-correlation");
        let value = session.dispatch(command).unwrap();
        assert_eq!(value["real_model_call"], false);
        let summary = &value["execution_summary"];
        assert_eq!(
            summary["requested_plan_complete"], matched,
            "{command}: {summary}"
        );
        if matched {
            assert_eq!(summary["requested_plan_steps"][0]["status"], "accepted");
            assert_eq!(summary["partial_failure"], false);
            assert_eq!(value["event_id"], summary["completed_steps"][0]["event_id"]);
            assert_eq!(
                replay_session(&root).unwrap()["player_view"]["location_id"],
                "loc-mirror"
            );
        }
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn modeled_command_console_states_the_actual_offline_provenance() {
    let (root, mut session) = test_session("model-provenance");
    assert!(
        !session.banner()["player_input"]
            .as_str()
            .unwrap()
            .contains("由真实模型")
    );
    let output = session.handle_line("请去阅览室");
    assert!(
        output.contains("离线") && !output.contains("真实模型"),
        "{output}"
    );
    assert_eq!(session.status().unwrap()["real_post_count"], 0);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn human_status_reflects_both_heads_and_epochs_across_lifecycle() {
    fn verify(session: &mut ProductSession) {
        let status = session.status().unwrap();
        let rendered = session.handle_line("/status");
        for (key, label) in [
            ("open_seq", "世界序号"),
            ("research_record_seq", "研究序号"),
            ("open_run_epoch", "世界写入代次"),
            ("research_run_epoch", "研究写入代次"),
        ] {
            let value = &status[key];
            let expected = format!(
                "{label} {}",
                value
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| value.to_string())
            );
            assert!(rendered.contains(&expected), "{rendered} lacks {expected}");
        }
    }
    let (root, mut session) = test_session("status-revisions");
    verify(&mut session);
    session.dispatch("/wait").unwrap();
    verify(&mut session);
    session.dispatch("/pause").unwrap();
    verify(&mut session);
    drop(session);
    let mut session = ProductSession::open(&root, None).unwrap();
    verify(&mut session);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn invalid_world_allows_retry_and_preserves_unrelated_files() {
    let (root, session) = test_session("world-validation");
    drop(session);
    let victim = root.join("new-world");
    assert!(init_session_for_world(&victim, "mistyped").is_err());
    assert!(init_session_for_world(&victim, PRODUCT_WORLD_ID).is_ok());
    assert!(replay_session(&victim).is_ok());
    let existing = root.join("existing");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("keep"), b"preserve").unwrap();
    assert_eq!(
        init_session_for_world(&existing, PRODUCT_WORLD_ID)
            .unwrap_err()
            .code(),
        "OUTPUT_NOT_EMPTY"
    );
    assert_eq!(fs::read(existing.join("keep")).unwrap(), b"preserve");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ordinary_phrases_do_not_mutate_from_a_fragment() {
    for world in [PRODUCT_WORLD_ID, SNOWBOUND_INN_WORLD_ID] {
        let (root, mut session) = super::tests::test_session_for_world("whole-attempt", world);
        let initial = session.runtime.projection().unwrap();
        for (step, text) in [
            "我没有打开档案柜",
            "她写下“打开柜子”",
            "要把纸条交给林岑吗？",
            "I was thinking about unlock cabinet, not doing it.",
            "如果她回来才去翼廊",
            "go beyond the second echo",
            "查看还没有名字的影子",
            "我们以前一起值过夜班，我把袖口翻过来接住霜花。",
            "wait until you hear the bells",
            "wait 5 seconds if the bell rings",
            "wait 5s while I read the note",
            "等待5秒钟看他怎么说",
            "go mirror?",
            "I take my usual seat in the noodle shop we used to visit.",
        ]
        .into_iter()
        .enumerate()
        {
            let result = session.dispatch(text).unwrap();
            assert_eq!(result["player_action"], "MODEL_PROPOSED", "{world}:{text}");
            assert!(result["event_id"].is_null(), "{result}");
            let request = read_json::<Value>(
                &root
                    .join(EVIDENCE_DIR)
                    .join(format!("step-{step:03}-player-ActorIntent.request.json")),
            )
            .unwrap();
            let (fields, _) = offline::ordered_input(&request).unwrap();
            assert_eq!(fields["actor_id"], "player");
            assert_eq!(fields["natural_language_input"], text);
            assert_eq!(fields["player_intent"]["original_text"], text);
            assert_eq!(session.runtime.projection().unwrap(), initial);
        }
        drop(session);
        assert_eq!(replay_session(&root).unwrap()["replayed_seq"], initial.seq);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn an_unrelated_typed_step_and_invented_words_are_not_player_choices() {
    for reply in [
        json!({"kind":"act","action":{"kind":"MOVE","destination_id":"loc-mirror"}}),
        json!({"kind":"speak","text":"I agree."}),
        json!({"kind":"speak","text":"I fan the paper dry."}),
        json!({"kind":"act","action":{"kind":"COMMUNICATE","recipient_ids":["npc-a"],"channel":"speech","speech_text":"I agree."}}),
    ] {
        let (root, mut session) = test_session("no-extra-action");
        let before = session.runtime.projection().unwrap();
        consequence_tests::next_player(reply);
        let result = session
            .dispatch("If the seam is intact, I fan the paper dry.")
            .unwrap();
        assert_eq!(
            result["model_failure"]["error"], "UNAUTHORIZED_ACTION_FACT",
            "{result}"
        );
        assert_eq!(session.runtime.projection().unwrap(), before);
        assert_eq!(session.host.reserved_provider_call_count().unwrap(), 1);
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn quoting_or_echoing_the_input_is_not_a_choice_to_speak() {
    let (root, mut session) = test_session("speech-scope");
    let before = session.runtime.projection().unwrap();
    let words = "I did not say “I agree.”";
    for reply in [
        json!({"kind":"speak","text":words}),
        json!({"kind":"speak","text":"I agree."}),
        json!({"kind":"speak","text":"I agree.","player_choice":{"speech":"I agree.","channel":"speech","listeners":["npc-b"]}}),
        json!({"kind":"act","action":{"kind":"COMMUNICATE","recipient_ids":["npc-a"],"channel":"speech","speech_text":words}}),
        json!({"kind":"act","action":{"kind":"COMMUNICATE","recipient_ids":["npc-a"],"channel":"speech","speech_text":words},
           "player_choice":{"speech":words,"channel":"whisper","listeners":["npc-a"]}}),
    ] {
        consequence_tests::next_player(reply);
        let result = session.dispatch(words).unwrap();
        assert_eq!(
            result["model_failure"]["error"], "UNAUTHORIZED_ACTION_FACT",
            "{result}"
        );
        assert_eq!(session.runtime.projection().unwrap(), before);
    }
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_directed_quote_can_precede_the_audience_in_the_sentence() {
    let (root, mut session) = test_session("quoted-whisper");
    consequence_tests::next_player(json!({
        "kind": "act", "action": {"kind":"COMMUNICATE","recipient_ids":["npc-a"],
            "channel":"whisper","speech_text":"Thanks"},
        "player_choice":{"speech":"Thanks","channel":"whisper","listeners":["npc-a"]}
    }));
    let result = session.dispatch("I whisper “Thanks” to her.").unwrap();
    assert_eq!(
        result["authority"]["authority_status"], "accepted",
        "{result}"
    );
    drop(session);
    let replay = replay_session(&root).unwrap();
    let last = replay["player_view"]["recent_actions"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(last["result"]["text"], "Thanks");
    assert_eq!(last["result"]["channel"], "whisper");
    assert_eq!(last["result"]["listener_refs"], json!(["npc-a"]));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_full_typed_hint_cannot_discard_the_players_longer_attempt() {
    let (root, mut session) = test_session("optional-hint");
    let initial = session.runtime.projection().unwrap();
    for (step, count) in [64, 65].into_iter().enumerate() {
        let condition = "如果门还开着才进去";
        let text = format!("{}{condition}", "等1秒，".repeat(count));
        let result = session.dispatch(&text).unwrap();
        assert_eq!(result["player_action"], "MODEL_PROPOSED");
        assert_eq!(result["decision"]["kind"], "idle");
        assert!(result["event_id"].is_null());
        let request = read_json::<Value>(
            &root
                .join(EVIDENCE_DIR)
                .join(format!("step-{step:03}-player-ActorIntent.request.json")),
        )
        .unwrap();
        let (fields, _) = offline::ordered_input(&request).unwrap();
        let plan = &fields["player_intent"];
        assert_eq!(fields["natural_language_input"], text);
        assert_eq!(plan["original_text"], text);
        assert_eq!(plan["steps"].as_array().unwrap().len(), count + 1);
        assert_eq!(plan["steps"][count]["condition"], condition);
        assert_eq!(plan["conditions"], json!([condition]));
        if count == 64 {
            assert_eq!(plan["action_intent"]["steps"].as_array().unwrap().len(), 64);
        } else {
            assert!(plan["action_intent"].is_null());
        }
        assert_eq!(session.runtime.projection().unwrap(), initial);
    }
    drop(session);
    let replay = replay_session(&root).unwrap();
    assert_eq!(replay["replayed_seq"], initial.seq);
    assert_eq!(replay["live_posts"], 0);
    fs::remove_dir_all(root).unwrap();
}
