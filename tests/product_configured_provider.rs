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
    configured_commands("play", world, config, commands)
}

fn configured_commands(verb: &str, world: &Path, config: &Path, commands: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args([verb, "--session"])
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

// The fake endpoint is constructed by the test and bound to loopback. These
// cases exercise the ordinary configured product path and its real permit,
// capture, normalization and authority machinery, not model competence.
fn causal_command(
    session: &mut realworld::product_demo::ProductSession,
    root: &Path,
    input: &str,
) -> Value {
    causal_command_with_console(session, root, input).1
}

fn causal_command_with_console(
    session: &mut realworld::product_demo::ProductSession,
    root: &Path,
    input: &str,
) -> (String, Value) {
    let console = session.handle_line(input);
    let transcript = fs::read_to_string(root.join("transcript.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(transcript.lines().last().unwrap()).unwrap();
    assert_eq!(entry["kind"], "output");
    let evidence = serde_json::from_str(entry["text"].as_str().unwrap()).unwrap();
    (console, evidence)
}

fn causal_loopback_config(root: &Path, server: &FakeHttpServer, max_calls: u64) {
    let session: Value =
        serde_json::from_slice(&fs::read(root.join("session.json")).unwrap()).unwrap();
    let profile = ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "causal-loopback".into(),
        endpoint_url: server.url(),
        requested_model: "custom-demo-model".into(),
        allowed_model_ids: vec!["custom-demo-model".into()],
        credential_env_name: String::new(),
        capabilities: vec!["json".into(), "auth_none_loopback".into()],
        sampling: json!({"temperature": 0}),
        limits: ProviderLimits {
            max_calls,
            max_completion_tokens: 512,
            ..Default::default()
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    };
    let approval = LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: format!(
            "causal-loopback-{}",
            session["session_id"].as_str().unwrap()
        ),
        stage: "A3".into(),
        implementation_manifest_digest: "sha256:implementation".into(),
        study_manifest_digest: "sha256:study".into(),
        provider_profile_digest: profile.digest().unwrap(),
        allowed_roles: vec![ResearchRole::ActorIntent, ResearchRole::MindInterpreter],
        allowed_material_digests: vec![session["pack_digest"].as_str().unwrap().into()],
        limits: ApprovalLimits {
            max_calls,
            max_completion_tokens: 512,
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "loopback-test-only".into(),
        review_attestation_refs: vec!["loopback-review".into()],
    };
    fs::write(
        root.join("provider.json"),
        to_vec(&json!({
            "profile": profile,
            "approval": approval,
            "review_catalog": ["loopback-review"],
            "bound_session_id": session["session_id"],
            "prompt_layout": "ordered_roles"
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn guided_visit_uses_the_same_approval_for_start_and_reopen_without_sending() {
    let set = CausalRoot::new("guided-configured");
    let origin = set.0.join("ferry.json");
    let reference = set.0.join("reference");
    let candidate = set.0.join("candidate");
    let selected = |root: &Path| {
        format!(
            "1\n{}\n{}\n1\n/look\n/quit\n",
            origin.display(),
            root.display()
        )
    };
    let visit = |config: Option<&Path>, input: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_realworld_demo"));
        cmd.arg("visit");
        if let Some(config) = config {
            cmd.arg("--config").arg(config);
        }
        cmd.output_with_input(input.as_bytes()).unwrap()
    };
    let success = |output: Output| {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let blocked = |output: Output| {
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim(),
            "ERROR LIVE_AUTH_BLOCKED"
        );
        assert!(
            !String::from_utf8(output.stdout)
                .unwrap()
                .contains("离线模拟")
        );
    };
    let dossier = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/examples/ferry-roles.json"
    );
    let author = |args: &[&str]| {
        success(
            Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
                .args(args)
                .output_with_input(&[])
                .unwrap(),
        )
    };
    let review: Value = serde_json::from_str(&author(&[
        "source-review",
        "--input",
        dossier,
        "--entry",
        "dawn",
    ]))
    .unwrap();
    fs::write(
        &origin,
        author(&[
            "source-compile",
            "--input",
            dossier,
            "--entry",
            "dawn",
            "--accept",
            review["accept"].as_str().unwrap(),
        ]),
    )
    .unwrap();
    // Get the privately approved material for the exact origin and selected role.
    success(visit(None, &selected(&reference)));
    let server = FakeHttpServer::start(causal_response(&json!({"kind": "idle"})));
    causal_loopback_config(&reference, &server, 3);
    let config = reference.join("provider.json");
    let mut operator: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    let write_config = |value: &Value| fs::write(&config, to_vec(value).unwrap()).unwrap();

    blocked(visit(Some(&config), &selected(&candidate)));
    assert!(
        !candidate.exists(),
        "foreign session binding created a save"
    );
    operator.as_object_mut().unwrap().remove("bound_session_id");
    let approved_material = operator["approval"]["allowed_material_digests"].clone();
    operator["approval"]["allowed_material_digests"] = json!(["sha256:other-material"]);
    write_config(&operator);
    blocked(visit(Some(&config), &selected(&candidate)));
    assert!(!candidate.exists(), "unapproved world created a save");

    operator["approval"]["allowed_material_digests"] = approved_material;
    write_config(&operator);
    let text = success(visit(Some(&config), &selected(&candidate)));
    assert!(text.contains("已配置的提供方：custom-demo-model"), "{text}");
    assert!(!text.contains("离线模拟"), "{text}");
    let ledger = candidate.join("product_slots.json");
    let slots: Value = serde_json::from_slice(&fs::read(&ledger).unwrap()).unwrap();
    assert_eq!(slots["live_binding"], operator["approval"]["approval_id"]);

    let before = fs::read(&ledger).unwrap();
    let reopen = format!("2\n{}\n/look\n/quit\n", candidate.display());
    blocked(visit(None, &reopen));
    blocked(visit(Some(&set.0.join("missing.json")), &reopen));
    assert_eq!(fs::read(&ledger).unwrap(), before);
    let text = success(visit(Some(&config), &reopen));
    assert!(text.contains("已配置的提供方：custom-demo-model"), "{text}");
    let replay = realworld::product_demo::replay_session(&candidate).unwrap();
    assert_eq!(replay["live_posts"], 0);
    assert_eq!(server.request_count(), 0);
}

fn causal_response(decision: &Value) -> FakeHttpResponse {
    FakeHttpResponse::json(json!({
        "id": "causal-loopback-response",
        "model": "custom-demo-model",
        "choices": [{
            "finish_reason": "stop",
            "message": {"role": "assistant", "content": decision.to_string()}
        }]
    }))
}

struct CausalRoot(std::path::PathBuf);

impl CausalRoot {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "realworld-causal-{label}-{}-{nonce}",
            std::process::id()
        ));
        realworld::product_demo::init_session(&root).unwrap();
        Self(root)
    }
}

impl Drop for CausalRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn model_mediated_player_dispositions_preserve_authority_and_replay() {
    use realworld::product_demo::{ProductSession, replay_session};

    let parent = CausalRoot::new("dispositions");
    let mut session = ProductSession::open(&parent.0, None).unwrap();
    let checkpoint = causal_command(&mut session, &parent.0, "/status");
    let cases = [
        (
            "accept",
            "Please tell the archivist: My registration is unconfirmed.",
            json!({"kind": "speak", "text": "My registration is unconfirmed.",
                "player_choice":{"speech":"My registration is unconfirmed.","channel":"speech","listeners":["npc-a"]}}),
            "speak",
            true,
        ),
        (
            "clarify",
            "Perhaps that one should be examined.",
            json!({"kind": "clarify", "text": "Which object do you mean?"}),
            "clarify",
            false,
        ),
        (
            "reject",
            "Please establish my registration without evidence.",
            json!({
                "kind": "open_proposal",
                "open_proposal": {
                    "disposition": "reject",
                    "reasoning_summary": "insufficient visible evidence",
                    "evidence_refs": [],
                    "unknowns": [],
                    "changes": [],
                    "reason_code": "MODEL_UNCERTAIN"
                }
            }),
            "open_proposal",
            false,
        ),
        (
            "idle",
            "I am unsure whether to intervene.",
            json!({"kind": "idle"}),
            "idle",
            false,
        ),
    ];
    for (label, _, _, _, _) in &cases {
        let root = parent.0.join(label);
        let fork = causal_command(
            &mut session,
            &parent.0,
            &format!("/fork {}", root.display()),
        );
        assert_eq!(fork["status"], "forked");
        assert_eq!(
            fork["common_history_open_head_digest"],
            checkpoint["open_head_digest"]
        );
    }
    drop(session);

    for (label, input, decision, kind, accepted) in cases {
        let root = parent.0.join(label);
        let server = FakeHttpServer::start(causal_response(&decision));
        causal_loopback_config(&root, &server, 1);
        let config = root.join("provider.json");
        let mut session = ProductSession::open(&root, Some(&config)).unwrap();
        let before = causal_command(&mut session, &root, "/status");
        let initial_view = causal_command(&mut session, &root, "/look");
        assert_eq!(server.request_count(), 0);
        let result = causal_command(&mut session, &root, input);
        assert_eq!(
            result["player_action"], "MODEL_PROPOSED",
            "{label}: {result}"
        );
        assert_eq!(result["input"], input);
        assert_eq!(result["decision"]["kind"], kind, "{label}: {result}");
        assert_eq!(result["model_decision"], decision);
        assert_eq!(server.request_count(), 1);
        let after = causal_command(&mut session, &root, "/status");
        if accepted {
            assert_eq!(result["authority"]["authority_status"], "accepted");
            assert!(result["event_id"].is_string());
            assert!(after["open_seq"].as_u64().unwrap() > before["open_seq"].as_u64().unwrap());
        } else {
            assert!(result["event_id"].is_null(), "{label}: {result}");
            assert_eq!(after["open_seq"], before["open_seq"], "{label}");
            assert_eq!(after["open_head_digest"], before["open_head_digest"]);
            assert_eq!(result["player_view"], initial_view["view"]);
        }
        if label == "reject" {
            assert_eq!(result["authority"]["authority_status"], "rejected");
        }
        let request =
            fs::read_to_string(root.join("evidence/step-000-player-ActorIntent.request.json"))
                .unwrap();
        assert!(request.contains(input));
        let trace = fs::read_to_string(root.join("trace.jsonl")).unwrap();
        let step = trace
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|row| row["kind"] == "product_player_model_step")
            .unwrap();
        assert!(step["summary"]["capture_receipt_id"].is_string());
        assert!(step["summary"]["derived_receipt_id"].is_string());
        assert_eq!(step["summary"]["authority"], result["authority"]);
        let view = causal_command(&mut session, &root, "/look");
        assert_eq!(
            view["view"]["location_id"],
            initial_view["view"]["location_id"]
        );
        assert_eq!(
            causal_command(&mut session, &root, "/pause")["status"],
            "paused"
        );
        drop(session);

        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["replayed_seq"], after["open_seq"]);
        assert_eq!(replay["player_view"], view["view"]);
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn command_stream_stops_before_later_actors_and_commands_on_transport_failure() {
    use realworld::provider_fake::HttpFault;
    for (verb, count) in [("command-stream", 1), ("play", 3)] {
        let root = CausalRoot::new("command-stop");
        let before = realworld::product_demo::replay_session(&root.0).unwrap();
        let server = FakeHttpServer::start_with_fault(HttpFault::Status(503));
        causal_loopback_config(&root.0, &server, 3);
        let out = configured_commands(
            verb,
            &root.0,
            &root.0.join("provider.json"),
            "/wait\n/say next command marker\n/quit\n",
        );
        assert_eq!(server.request_count(), count, "{verb}: {out:?}");
        let transcript = fs::read_to_string(root.0.join("transcript.jsonl")).unwrap();
        assert_eq!(transcript.contains("next command marker"), verb == "play");
        let replay = realworld::product_demo::replay_session(&root.0).unwrap();
        if verb == "command-stream" {
            assert!(!out.status.success());
            assert_eq!(before, replay);
        }
        assert_eq!(server.request_count(), count, "replay must not send");
    }
}

#[test]
fn command_stream_records_whether_an_action_preceded_failed_mind_repair() {
    for (committed, repair) in [(false, true), (true, true), (true, false), (false, false)] {
        let root = CausalRoot::new("mind-stop");
        let before = realworld::product_demo::replay_session(&root.0).unwrap();
        let server = FakeHttpServer::start_with_responder(move |body| {
            let request: Value = serde_json::from_slice(body).unwrap();
            if causal_section(&request, "current_task")["task"]["schema"]
                == "realworld-demo.mind-update/1"
            {
                return causal_response(&json!({"invalid_fixture_shape": true}));
            }
            causal_response(&if committed {
                json!({"kind": "idle"})
            } else {
                json!({"kind": "clarify", "text": "Which visitor?"})
            })
        });
        causal_loopback_config(&root.0, &server, 8);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_realworld_demo"));
        cmd.args(["command-stream", "--session"])
            .arg(&root.0)
            .arg("--config")
            .arg(root.0.join("provider.json"));
        if repair {
            cmd.args(["--mind-repair", "once"]);
        }
        let out = cmd
            .env("REALWORLD_TEST_PROVIDER_KEY", "loopback-test-only")
            .output_with_input(b"/wait\n/say shouldn't run\n")
            .expect("bounded demo process");
        assert!(!out.status.success(), "{out:?}");
        assert_eq!(
            server.request_count(),
            if repair { 3 } else { 2 },
            "repair must be explicit and separately counted"
        );
        let trace: Vec<Value> = fs::read_to_string(root.0.join("trace.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for kind in ["product_mind_schema_retry", "product_mind_step_error"] {
            let rows: Vec<_> = trace.iter().filter(|r| r["kind"] == kind).collect();
            if !repair && kind == "product_mind_schema_retry" {
                assert!(rows.is_empty());
                continue;
            }
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["world_action_already_committed"], committed);
        }
        let after = realworld::product_demo::replay_session(&root.0).unwrap();
        assert_eq!(
            after["replayed_seq"].as_u64().unwrap(),
            before["replayed_seq"].as_u64().unwrap() + u64::from(committed)
        );
        assert!(
            !fs::read_to_string(root.0.join("transcript.jsonl"))
                .unwrap()
                .contains("shouldn't run")
        );
    }
}

#[test]
fn command_stream_accepts_semantic_clarification_but_stops_on_call_cap() {
    for (input, cap, complete, calls) in [
        (
            "Could you find out what happened?\n/status\n/quit\n",
            1,
            true,
            1,
        ),
        ("/wait\n/status\n/quit\n", 1, false, 1),
        ("/wait\n/status\n/quit\n", 10, true, 10),
    ] {
        let root = CausalRoot::new("command-cap");
        let server = FakeHttpServer::start_with_responder(|body| {
            let request: Value = serde_json::from_slice(body).unwrap();
            if causal_field(&causal_section(&request, "dynamic_state"), "actor_id") == "player" {
                return causal_response(&json!({"kind":"clarify","text":"Which event?"}));
            }
            causal_response(&causal_decision(body))
        });
        causal_loopback_config(&root.0, &server, cap);
        let out = configured_commands(
            "command-stream",
            &root.0,
            &root.0.join("provider.json"),
            input,
        );
        assert_eq!(out.status.success(), complete, "{out:?}");
        assert_eq!(server.request_count(), calls);
        let transcript = fs::read_to_string(root.0.join("transcript.jsonl")).unwrap();
        let inputs: Vec<Value> = transcript
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row["kind"] == "input")
            .collect();
        assert_eq!(inputs.iter().any(|row| row["text"] == "/status"), complete);
        if complete {
            let reopened = configured_commands(
                "command-stream",
                &root.0,
                &root.0.join("provider.json"),
                "/resume\n/status\n/quit\n",
            );
            assert!(reopened.status.success(), "{reopened:?}");
            assert_eq!(server.request_count(), calls);
        }
    }
}

#[test]
fn command_stream_cannot_restart_an_unsettled_mind_send_as_new_work() {
    use realworld::provider_fake::HttpFault;
    let root = CausalRoot::new("mind-disconnect");
    let before = realworld::product_demo::replay_session(&root.0).unwrap();
    let server = FakeHttpServer::start_with_fault_responder(|body| {
        let request: Value = serde_json::from_slice(body).unwrap();
        if causal_section(&request, "current_task")["task"]["schema"]
            == "realworld-demo.mind-update/1"
        {
            return Err(HttpFault::Disconnect);
        }
        Ok(causal_response(&json!({"kind":"idle"})))
    });
    causal_loopback_config(&root.0, &server, 10);
    let config = root.0.join("provider.json");
    let first = configured_commands("command-stream", &root.0, &config, "/wait\n");
    assert!(!first.status.success());
    assert_eq!(server.request_count(), 2);
    let saved = realworld::product_demo::replay_session(&root.0).unwrap();
    assert_eq!(
        saved["replayed_seq"].as_u64().unwrap(),
        before["replayed_seq"].as_u64().unwrap() + 1
    );
    let restarted = configured_commands("command-stream", &root.0, &config, "/resume\n/wait\n");
    assert!(!restarted.status.success(), "{restarted:?}");
    assert!(
        String::from_utf8_lossy(&restarted.stderr).contains("OPEN_BLOCKED"),
        "{restarted:?}"
    );
    assert_eq!(
        server.request_count(),
        2,
        "a fresh process must consult both role ledgers before sending"
    );
    assert_eq!(
        realworld::product_demo::replay_session(&root.0).unwrap(),
        saved
    );
}

const CAUSAL_CHECKED: &str = "RW4_CHECKED";
const CAUSAL_BLOCKED: &str = "RW4_BLOCKED";
const CAUSAL_CORRECTION: &str = "RW4_CORRECTION_UNCONFIRMED";
const CAUSAL_RELAY: &str = "RW4_RELAY_UNCONFIRMED";
const CAUSAL_PRIVATE_DRAFT: &str = "RW4_UNPUBLISHED_CLARIFICATION";

fn causal_section(body: &Value, section: &str) -> Value {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| serde_json::from_str::<Value>(message["content"].as_str()?).ok())
        .find(|value| value["section"] == section)
        .unwrap()
}

fn causal_field<'a>(state: &'a Value, name: &str) -> &'a Value {
    state["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == name)
        .map(|field| &field["value"])
        .unwrap_or(&Value::Null)
}

