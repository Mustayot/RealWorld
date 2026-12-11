#![cfg(feature = "live-model")]

#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use realworld::ResearchRole;
use realworld::provider::{ApprovalLimits, LiveApproval, ProviderLimits, ProviderProfile};
use realworld::provider_fake::{FakeHttpResponse, FakeHttpServer};
use serde_json::{Value, json, to_vec};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn play(world: &Path, config: &Path, commands: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["play", "--session"])
        .arg(world)
        .arg("--config")
        .arg(config)
        .env("REALWORLD_TEST_PROVIDER_KEY", "loopback-test-only")
        .output_with_input(commands.as_bytes())
        .expect("bounded demo process")
}

#[test]
fn product_uses_approved_configured_provider_and_binds_it_to_the_session() {
    configured_provider(false, false, false, false, ChatVariant::Standard);
}

#[test]
fn product_uses_profile_bound_user_message_layout() {
    configured_provider(true, false, false, false, ChatVariant::Standard);
}

#[test]
fn product_uses_native_responses_with_exact_request_binding() {
    configured_provider(false, true, false, false, ChatVariant::Standard);
}

#[test]
fn product_uses_native_anthropic_messages_with_exact_request_binding() {
    configured_provider(false, false, true, false, ChatVariant::Standard);
}

#[test]
fn product_uses_native_gemini_with_exact_request_binding() {
    configured_provider(false, false, false, true, ChatVariant::Standard);
}

#[test]
fn product_supports_credential_free_loopback_and_modern_chat_parameters() {
    configured_provider(false, false, false, false, ChatVariant::ModernLoopback);
}

#[test]
fn product_keeps_chat_extensions_and_accepts_only_the_profile_bound_alias() {
    configured_provider(true, false, false, false, ChatVariant::ProfileBoundAlias);
}

