//! Exercise just the private Mind stage on real speech receipts. There is no
//! standalone product command or operator-selectable transport in this test.
use super::*;
use crate::provider_fake::{FakeHttpResponse, FakeHttpServer};
use crate::{ApprovalLimits, ProviderLimits};

const ACTOR: &str = "npc-a";
const MODEL: &str = "synthetic-mind";

fn loopback_config(session: &ProductSession, server: &FakeHttpServer) -> PathBuf {
    let profile = ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "mind-loopback".into(),
        endpoint_url: server.url(),
        requested_model: MODEL.into(),
        allowed_model_ids: vec![MODEL.into()],
        credential_env_name: String::new(),
        capabilities: vec!["json".into(), "auth_none_loopback".into()],
        sampling: json!({"temperature": 0}),
        limits: ProviderLimits {
            max_calls: 1,
            max_completion_tokens: 512,
            ..Default::default()
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    };
    let approval = LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: format!("mind-loopback-{}", session.meta.session_id),
        stage: "A3".into(),
        implementation_manifest_digest: "sha256:implementation".into(),
        study_manifest_digest: "sha256:study".into(),
        provider_profile_digest: profile.digest().unwrap(),
        allowed_roles: vec![ResearchRole::ActorIntent, ResearchRole::MindInterpreter],
        allowed_material_digests: vec![session.meta.pack_digest.clone()],
        limits: ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 512,
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "loopback-test-only".into(),
        review_attestation_refs: vec!["loopback-review".into()],
    };
    let path = session.root.join("loopback.json");
    write_json(
        &path,
        &LiveConfigFile {
            profile,
            approval,
            review_catalog: vec!["loopback-review".into()],
            response_model_alias: None,
            prompt_layout: ProductPromptLayout::OrderedRoles,
            bound_session_id: Some(session.meta.session_id.clone()),
        },
    )
    .unwrap();
    path
}

#[test]
fn one_scoped_mind_exchange_without_an_actor_decision() {
    for foreign in [false, true] {
        let (root, mut seed) = tests::test_session("isolated-mind");
        let speech = seed.dispatch("/say The ferry may be late.").unwrap();
        let projection = seed.runtime.projection().unwrap();
        let heard = projection
            .knowledge_receipts
            .values()
            .find(|r| r.observer_id == ACTOR && speech["event_id"] == r.source_event_ref)
            .unwrap();
        let other = projection
            .knowledge_receipts
            .values()
            .find(|r| r.observer_id != ACTOR)
            .unwrap();
        let cite = if foreign { other } else { heard }.receipt_id.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let server = FakeHttpServer::start_with_responder(move |bytes| {
            let body: Value = serde_json::from_slice(bytes).unwrap();
            let mut reply = offline::mind_update(&body, ACTOR).unwrap();
            reply["interpretation"] = json!("The player reported a possible delay.");
            reply["beliefs"] = json!(["The delay is unconfirmed."]);
            reply["reflection"] = json!({
                "schema":"reflection/1", "associations":[], "disclosure":[],
                "basis":{"beliefs":[cite]}
            });
            tx.send(bytes.to_vec()).unwrap();
            FakeHttpResponse::json(json!({
                "id":"loopback-mind", "model":MODEL,
                "choices":[{"finish_reason":"stop",
                    "message":{"role":"assistant", "content":reply.to_string()}}]
            }))
        });
        let config = loopback_config(&seed, &server);
        drop(seed);
        let mut session = ProductSession::open(&root, Some(&config)).unwrap();
        assert_eq!(session.host.reserved_provider_call_count().unwrap(), 0);
        assert_eq!(session.remaining_slots().unwrap(), 1);
        let before = session.runtime.mind_state(ACTOR).unwrap();
        let result = session.run_mind_interpretation_once(ACTOR, 0, 0, None);
        let after = session.runtime.mind_state(ACTOR).unwrap();
        if foreign {
            assert_eq!(result.unwrap_err().code(), "UNAUTHORIZED_SOURCE");
            assert_eq!(after, before);
        } else {
            assert_eq!(result.unwrap()["status"], "committed");
            assert_ne!(after, before);
            let state: Value =
                serde_json::from_str(after.as_ref().unwrap()["content"].as_str().unwrap()).unwrap();
            assert_eq!(
                state["reflection"]["basis"]["beliefs"],
                json!([heard.receipt_id])
            );
        }
        let posted = rx.try_recv().unwrap();
        let saved = root
            .join(EVIDENCE_DIR)
            .join("step-000-npc-a-MindInterpreter.request.json");
        assert_eq!(fs::read(saved).unwrap(), posted);
        let body: Value = serde_json::from_slice(&posted).unwrap();
        let contract: Value = serde_json::from_str(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            contract["exact_json_example"]["reflection"]["schema"],
            "reflection/1"
        );
        assert_eq!(contract["facet_baseline"]["beliefs"], "known_beliefs");
        let (_, task) = offline::ordered_input(&body).unwrap();
        let refs = task["source_receipt_refs"].as_array().unwrap();
        assert!(refs.contains(&json!(heard.receipt_id)));
        for id in refs {
            assert_eq!(
                projection.knowledge_receipts[id.as_str().unwrap()].observer_id,
                ACTOR
            );
        }
        let status = session.status().unwrap();
        assert_eq!(status["attempted_slots"], 0);
        let calls = &status["call_settlement"];
        assert_eq!(calls["reservations"], 1);
        assert_eq!(calls["captured"], 1);
        assert_eq!(calls["protocol_rejected"], u64::from(foreign));
        assert_eq!(calls["outcome_unknown"], 0);
        assert_eq!(calls["unsettled"], false);
        drop(session);
        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["replayed_seq"], status["open_seq"]);
        let cold = ProductSession::open(&root, Some(&config)).unwrap();
        assert_eq!(cold.runtime.mind_state(ACTOR).unwrap(), after);
        assert_eq!(cold.remaining_slots().unwrap(), 0);
        assert_eq!(&cold.status().unwrap()["call_settlement"], calls);
        assert_eq!(server.request_count(), 1);
        drop(cold);
        fs::remove_dir_all(root).unwrap();
    }
}