fn causal_message<'a>(state: &'a Value, speaker: &str, marker: &str) -> Option<&'a Value> {
    causal_field(state, "received_messages")
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| {
            message["speaker_id"] == speaker
                && message["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(marker))
                && message["receipt"]["receipt_id"].is_string()
                && message["receipt"]["event_id"].is_string()
        })
}

// This oracle deliberately uses only the actual scoped request, never the
// test branch name or a copy of the fixture's world state. Its choices are
// synthetic controls for causal wiring, not a semantic quality benchmark.
fn causal_decision(body: &[u8]) -> Value {
    let body: Value = serde_json::from_slice(body).unwrap();
    let state = causal_section(&body, "dynamic_state");
    let task = causal_section(&body, "current_task");
    let actor = causal_field(&state, "actor_id").as_str().unwrap();
    if task["task"]["schema"] == "realworld-demo.mind-update/1" {
        return json!({
            "schema": "realworld-demo.mind-update/1",
            "actor_id": actor,
            "interpretation": "Fixture interpretation of the supplied receipts.",
            "beliefs": ["Use received observations, not unverified assumptions."],
            "relationships": [],
            "current_goal": format!("RW4_PRIVATE_MIND_{actor}"),
            "completed_items": [],
            "unresolved_questions": [],
            "strategy": "Reconsider the latest received observation.",
            "personality": "Cautious",
            "source_receipt_refs": task["task"]["source_receipt_refs"],
        });
    }
    match actor {
        "player" => {
            let input = causal_field(&state, "natural_language_input")
                .as_str()
                .unwrap();
            let mut reply = if input.contains(CAUSAL_CORRECTION) {
                json!({
                    "kind": "act",
                    "action": {
                        "kind": "COMMUNICATE",
                        "recipient_ids": ["npc-a"],
                        "channel": "speech",
                        "speech_text": CAUSAL_CORRECTION
                    }
                })
            } else if input.contains(CAUSAL_CHECKED) {
                json!({"kind": "speak", "text": CAUSAL_CHECKED})
            } else if input.contains(CAUSAL_BLOCKED) {
                json!({"kind": "speak", "text": CAUSAL_BLOCKED})
            } else {
                panic!("unexpected player input")
            };
            // The registered study uses this oracle too, but not the ordinary grammar.
            if causal_field(&state, "ordinary_play")["schema"] == "ordinary/1" {
                let words = reply.get("text").unwrap_or(&reply["action"]["speech_text"]);
                reply["player_choice"] = json!({
                    "speech": words, "channel": "speech", "listeners": ["npc-a"]
                });
            }
            reply
        }
        "npc-a" => {
            let latest = causal_field(&state, "received_messages")
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .filter(|message| {
                    message["speaker_id"] == "player"
                        && message["receipt"]["receipt_id"].is_string()
                        && message["receipt"]["event_id"].is_string()
                })
                .filter_map(|message| message["text"].as_str())
                .find(|text| {
                    [CAUSAL_CHECKED, CAUSAL_BLOCKED, CAUSAL_CORRECTION]
                        .iter()
                        .any(|marker| text.contains(*marker))
                });
            match latest {
                Some(text) if text.contains(CAUSAL_CORRECTION) => {
                    json!({"kind": "speak", "text": CAUSAL_RELAY})
                }
                Some(text) if text.contains(CAUSAL_CHECKED) => {
                    json!({"kind": "speak", "text": "RW4_INITIAL_COOPERATE"})
                }
                Some(_) => {
                    json!({"kind": "clarify", "text": "Which registration remains unchecked?"})
                }
                None => json!({"kind": "idle"}),
            }
        }
        "npc-b" => {
            if causal_message(&state, "npc-a", CAUSAL_RELAY).is_some() {
                json!({"kind": "speak", "text": "RW4_ACKNOWLEDGE_CORRECTION"})
            } else {
                let destination = if causal_field(&state, "current_location") == "loc-mirror" {
                    "loc-commons"
                } else {
                    "loc-mirror"
                };
                json!({"kind": "act", "action": {"kind": "MOVE", "destination_id": destination}})
            }
        }
        "npc-e" => json!({"kind": "clarify", "text": CAUSAL_PRIVATE_DRAFT}),
        _ => json!({"kind": "idle"}),
    }
}