#[test]
fn modeled_player_console_credits_configured_loopback_without_claiming_a_real_model() {
    configured_provider(false, false, false, false, ChatVariant::PlayerProvenance);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChatVariant {
    Standard,
    ModernLoopback,
    ProfileBoundAlias,
    PlayerProvenance,
}

fn configured_provider(
    user_messages: bool,
    responses: bool,
    anthropic: bool,
    gemini: bool,
    chat_variant: ChatVariant,
) {
    configured_provider_with_limits(
        user_messages,
        responses,
        anthropic,
        gemini,
        chat_variant,
        (256, 512),
    );
}

#[test]
fn valid_large_profile_and_approval_limits_respect_the_wire_ceiling() {
    for limits in [
        (32_768, 32_768),
        (32_769, 32_769),
        (256, 32_769),
        (32_769, 256),
    ] {
        configured_provider_with_limits(false, false, false, false, ChatVariant::Standard, limits);
    }
}

fn configured_provider_with_limits(
    user_messages: bool,
    responses: bool,
    anthropic: bool,
    gemini: bool,
    chat_variant: ChatVariant,
    limits: (u64, u64),
) {
    let expected_tokens = limits.0.min(limits.1).min(32_768);
    let modern_local = chat_variant == ChatVariant::ModernLoopback;
    let product_alias =
        (chat_variant == ChatVariant::ProfileBoundAlias).then_some("fixture-returned-label");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "realworld-configured-provider-{}-{nonce}",
        std::process::id()
    ));
    let world = root.join("session");
    realworld::product_demo::init_session(&world).unwrap();
    let session: Value =
        serde_json::from_slice(&fs::read(world.join("session.json")).unwrap()).unwrap();

    let response = if gemini {
        FakeHttpResponse::json(json!({
            "responseId": "configured-provider-response",
            "modelVersion": "custom-demo-model",
            "candidates": [{
                "finishReason": "STOP",
                "content": {"role":"model","parts":[{"text":"{\"kind\":\"idle\"}"}]}
            }],
            "usageMetadata": {
                "promptTokenCount": 100,
                "candidatesTokenCount": 20,
                "totalTokenCount": 120
            }
        }))
    } else if anthropic {
        FakeHttpResponse::json(json!({
            "id": "configured-provider-response",
            "type": "message",
            "role": "assistant",
            "model": "custom-demo-model",
            "stop_reason": "end_turn",
            "content": [{"type":"text","text":"{\"kind\":\"idle\"}"}],
            "usage": {
                "input_tokens": 100,
                "output_tokens": 20,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0
            }
        }))
    } else if responses {
        FakeHttpResponse::json(json!({
            "id": "configured-provider-response",
            "object": "response",
            "model": "custom-demo-model",
            "status": "completed",
            "output": [
                {"type":"reasoning","summary":[]},
                {"type":"message","role":"assistant","status":"completed",
                 "content":[{"type":"output_text","text":"{\"kind\":\"idle\"}"}]}
            ],
            "usage":{"input_tokens":100,"output_tokens":20,
                     "input_tokens_details":{"cached_tokens":10},
                     "output_tokens_details":{"reasoning_tokens":5}}
        }))
    } else {
        FakeHttpResponse::json(json!({
        "id": "configured-provider-response",
        "model": product_alias.unwrap_or("custom-demo-model"),
        "choices": [{"finish_reason":"stop", "message":{"role":"assistant","content":"{\"kind\":\"idle\"}"}}]
        }))
    };
    let server = FakeHttpServer::start(response.clone());
    let alternate = FakeHttpServer::start(response);
    let endpoint = |server: &FakeHttpServer| {
        if gemini {
            server.url().replace(
                "/v1/chat/completions",
                "/v1beta/models/custom-demo-model:generateContent",
            )
        } else {
            server.url()
        }
    };
    let mut profile = ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "independent-loopback".into(),
        endpoint_url: endpoint(&server),
        requested_model: "custom-demo-model".into(),
        allowed_model_ids: vec!["custom-demo-model".into()],
        credential_env_name: "REALWORLD_TEST_PROVIDER_KEY".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: ProviderLimits {
            max_calls: 1,
            max_completion_tokens: limits.0,
            ..Default::default()
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    };
    if user_messages {
        profile.capabilities.push("product_user_messages".into());
    }
    if responses {
        profile
            .capabilities
            .push("protocol_openai_responses".into());
    }
    if anthropic {
        profile
            .capabilities
            .push("protocol_anthropic_messages".into());
    }
    if gemini {
        profile
            .capabilities
            .push("protocol_gemini_generate_content".into());
    }
    if modern_local {
        profile.credential_env_name.clear();
        profile.capabilities.extend([
            "auth_none_loopback".into(),
            "chat_max_completion_tokens".into(),
            "chat_omit_temperature".into(),
        ]);
    }
    if let Some(alias) = product_alias {
        profile.capabilities.extend([
            "product_chat_extensions".into(),
            "product_response_label_alias".into(),
        ]);
        profile.allowed_model_ids.push(alias.into());
    }
    let mut approval = LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: "configured-provider-test".into(),
        stage: "A4".into(),
        implementation_manifest_digest: "sha256:implementation".into(),
        study_manifest_digest: "sha256:study".into(),
        provider_profile_digest: "wrong-digest".into(),
        allowed_roles: vec![ResearchRole::ActorIntent, ResearchRole::MindInterpreter],
        allowed_material_digests: vec![session["pack_digest"].as_str().unwrap().into()],
        limits: ApprovalLimits {
            max_calls: 4,
            max_completion_tokens: limits.1,
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "loopback-test-only".into(),
        review_attestation_refs: vec!["loopback-review".into()],
    };
    let config = root.join("provider.json");
    let write_config = |profile: &ProviderProfile, approval: &LiveApproval, layout: &str| {
        fs::write(
            &config,
            to_vec(&json!({
                "profile": profile,
                "approval": approval,
                "review_catalog": ["loopback-review"],
                "prompt_layout": layout,
                "response_model_alias": product_alias
            }))
            .unwrap(),
        )
        .unwrap();
    };
    let layout = if user_messages {
        "user_messages"
    } else {
        "ordered_roles"
    };
    write_config(&profile, &approval, layout);
    let denied = play(&world, &config, "/wait\n/quit\n");
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("LIVE_AUTH_BLOCKED"));
    assert_eq!(server.request_count(), 0);

    approval.provider_profile_digest = profile.digest().unwrap();
    let other_layout = if user_messages {
        "ordered_roles"
    } else {
        "user_messages"
    };
    write_config(&profile, &approval, other_layout);
    let denied = play(&world, &config, "/wait\n/quit\n");
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("LIVE_AUTH_BLOCKED"));
    assert_eq!(server.request_count(), 0);

    write_config(&profile, &approval, layout);
    let player = chat_variant == ChatVariant::PlayerProvenance;
    let accepted = play(
        &world,
        &config,
        if player {
            "请去阅览室\n/quit\n"
        } else {
            "/wait\n/quit\n"
        },
    );
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    assert!(String::from_utf8_lossy(&accepted.stdout).contains("custom-demo-model"));
    assert_eq!(server.request_count(), 1);
    let cursor: Value =
        serde_json::from_slice(&fs::read(world.join("cursor.json")).unwrap()).unwrap();
    let slots: Value =
        serde_json::from_slice(&fs::read(world.join("product_slots.json")).unwrap()).unwrap();
    assert_eq!(cursor["next_step"], 1);
    let slots = slots["slots"].as_object().unwrap();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots.values().next().unwrap()["state"], "consumed");
    let principal = if player { "player" } else { "npc-a" };
    if player {
        let console = String::from_utf8_lossy(&accepted.stdout);
        assert!(console.contains("已配置的提供方"), "{console}");
        assert!(!console.contains("真实模型理解"));
    }
    let body: Value = serde_json::from_slice(
        &fs::read(world.join(format!(
            "evidence/step-000-{principal}-ActorIntent.request.json"
        )))
        .unwrap(),
    )
    .unwrap();
    if gemini {
        assert!(body.get("model").is_none());
        assert_eq!(body["generationConfig"]["maxOutputTokens"], expected_tokens);
        assert_eq!(body["generationConfig"]["candidateCount"], 1);
        assert!(
            !body["systemInstruction"]["parts"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"].as_array().unwrap().len(), 1);
    } else {
        assert_eq!(body["model"], "custom-demo-model");
    }
    let messages = if gemini {
        &body["contents"]
    } else if anthropic {
        assert_eq!(body["max_tokens"], expected_tokens);
        assert_eq!(body["stream"], false);
        assert!(body.get("temperature").is_none());
        let system = body["system"].as_array().unwrap();
        assert!(!system.is_empty());
        assert!(system.iter().all(|block| block["type"] == "text"));
        &body["messages"]
    } else if responses {
        assert_eq!(body["max_output_tokens"], expected_tokens);
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], false);
        assert!(body.get("messages").is_none());
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("temperature").is_none());
        &body["input"]
    } else if modern_local {
        assert_eq!(body["max_completion_tokens"], expected_tokens);
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("temperature").is_none());
        &body["messages"]
    } else {
        assert_eq!(body["max_tokens"], expected_tokens);
        &body["messages"]
    };
    if user_messages || anthropic || gemini {
        assert!(
            messages
                .as_array()
                .unwrap()
                .iter()
                .all(|message| message["role"] == "user")
        );
    } else {
        assert_eq!(messages[0]["role"], "system");
    }
    if product_alias.is_some() {
        assert_eq!(body["thinking"]["type"], "disabled");
        assert!(
            body["prompt_cache_key"]
                .as_str()
                .unwrap()
                .starts_with("rw1-user-")
        );
    } else {
        assert!(body.get("thinking").is_none());
        assert!(body.get("prompt_cache_key").is_none());
    }
    assert!(
        fs::read_to_string(world.join("trace.jsonl"))
            .unwrap()
            .contains(if player {
                "\"kind\":\"product_player_model_step\""
            } else {
                "\"kind\":\"product_actor_step\""
            })
    );

    profile.endpoint_url = endpoint(&alternate);
    approval.provider_profile_digest = profile.digest().unwrap();
    write_config(&profile, &approval, layout);
    let changed = play(&world, &config, "/resume\n/wait\n/quit\n");
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("LIVE_AUTH_BLOCKED"));
    assert_eq!(alternate.request_count(), 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn model_discovery_is_explicit_metadata_only_and_same_origin() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "realworld-model-discovery-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("profile.json");
    let response = FakeHttpResponse::json(json!({
        "data": [{"id":"model-a"},{"id":"model-b"}]
    }));
    let server = FakeHttpServer::start(response.clone());
    let alternate = FakeHttpServer::start(response);
    let profile = ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "catalog-test".into(),
        endpoint_url: server.url(),
        allowed_model_ids: vec!["model-a".into()],
        requested_model: "model-a".into(),
        credential_env_name: String::new(),
        capabilities: vec!["auth_none_loopback".into()],
        sampling: json!({}),
        limits: ProviderLimits::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    };
    fs::write(&path, to_vec(&profile).unwrap()).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["models", "--profile"])
        .arg(&path)
        .output_bounded()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let page: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(page["models"][1]["id"], "model-b");
    assert_eq!(page["complete"], true);
    assert_eq!(server.request_count(), 1);
    let denied = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["models", "--profile"])
        .arg(&path)
        .arg("--models-url")
        .arg(alternate.url().replace("/chat/completions", "/models"))
        .output_bounded()
        .unwrap();
    assert!(!denied.status.success());
    assert_eq!(alternate.request_count(), 0);
    assert_eq!(server.request_count(), 1);
    fs::remove_dir_all(root).unwrap();
}