fn causal_request(root: &Path, step: u64, actor: &str) -> Value {
    let path = root.join(format!(
        "evidence/step-{step:03}-{actor}-ActorIntent.request.json"
    ));
    let bytes = fs::read(&path).unwrap_or_else(|error| {
        let files: Vec<_> = fs::read_dir(root.join("evidence"))
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
            .collect();
        panic!(
            "missing capture {}: {error}; available: {files:?}",
            path.display()
        );
    });
    serde_json::from_slice(&bytes).unwrap()
}

fn causal_outcome<'a>(round: &'a Value, actor: &str) -> &'a Value {
    round["actor_outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|outcome| outcome["actor_id"] == actor)
        .unwrap()
}

fn assert_causal_receipt(message: &Value, event_id: &Value) {
    assert_eq!(&message["receipt"]["event_id"], event_id);
    assert!(message["receipt"]["receipt_id"].is_string());
    assert!(message["receipt"]["event_digest"].is_string());
}

#[test]
fn matched_model_loopback_propagates_corrected_receipts_and_changes_decisions() {
    use realworld::product_demo::{ProductSession, replay_session};

    let parent = CausalRoot::new("matched");
    let mut session = ProductSession::open(&parent.0, None).unwrap();
    let checkpoint = causal_command(&mut session, &parent.0, "/status");
    let cases = [
        (
            "help",
            Some("Please convey the registration status: RW4_CHECKED"),
        ),
        (
            "block",
            Some("Please convey the registration status: RW4_BLOCKED"),
        ),
        ("control", None),
    ];
    for (label, _) in cases {
        let root = parent.0.join(label);
        let fork = causal_command(
            &mut session,
            &parent.0,
            &format!("/fork {}", root.display()),
        );
        assert_eq!(fork["status"], "forked");
        assert_eq!(
            fork["common_history_open_head_digest"],
            checkpoint["open_head_digest"]
        );
        assert_eq!(fork["common_history_open_seq"], checkpoint["open_seq"]);
    }
    drop(session);

    for (label, intervention) in cases {
        let root = parent.0.join(label);
        let server =
            FakeHttpServer::start_with_responder(|body| causal_response(&causal_decision(body)));
        causal_loopback_config(&root, &server, 24);
        let config = root.join("provider.json");
        let mut session = ProductSession::open(&root, Some(&config)).unwrap();
        let initial_view = causal_command(&mut session, &root, "/look");
        let mut intervention_event = Value::Null;
        if let Some(input) = intervention {
            let result = causal_command(&mut session, &root, input);
            assert_eq!(result["player_action"], "MODEL_PROPOSED");
            assert_eq!(result["authority"]["authority_status"], "accepted");
            intervention_event = result["event_id"].clone();
            assert!(intervention_event.is_string());
        }
        let before = causal_command(&mut session, &root, "/status");
        let first_step = before["next_step"].as_u64().unwrap();
        let (first_console, first) = causal_command_with_console(&mut session, &root, "/wait");
        let draft = causal_outcome(&first, "npc-e");
        assert_eq!(draft["decision"]["text"], CAUSAL_PRIVATE_DRAFT);
        assert!(draft["authority"].is_null());
        assert!(!first_console.contains(CAUSAL_PRIVATE_DRAFT));
        assert_eq!(
            first_console.contains("RW4_INITIAL_COOPERATE"),
            label == "help"
        );
        assert_eq!(first["actors_stepped"], 5, "{label}: {first}");
        let a = causal_outcome(&first, "npc-a");
        let b = causal_outcome(&first, "npc-b");
        assert_eq!(b["authority"]["authority_status"], "accepted");
        assert_eq!(b["decision"]["action"]["destination_id"], "loc-commons");
        assert!(b["authority"]["event_id"].is_string());
        for actor in ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"] {
            assert_eq!(
                causal_outcome(&first, actor)["mind_update"]["status"],
                "committed",
                "{label}: {actor}"
            );
        }
        let private_rule = "private:npc-e:private-knowledge";
        for (offset, actor) in ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"]
            .iter()
            .enumerate()
        {
            let wire = causal_request(&root, first_step + offset as u64, actor);
            assert_eq!(wire.to_string().contains(private_rule), *actor == "npc-e");
        }
        let first_a = causal_section(&causal_request(&root, first_step, "npc-a"), "dynamic_state");
        let first_b = causal_section(
            &causal_request(&root, first_step + 1, "npc-b"),
            "dynamic_state",
        );
        match label {
            "help" => {
                assert_eq!(a["decision"]["text"], "RW4_INITIAL_COOPERATE");
                assert_eq!(a["authority"]["authority_status"], "accepted");
                assert_causal_receipt(
                    causal_message(&first_a, "player", CAUSAL_CHECKED).unwrap(),
                    &intervention_event,
                );
            }
            "block" => {
                assert_eq!(a["decision"]["kind"], "clarify");
                assert!(a["authority"].is_null());
                assert_causal_receipt(
                    causal_message(&first_a, "player", CAUSAL_BLOCKED).unwrap(),
                    &intervention_event,
                );
            }
            _ => {
                assert_eq!(a["decision"]["kind"], "idle");
                assert!(
                    causal_field(&first_a, "received_messages")
                        .as_array()
                        .unwrap()
                        .is_empty()
                );
            }
        }
        assert!(causal_message(&first_b, "player", CAUSAL_CHECKED).is_none());
        assert!(causal_message(&first_b, "player", CAUSAL_BLOCKED).is_none());

        let mut correction_event = Value::Null;
        if intervention.is_some() {
            let correction_step = causal_command(&mut session, &root, "/status")["next_step"]
                .as_u64()
                .unwrap();
            let correction = causal_command(
                &mut session,
                &root,
                "Please privately inform the archivist: RW4_CORRECTION_UNCONFIRMED",
            );
            assert_eq!(
                correction["player_action"], "MODEL_PROPOSED",
                "{label}: {correction}"
            );
            assert_eq!(
                correction["authority"]["authority_status"], "accepted",
                "{label}: {correction}"
            );
            correction_event = correction["event_id"].clone();
            assert!(correction_event.is_string());
            assert_ne!(correction_event, intervention_event);
            let request = causal_request(&root, correction_step, "player");
            let state = causal_section(&request, "dynamic_state");
            let observed = causal_message(&state, "npc-a", "RW4_INITIAL_COOPERATE");
            if label == "help" {
                assert_causal_receipt(observed.unwrap(), &a["authority"]["event_id"]);
            } else {
                assert!(observed.is_none());
            }
            let player_wire = request.to_string();
            assert!(!player_wire.contains(CAUSAL_PRIVATE_DRAFT));
            assert!(!player_wire.contains("RW4_PRIVATE_MIND_"));
            assert!(!player_wire.contains(private_rule));
        }
        let before_second = causal_command(&mut session, &root, "/status");
        let second_step = before_second["next_step"].as_u64().unwrap();
        // Dispatch accepts a trailing argument. It must not select the raw
        // researcher JSON instead of the scoped player presentation.
        let (second_console, second) =
            causal_command_with_console(&mut session, &root, "/wait with ignored argument");
        assert!(!second_console.contains(CAUSAL_PRIVATE_DRAFT));
        assert_eq!(
            second_console.contains("RW4_ACKNOWLEDGE_CORRECTION"),
            intervention.is_some()
        );
        assert_eq!(second["actors_stepped"], 5, "{label}: {second}");
        for actor in ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"] {
            let outcome = causal_outcome(&second, actor);
            assert_ne!(outcome["decision"]["kind"], "error", "{label}: {outcome}");
            assert_eq!(
                outcome["mind_update"]["status"], "committed",
                "{label}: {outcome}"
            );
        }
        let a = causal_outcome(&second, "npc-a");
        let b = causal_outcome(&second, "npc-b");
        let a_wire = causal_request(&root, second_step, "npc-a");
        let b_wire = causal_request(&root, second_step + 1, "npc-b");
        let a_state = causal_section(&a_wire, "dynamic_state");
        let b_state = causal_section(&b_wire, "dynamic_state");
        assert!(a_wire.to_string().contains("RW4_PRIVATE_MIND_npc-a"));
        assert!(!a_wire.to_string().contains("RW4_PRIVATE_MIND_npc-b"));
        assert!(b_wire.to_string().contains("RW4_PRIVATE_MIND_npc-b"));
        assert!(!b_wire.to_string().contains("RW4_PRIVATE_MIND_npc-a"));
        assert_eq!(b["authority"]["authority_status"], "accepted");
        assert!(b["authority"]["event_id"].is_string());
        if intervention.is_some() {
            assert_causal_receipt(
                causal_message(&a_state, "player", CAUSAL_CORRECTION).unwrap(),
                &correction_event,
            );
            let original = if label == "help" {
                CAUSAL_CHECKED
            } else {
                CAUSAL_BLOCKED
            };
            assert_causal_receipt(
                causal_message(&a_state, "player", original).unwrap(),
                &intervention_event,
            );
            assert_eq!(a["decision"]["text"], CAUSAL_RELAY);
            assert_eq!(a["authority"]["authority_status"], "accepted");
            assert_causal_receipt(
                causal_message(&b_state, "npc-a", CAUSAL_RELAY).unwrap(),
                &a["authority"]["event_id"],
            );
            assert!(causal_message(&b_state, "player", CAUSAL_CORRECTION).is_none());
            assert_eq!(b["decision"]["text"], "RW4_ACKNOWLEDGE_CORRECTION");
        } else {
            assert!(causal_message(&b_state, "npc-a", CAUSAL_RELAY).is_none());
            assert_eq!(b["decision"]["action"]["destination_id"], "loc-mirror");
        }
        let view = causal_command(&mut session, &root, "/look");
        assert!(!view.to_string().contains("RW4_PRIVATE_MIND_"));
        assert_eq!(
            view["view"]["location_id"],
            initial_view["view"]["location_id"]
        );
        let after = causal_command(&mut session, &root, "/status");
        assert!(after["open_seq"].as_u64().unwrap() > before_second["open_seq"].as_u64().unwrap());
        let calls = server.request_count();
        assert_eq!(calls, if intervention.is_some() { 22 } else { 20 });
        assert_eq!(
            causal_command(&mut session, &root, "/pause")["status"],
            "paused"
        );
        drop(session);
        let mut reopened = ProductSession::open(&root, Some(&config)).unwrap();
        assert_eq!(
            causal_command(&mut reopened, &root, "/wait")["error"],
            "WRITER_NOT_ACTIVE"
        );
        let paused = causal_command(&mut reopened, &root, "/status");
        assert_eq!(paused["open_seq"], after["open_seq"]);
        assert_eq!(paused["next_step"], after["next_step"]);
        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["replayed_seq"], after["open_seq"]);
        assert_eq!(replay["player_view"], view["view"]);
        assert_eq!(server.request_count(), calls);
    }
}

#[test]
fn model_mediated_player_cannot_admit_foreign_private_source() {
    use realworld::product_demo::ProductSession;

    let root = CausalRoot::new("unauthorized-source");
    let source = "private:npc-e:private-knowledge";
    let decision = json!({
        "kind": "open_proposal",
        "open_proposal": {
            "disposition": "propose",
            "reasoning_summary": "An unsupported private assertion.",
            "evidence_refs": [source],
            "unknowns": [],
            "changes": [{
                "op": "fact_assert",
                "op_key": "unauthorized-claim",
                "source_refs": [source],
                "subject_ref": "player",
                "predicate": "registration_status",
                "object": {"kind": "text", "value": "unverified"},
                "qualifiers": {}
            }]
        }
    });
    let server = FakeHttpServer::start(causal_response(&decision));
    causal_loopback_config(&root.0, &server, 1);
    let config = root.0.join("provider.json");
    let mut session = ProductSession::open(&root.0, Some(&config)).unwrap();
    let before = causal_command(&mut session, &root.0, "/status");
    let view = causal_command(&mut session, &root.0, "/look");
    let result = causal_command(
        &mut session,
        &root.0,
        "Please establish the registration using someone else's private evidence.",
    );
    assert_eq!(
        result["model_failure"]["error"], "UNAUTHORIZED_SOURCE",
        "{result}"
    );
    assert_eq!(result["player_view"], view["view"]);
    assert_eq!(server.request_count(), 1);
    let after = causal_command(&mut session, &root.0, "/status");
    assert_eq!(after["open_seq"], before["open_seq"]);
    assert_eq!(after["open_head_digest"], before["open_head_digest"]);
    assert!(
        !causal_request(&root.0, 0, "player")
            .to_string()
            .contains(source)
    );
}

#[path = "support/matched_study_checks.rs"]
mod matched_study_checks;

#[test]
fn ordinary_player_wire_examples_keep_proposal_fields_nested() {
    use realworld::product_demo::{ProductSession, replay_session};

    let proposed = json!({
        "disposition": "clarify",
        "reasoning_summary": "One visible choice is missing.",
        "evidence_refs": [],
        "unknowns": [],
        "changes": [],
        "safe_question": "Which visible choice is intended?"
    });
    let good = json!({"kind": "open_proposal", "open_proposal": proposed.clone()});
    let mut missing = good.clone();
    missing.as_object_mut().unwrap().remove("kind");
    let mut extra = good.clone();
    for key in ["changes", "disposition", "evidence_refs"] {
        extra[key] = proposed[key].clone();
    }
    let mut both = extra.clone();
    both.as_object_mut().unwrap().remove("kind");
    for (decision, should_accept) in [
        (good, true),
        (missing, false),
        (extra, false),
        (both, false),
    ] {
        let fixture = CausalRoot::new("offline-root-shape");
        let server = FakeHttpServer::start(causal_response(&decision));
        causal_loopback_config(&fixture.0, &server, 1);
        let config = fixture.0.join("provider.json");
        let mut session = ProductSession::open(&fixture.0, Some(&config)).unwrap();
        let before = causal_command(&mut session, &fixture.0, "/status");
        let outcome = causal_command(
            &mut session,
            &fixture.0,
            "Perhaps that one should be examined.",
        );
        let after = causal_command(&mut session, &fixture.0, "/status");
        assert_eq!(server.request_count(), 1);

        let request: Value = serde_json::from_slice(
            &fs::read(
                fixture
                    .0
                    .join("evidence/step-000-player-ActorIntent.request.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let role_contract: Value =
            serde_json::from_str(request["messages"][0]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            role_contract["response_shape"]["required_root"],
            json!(["kind"])
        );
        assert_eq!(
            role_contract["response_shape"]["nested_only"],
            json!([
                "disposition",
                "reasoning_summary",
                "evidence_refs",
                "unknowns",
                "changes",
                "safe_question",
                "reason_code"
            ])
        );
        let example = &role_contract["response_shape"]["syntax_example"];
        assert_eq!(example["kind"], "open_proposal");
        assert_eq!(example["open_proposal"], proposed);
        assert_eq!(example["open_proposal"]["disposition"], "clarify");
        assert!(example.get("disposition").is_none());
        assert!(
            request.get("response_format").is_none(),
            "no gateway mode is presumed"
        );

        assert_eq!(after["http_response_count"], 1);
        assert_eq!(after["open_seq"], before["open_seq"]);
        assert_eq!(after["open_head_digest"], before["open_head_digest"]);
        if should_accept {
            assert_eq!(outcome["decision"]["kind"], "open_proposal");
            assert_eq!(after["call_settlement"]["protocol_rejected"], 0);
        } else {
            assert_eq!(outcome["model_failure"]["error"], "INVALID_SCHEMA");
            assert_eq!(after["call_settlement"]["protocol_rejected"], 1);
        }
        assert_eq!(after["call_settlement"]["unsettled"], false);
        drop(session);
        assert_eq!(replay_session(&fixture.0).unwrap()["live_posts"], 0);
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn actor_json_object_binds_profile_and_keeps_choice_in_one_root() {
    use realworld::product_demo::{ProductSession, replay_session};

    let speech = json!({
        "kind": "speak", "text": "My registration is unconfirmed.",
        "player_choice": {
            "speech": "My registration is unconfirmed.", "channel": "speech", "listeners": ["npc-a"]
        }
    });
    let proposal = json!({
        "kind": "open_proposal",
        "open_proposal": {
            "disposition": "clarify", "reasoning_summary": "Missing choice.",
            "evidence_refs": [], "unknowns": [], "changes": [], "safe_question": "Which?"
        }
    });
    let split = format!(
        r#"{proposal},"player_choice":{}}}"#,
        speech["player_choice"]
    );
    let misplaced = json!({
        "kind":"open_proposal", "player_choice":speech["player_choice"],
        "open_proposal":{
            "disposition":"propose", "reasoning_summary":"Words alone.",
            "evidence_refs":[], "unknowns":[], "changes":[]
        }
    });
    for (content, accepted) in [
        (speech.to_string(), true),
        (split, false),
        (misplaced.to_string(), false),
    ] {
        let fixture = CausalRoot::new("single-root");
        let server = FakeHttpServer::start(FakeHttpResponse::json(json!({
            "id": "causal-loopback-response", "model": "custom-demo-model",
            "choices": [{"finish_reason":"stop","message":{"role":"assistant","content":content}}]
        })));
        causal_loopback_config(&fixture.0, &server, 1);
        let config = fixture.0.join("provider.json");
        let mut operator: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        let mut profile: ProviderProfile =
            serde_json::from_value(operator["profile"].clone()).unwrap();
        profile.capabilities.push("product_user_messages".into());
        profile
            .capabilities
            .push("product_actor_json_object".into());
        operator["profile"] = json!(profile);
        operator["prompt_layout"] = json!("user_messages");
        fs::write(&config, to_vec(&operator).unwrap()).unwrap();
        assert!(ProductSession::open(&fixture.0, Some(&config)).is_err());
        assert_eq!(server.request_count(), 0);
        operator["approval"]["provider_profile_digest"] = json!(profile.digest().unwrap());
        fs::write(&config, to_vec(&operator).unwrap()).unwrap();

        let mut session = ProductSession::open(&fixture.0, Some(&config)).unwrap();
        let before = causal_command(&mut session, &fixture.0, "/status");
        let outcome = causal_command(
            &mut session,
            &fixture.0,
            "Please tell the archivist: My registration is unconfirmed.",
        );
        let after = causal_command(&mut session, &fixture.0, "/status");
        assert_eq!(server.request_count(), 1);
        let request: Value = serde_json::from_slice(
            &fs::read(
                fixture
                    .0
                    .join("evidence/step-000-player-ActorIntent.request.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let messages = request["messages"].as_array().unwrap();
        assert!(messages.iter().all(|m| m["role"] == "user"));
        let contract: Value =
            serde_json::from_str(messages[0]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            contract["response_shape"]["choice_siblings"],
            json!(["kind", "open_proposal", "player_choice"])
        );
        let spoken = &contract["response_shape"]["spoken_example"];
        assert_eq!(spoken["kind"], "speak");
        assert_eq!(spoken["text"], spoken["player_choice"]["speech"]);
        assert_eq!(spoken["player_choice"]["channel"], "speech");
        assert!(spoken.get("open_proposal").is_none());
        assert!(
            contract["judgment"]
                .as_str()
                .unwrap()
                .contains("at least one supported change")
        );
        assert_eq!(request["response_format"], json!({"type":"json_object"}));
        assert_eq!(after["call_settlement"]["unsettled"], false);
        if accepted {
            assert_eq!(outcome["model_decision"], speech);
            assert_eq!(outcome["authority"]["authority_status"], "accepted");
            assert_ne!(after["open_head_digest"], before["open_head_digest"]);
        } else {
            assert_eq!(outcome["model_failure"]["error"], "INVALID_SCHEMA");
            assert_eq!(after["call_settlement"]["protocol_rejected"], 1);
            assert_eq!(after["open_seq"], before["open_seq"]);
            assert_eq!(after["open_head_digest"], before["open_head_digest"]);
        }
        drop(session);
        assert_eq!(replay_session(&fixture.0).unwrap()["live_posts"], 0);
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn captured_player_choice_violation_is_not_an_uncertain_send() {
    use realworld::product_demo::{ProductSession, replay_session};
    use realworld::provider_fake::HttpFault;

    let original = "I let the counter-sign slip into the keeper\u{2019}s hand.";
    let changed = original.replace('\u{2019}', "'");
    let proposal = json!({
        "kind":"open_proposal",
        "open_proposal":{
            "disposition":"propose",
            "reasoning_summary": format!("{changed}: custody changes."),
            "evidence_refs":["context-receipt"],
            "unknowns":[],
            "changes":[{
                "op":"fact_assert", "op_key":"handoff", "source_refs":["context-receipt"],
                "subject_ref":"counter-sign", "predicate":"ownership_transferred",
                "object":{"kind":"ref","value":"npc-a"},
                "qualifiers":{"previous":"context-fact","cause":"custody changes."}
            }]
        },
        "player_choice":{"attempt":changed,"consequences":["handoff"]}
    });
    for captured in [true, false] {
        let fixture = CausalRoot::new("ordinary-choice-settlement");
        let server = if captured {
            FakeHttpServer::start(causal_response(&proposal))
        } else {
            FakeHttpServer::start_with_fault(HttpFault::Disconnect)
        };
        causal_loopback_config(&fixture.0, &server, 2);
        let config = fixture.0.join("provider.json");
        let mut session = ProductSession::open(&fixture.0, Some(&config)).unwrap();
        let before_view = replay_session(&fixture.0).unwrap();
        let before = causal_command(&mut session, &fixture.0, "/status");
        let outcome = causal_command(&mut session, &fixture.0, original);
        let after = causal_command(&mut session, &fixture.0, "/status");
        assert!(outcome["model_failure"].is_object());
        assert_eq!(server.request_count(), 1);
        assert_eq!(after["open_seq"], before["open_seq"]);
        assert_eq!(after["open_head_digest"], before["open_head_digest"]);
        assert_eq!(after["call_settlement"]["reservations"], 1);
        assert_eq!(after["call_settlement"]["captured"], u8::from(captured));
        assert_eq!(
            after["call_settlement"]["protocol_rejected"],
            u8::from(captured)
        );
        assert_eq!(after["call_settlement"]["unsettled"], !captured);
        if captured {
            assert_eq!(
                outcome["model_failure"]["error"],
                "UNAUTHORIZED_ACTION_FACT"
            );
            assert_eq!(after["call_settlement"]["outcome_unknown"], 0);
        } else {
            assert_eq!(outcome["model_failure"]["failure_class"], "outcome_unknown");
        }
        drop(session);
        assert_eq!(replay_session(&fixture.0).unwrap(), before_view);
        let mut session = ProductSession::open(&fixture.0, Some(&config)).unwrap();
        let cold = causal_command(&mut session, &fixture.0, "/status");
        if captured {
            assert_eq!(cold["call_settlement"], after["call_settlement"]);
        } else {
            assert_eq!(cold["call_settlement"]["outcome_unknown"], 1);
            assert_eq!(cold["call_settlement"]["unsettled"], true);
            assert_eq!(cold["call_settlement"]["captured"], 0);
            assert_eq!(cold["call_settlement"]["protocol_rejected"], 0);
        }
        assert_eq!(server.request_count(), 1);
    }
}

fn author(args: &[&str]) -> Vec<u8> {
    let out = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

fn early_countersign(parent: &CausalRoot) -> std::path::PathBuf {
    let authored = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/examples/source-review.json"
    );
    let review: Value = serde_json::from_slice(&author(&[
        "source-review",
        "--input",
        authored,
        "--entry",
        "early",
    ]))
    .unwrap();
    let origin = parent.0.join("compiled.json");
    fs::write(
        &origin,
        author(&[
            "source-compile",
            "--input",
            authored,
            "--entry",
            "early",
            "--accept",
            review["accept"].as_str().unwrap(),
        ]),
    )
    .unwrap();
    origin
}

fn checked_player_audit(root: &Path) -> (Value, Value) {
    let raw = fs::read(root.join("evidence/step-000-player-ActorIntent.response.json")).unwrap();
    let body: Value = serde_json::from_slice(&raw).unwrap();
    let content = body["choices"][0]["message"]["content"].as_str().unwrap();
    let db = rusqlite::Connection::open_with_flags(
        root.join("research.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let audit: String = db
        .query_row(
            "SELECT json FROM open_research_v2_audit WHERE audit_id GLOB 'model-decision:*'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let audit: Value = serde_json::from_str(&audit).unwrap();
    use sha2::{Digest, Sha256};
    let sha = |bytes: &[u8]| format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)));
    assert_eq!(audit["original_raw_body_sha"], sha(&raw));
    assert_eq!(audit["original_content_sha"], sha(content.as_bytes()));
    assert_eq!(audit["raw_content_unchanged"], true);
    assert_eq!(
        audit["mapping_result"]["host_derivation"]["prefix"],
        "bound_player_input"
    );
    let normalized = &audit["mapping_result"]["open_proposal"];
    assert_eq!(
        audit["normalized_output"]["text"],
        format!(
            "open_proposal:{}",
            sha(&realworld::canonical_json(normalized).unwrap())
        )
    );
    assert_eq!(
        audit["normalized_sha"],
        sha(&realworld::canonical_json(&audit["normalized_output"]).unwrap())
    );
    (audit, serde_json::from_str(content).unwrap())
}

#[test]
fn versioned_player_cause_binds_exact_choice_before_host_audit_prefix() {
    use realworld::product_demo::{ProductSession, replay_session};

    let parent = CausalRoot::new("player-cause-v2");
    let origin = early_countersign(&parent);

    const ATTEMPT: &str = "I let the blue countersign slide into Ina\u{2019}s hand.";
    const CAUSE: &str = "The apprentice gives up custody.";
    for (arm, opt_in, allowed) in [
        ("body", true, true),
        ("legacy", false, false),
        ("tampered", true, false),
        ("missing-cause", true, false),
        ("divergent-cause", true, false),
        ("effect-order", true, false),
        ("unseen-source", true, false),
    ] {
        let root = parent.0.join(arm);
        author(&[
            "init",
            "--session",
            root.to_str().unwrap(),
            "--reviewed-world",
            origin.to_str().unwrap(),
        ]);
        let server = FakeHttpServer::start_with_responder(move |body| {
            let wire: Value = serde_json::from_slice(body).unwrap();
            let state = causal_section(&wire, "dynamic_state");
            let player = causal_field(&state, "player_intent");
            assert_eq!(player["original_text"], ATTEMPT);
            let factual = causal_field(&state, "ordinary_play")["facts"].clone();
            let row = factual
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["subject_ref"] == "blue" && r["predicate"] == "ownership_transferred")
                .unwrap();
            let mut change = json!({
                "op":"fact_assert", "op_key":"handoff", "source_refs":[row["receipt_id"]],
                "subject_ref":"blue", "predicate":"ownership_transferred",
                "object":{"kind":"ref","value":"ina"},
                "qualifiers":{"previous":row["fact_id"],"cause":CAUSE}
            });
            let mut keys = vec![json!("handoff")];
            if arm == "missing-cause" {
                change["qualifiers"]
                    .as_object_mut()
                    .unwrap()
                    .remove("cause");
            }
            if arm == "unseen-source" {
                change["source_refs"] = json!(["not-a-receipt"]);
            }
            let mut changes = vec![change.clone()];
            if arm == "divergent-cause" || arm == "effect-order" {
                change["op_key"] = json!("second");
                if arm == "divergent-cause" {
                    change["qualifiers"]["cause"] = json!("A different cause.");
                }
                changes.push(change);
                keys.push(json!("second"));
                if arm == "effect-order" {
                    keys.reverse();
                }
            }
            let attempt = if arm == "tampered" {
                ATTEMPT.replace('\u{2019}', "'")
            } else {
                ATTEMPT.into()
            };
            causal_response(&json!({
                "kind":"open_proposal",
                "open_proposal":{
                    "disposition":"propose","reasoning_summary":CAUSE,
                    "evidence_refs":[row["receipt_id"]], "unknowns":[], "changes":changes
                },
                "player_choice":{"attempt":attempt,"consequences":keys}
            }))
        });
        causal_loopback_config(&root, &server, 2);
        let config = root.join("provider.json");
        let mut op: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        let mut profile: ProviderProfile = serde_json::from_value(op["profile"].clone()).unwrap();
        if opt_in {
            profile
                .capabilities
                .push("product_player_cause_only_v2".into());
        }
        op["approval"]["provider_profile_digest"] = json!(profile.digest().unwrap());
        op["profile"] = json!(profile);
        fs::write(&config, to_vec(&op).unwrap()).unwrap();
        let mut play = ProductSession::open(&root, Some(&config)).unwrap();
        let before = causal_command(&mut play, &root, "/status");
        let out = causal_command(&mut play, &root, ATTEMPT);
        let after = causal_command(&mut play, &root, "/status");
        let request: Value = serde_json::from_slice(
            &fs::read(root.join("evidence/step-000-player-ActorIntent.request.json")).unwrap(),
        )
        .unwrap();
        let contract: Value =
            serde_json::from_str(request["messages"][0]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            contract["player_choice_contract"] == "product-player-choice-v2/2",
            opt_in
        );
        assert_eq!(after["call_settlement"]["reservations"], 1);
        assert_eq!(after["call_settlement"]["captured"], 1);
        assert_eq!(server.request_count(), 1);
        if allowed {
            let (audit, _) = checked_player_audit(&root);
            assert_eq!(audit["decoder_version"], "product-player-choice-v2/2");
            assert_eq!(out["authority"]["authority_status"], "accepted", "{out}");
            assert_eq!(
                out["decision"]["proposal"]["reasoning_summary"],
                format!("{ATTEMPT}: {CAUSE}")
            );
            assert_eq!(
                out["model_decision"]["open_proposal"]["reasoning_summary"],
                CAUSE
            );
            assert_eq!(
                after["open_seq"].as_u64().unwrap(),
                before["open_seq"].as_u64().unwrap() + 1
            );
        } else {
            assert!(out["event_id"].is_null(), "{arm}: {out}");
            assert_eq!(
                after["open_head_digest"], before["open_head_digest"],
                "{arm}"
            );
            if arm != "unseen-source" {
                assert_eq!(
                    out["model_failure"]["error"], "UNAUTHORIZED_ACTION_FACT",
                    "{arm}: {out}"
                );
                assert_eq!(after["call_settlement"]["protocol_rejected"], 1, "{arm}");
                assert_eq!(after["call_settlement"]["unsettled"], false, "{arm}");
            }
        }
        drop(play);
        let expected = replay_session(&root).unwrap();
        assert_eq!(expected["live_posts"], 0);
        let mut reopened = ProductSession::open(&root, Some(&config)).unwrap();
        let cold = causal_command(&mut reopened, &root, "/status");
        assert_eq!(cold["open_head_digest"], after["open_head_digest"]);
        assert_eq!(replay_session(&root).unwrap(), expected);
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn bound_player_action_uses_a_single_provider_cause_and_rejects_substitution() {
    use realworld::product_demo::{ProductSession, replay_session};

    const ATTEMPT: &str = "I let the blue countersign slide into Ina\u{2019}s hand.";
    const HOLD: &str = "I keep the blue countersign in my pocket.";
    const CAUSE: &str = "The apprentice releases the blue countersign to Ina.";
    let parent = CausalRoot::new("player-reference-v3");
    let origin = early_countersign(&parent);
    let mut prior = Value::Null;
    for arm in [
        "accepted",
        "foreign",
        "changed",
        "stale",
        "extra",
        "cause",
        "blank",
        "wrong-receipt",
        "wrong-fact",
        "wrong-key",
        "different-item",
        "hidden-attempt",
        "pack-local",
        "pack-qualified",
        "pack-foreign",
        "pack-not-supplied",
        "altered-words",
        "old-contract",
        "held",
    ] {
        let root = parent.0.join(arm);
        author(&[
            "init",
            "--session",
            root.to_str().unwrap(),
            "--reviewed-world",
            origin.to_str().unwrap(),
        ]);
        let input = if matches!(arm, "changed" | "held") {
            HOLD
        } else {
            ATTEMPT
        };
        let token = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
        let seen = token.clone();
        let previous = prior.clone();
        let server = FakeHttpServer::start_with_responder(move |body| {
            let wire: Value = serde_json::from_slice(body).unwrap();
            let state = causal_section(&wire, "dynamic_state");
            let plan = causal_field(&state, "player_intent");
            assert_eq!(plan["original_text"], input);
            let mut last = seen.lock().unwrap();
            let current = plan["attempt_ref"].clone();
            let contract: Value =
                serde_json::from_str(wire["messages"][0]["content"].as_str().unwrap()).unwrap();
            assert_eq!(
                contract["player_choice_contract"] == "product-player-choice-v2/3",
                arm != "old-contract"
            );
            assert_eq!(current.is_string(), arm != "old-contract");
            let reference = match arm {
                "changed" | "foreign" => previous.clone(),
                "stale" if last.is_null() => {
                    *last = current;
                    return causal_response(&json!({"kind":"idle"}));
                }
                "stale" => last.clone(),
                "held" => return causal_response(&json!({"kind":"idle"})),
                _ => current.clone(),
            };
            *last = current;
            let row = causal_field(&state, "ordinary_play")["facts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["subject_ref"] == "blue" && r["predicate"] == "ownership_transferred")
                .unwrap();
            let mut change = json!({
                "op":"fact_assert","op_key":"handoff","source_refs":[row["receipt_id"]],
                "subject_ref":"blue","predicate":"ownership_transferred",
                "object":{"kind":"ref","value":"ina"},"qualifiers":{"previous":row["fact_id"]}
            });
            match arm {
                "cause" => change["qualifiers"]["cause"] = json!("an unrelated judgment"),
                "different-item" => change["subject_ref"] = json!("green"),
                "hidden-attempt" => change["attempt"] = json!(HOLD),
                "wrong-fact" => change["qualifiers"]["previous"] = json!("a-different-fact"),
                "wrong-receipt" => change["source_refs"] = json!(["an-unseen-receipt"]),
                _ => {}
            }
            let mut evidence = vec![row["receipt_id"].clone()];
            if arm.starts_with("pack-") {
                let stable: Value =
                    serde_json::from_str(wire["messages"][1]["content"].as_str().unwrap()).unwrap();
                let rule = stable[1]["sources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["local_id"] == "reviewed:law:old-charter:effective-ms:0")
                    .unwrap();
                let citation = match arm {
                    "pack-local" => rule["proposal_citation_id"].clone(),
                    "pack-qualified" => rule["qualified_id"].clone(),
                    "pack-foreign" => json!(format!(
                        "other-world/other-branch/{}",
                        rule["local_id"].as_str().unwrap()
                    )),
                    _ => json!("reviewed:law:new-charter:effective-ms:2000"),
                };
                evidence.push(citation);
                change["source_refs"] = json!(evidence);
            }
            let mut changes = vec![change];
            let mut choice = json!({"attempt_ref":reference,"consequences":["handoff"]});
            if arm == "extra" {
                changes.push(json!({"op":"fact_assert","op_key":"sibling","source_refs":[row["receipt_id"]],
                    "subject_ref":"blue","predicate":"color","object":{"kind":"text","value":"red"},"qualifiers":{}}));
                choice["consequences"] = json!(["handoff", "sibling"]);
            }
            if arm == "wrong-key" {
                choice["consequences"] = json!(["another"]);
            }
            if arm == "altered-words" {
                choice["attempt"] = json!(HOLD);
            }
            let cause = if arm == "blank" { "   " } else { CAUSE };
            causal_response(&json!({"kind":"open_proposal","player_choice":choice,
                "open_proposal":{"disposition":"propose","reasoning_summary":cause,
                "evidence_refs":evidence,"unknowns":[],"changes":changes}}))
        });
        causal_loopback_config(&root, &server, 3);
        let config = root.join("provider.json");
        let mut op: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        let mut profile: ProviderProfile = serde_json::from_value(op["profile"].clone()).unwrap();
        if arm == "accepted" {
            let mut incompatible = profile.clone();
            incompatible.capabilities.extend([
                "product_player_cause_only_v2".into(),
                "product_player_bound_action_v3".into(),
            ]);
            assert_eq!(
                incompatible.validate().unwrap_err().code(),
                "INVALID_SCHEMA"
            );
        }
        if arm != "old-contract" {
            profile
                .capabilities
                .push("product_player_bound_action_v3".into());
        }
        op["approval"]["provider_profile_digest"] = json!(profile.digest().unwrap());
        op["profile"] = json!(profile);
        fs::write(&config, to_vec(&op).unwrap()).unwrap();
        let mut play = ProductSession::open(&root, Some(&config)).unwrap();
        let before = causal_command(&mut play, &root, "/status");
        if arm == "stale" {
            causal_command(&mut play, &root, input);
            let first = token.lock().unwrap().clone();
            assert!(first.is_string());
        }
        let out = causal_command(&mut play, &root, input);
        let after = causal_command(&mut play, &root, "/status");
        let sends = if arm == "stale" { 2 } else { 1 };
        assert_eq!(server.request_count(), sends);
        assert_eq!(after["call_settlement"]["reservations"], sends);
        assert_eq!(after["call_settlement"]["captured"], sends);
        assert_eq!(after["call_settlement"]["unsettled"], false, "{arm}");
        let request: Value = serde_json::from_slice(
            &fs::read(root.join("evidence/step-000-player-ActorIntent.request.json")).unwrap(),
        )
        .unwrap();
        let stable: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        let mut checked = 0;
        for source in stable[1]["sources"].as_array().unwrap() {
            if source["kind"] != "pack_rule" || arm == "old-contract" {
                assert!(source.get("proposal_citation_id").is_none());
                continue;
            }
            let id = source["local_id"].as_str().unwrap();
            assert_eq!(source["proposal_citation_id"], id);
            assert_eq!(
                source["qualified_id"],
                format!(
                    "{}/{}/{}",
                    source["world_id"].as_str().unwrap(),
                    source["branch_origin"].as_str().unwrap(),
                    id
                )
            );
            assert_ne!(source["qualified_id"], source["proposal_citation_id"]);
            checked += 1;
        }
        if arm != "old-contract" {
            assert!(checked >= 2);
        }
        if matches!(arm, "accepted" | "pack-local") {
            assert_eq!(out["authority"]["authority_status"], "accepted", "{out}");
            prior = token.lock().unwrap().clone();
            assert!(prior.is_string());
            assert_eq!(out["intent"]["original_text"], ATTEMPT);
            assert_eq!(
                out["decision"]["proposal"]["reasoning_summary"],
                format!("{ATTEMPT}: {CAUSE}")
            );
            assert_eq!(
                out["decision"]["proposal"]["changes"][0]["qualifiers"]["cause"],
                CAUSE
            );
            assert_eq!(
                after["open_seq"].as_u64().unwrap(),
                before["open_seq"].as_u64().unwrap() + 1
            );
            let (audit, original) = checked_player_audit(&root);
            assert_eq!(audit["decoder_version"], "product-player-choice-v2/3");
            assert_eq!(
                audit["mapping_result"]["player_choice"]["attempt_ref"],
                prior
            );

            assert!(
                original["open_proposal"]["changes"][0]["qualifiers"]
                    .get("cause")
                    .is_none()
            );
            assert_eq!(original["open_proposal"]["reasoning_summary"], CAUSE);
        } else {
            assert_eq!(
                after["open_head_digest"], before["open_head_digest"],
                "{arm}: {out}"
            );
            if arm.starts_with("pack-") {
                assert_eq!(
                    out["model_failure"]["error"], "UNAUTHORIZED_SOURCE",
                    "{arm}: {out}"
                );
                assert_eq!(after["call_settlement"]["protocol_rejected"], 0);
                assert_eq!(after["call_settlement"]["outcome_unknown"], 0);
                assert_eq!(after["call_settlement"]["reconciliation_required"], false);
            } else if arm == "held" {
                assert_eq!(out["decision"]["kind"], "idle");
            } else {
                assert_eq!(
                    after["call_settlement"]["protocol_rejected"], 1,
                    "{arm}: {out}"
                );
            }
        }
        drop(play);
        let expected = replay_session(&root).unwrap();
        assert_eq!(expected["live_posts"], 0);
        let mut reopened = ProductSession::open(&root, Some(&config)).unwrap();
        let cold = causal_command(&mut reopened, &root, "/status");
        assert_eq!(cold["open_head_digest"], after["open_head_digest"]);
        assert_eq!(replay_session(&root).unwrap(), expected);
        assert_eq!(server.request_count(), sends);
    }
}

#[test]
fn independent_actor_contract_does_not_advertise_player_choice() {
    use realworld::product_demo::{ProductSession, replay_session};

    let speech = json!({"kind":"speak","text":"Can you pass the gauge?"});
    let by_null = json!({"kind":"speak","text":"Can you pass the gauge?","player_choice":null});
    let by_choice = json!({"kind":"speak","text":"Can you pass the gauge?",
        "player_choice":{"speech":"Can you pass the gauge?","listeners":["player"],"channel":"speech"}});
    let proposal_null = json!({"kind":"open_proposal", "open_proposal":{
        "disposition":"clarify","reasoning_summary":"The destination is uncertain.",
        "evidence_refs":[],"unknowns":[],"changes":[],"safe_question":"Which location?"
    },"player_choice":null});
    let mut proposal_choice = proposal_null.clone();
    proposal_choice["player_choice"] =
        json!({"attempt":"An invented player decision.","consequences":[]});
    for (decision, valid) in [
        (speech, true),
        (json!({"kind":"idle"}), true),
        (by_null, false),
        (by_choice, false),
        (proposal_null, false),
        (proposal_choice, false),
        (json!({"kind":"idle","text":"I do nothing."}), false),
    ] {
        let spoken = valid && decision["kind"] == "speak";
        let root = CausalRoot::new("independent-wire");
        let server = FakeHttpServer::start_with_responder(move |body| {
            let request: Value = serde_json::from_slice(body).unwrap();
            if causal_section(&request, "current_task")["task"]["schema"]
                == "realworld-demo.mind-update/1"
            {
                return causal_response(&causal_decision(body));
            }
            causal_response(&decision)
        });
        causal_loopback_config(&root.0, &server, 4);
        let mut session =
            ProductSession::open(&root.0, Some(&root.0.join("provider.json"))).unwrap();
        let before = causal_command(&mut session, &root.0, "/status");
        assert_eq!(server.request_count(), 0);
        let _ = causal_command(&mut session, &root.0, "/step");
        let request = causal_request(&root.0, 0, "npc-a");
        let contract: Value = serde_json::from_str(
            request["messages"][0]["content"]
                .as_str()
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        let shape = &contract["response_shape"];
        assert!(shape.get("choice_siblings").is_none());
        assert!(shape.get("choice_rule").is_none());
        assert!(
            shape.get("aside_example").is_none(),
            "not a group-speech opportunity"
        );
        assert!(contract.get("player_choice").is_none());
        assert_eq!(
            shape["spoken_example"],
            json!({"kind":"speak","text":"I can wait."})
        );
        assert_eq!(shape["idle_example"], json!({"kind":"idle"}));
        assert!(shape["custody_example"].get("player_choice").is_none());
        assert!(shape["rule"].as_str().unwrap().contains("not even null"));

        let after = causal_command(&mut session, &root.0, "/status");
        assert_eq!(server.request_count(), if valid { 2 } else { 1 });
        if valid {
            assert!(after["open_seq"].as_u64().unwrap() > before["open_seq"].as_u64().unwrap());
        } else {
            assert_eq!(after["open_seq"], before["open_seq"]);
            assert_eq!(after["open_head_digest"], before["open_head_digest"]);
        }
        assert_eq!(
            after["call_settlement"]["protocol_rejected"],
            u64::from(!valid)
        );
        assert_eq!(after["call_settlement"]["unsettled"], false);
        assert_eq!(after["call_settlement"]["outcome_unknown"], 0);
        drop(session);
        let replay = replay_session(&root.0).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["replayed_seq"], after["open_seq"]);
        if spoken {
            assert!(
                replay["player_view"]["received_messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| {
                        row["speaker_id"] == "npc-a"
                            && row["text"] == "Can you pass the gauge?"
                            && row["receipt"]["receipt_id"].is_string()
                    })
            );
        }
        let mut cold = ProductSession::open(&root.0, Some(&root.0.join("provider.json"))).unwrap();
        let check = causal_command(&mut cold, &root.0, "/status");
        assert_eq!(check["open_seq"], after["open_seq"]);
        assert_eq!(check["open_head_digest"], after["open_head_digest"]);
        assert_eq!(check["call_settlement"], after["call_settlement"]);
        assert_eq!(server.request_count(), if valid { 2 } else { 1 });
    }
}
