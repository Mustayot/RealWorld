#![cfg(feature = "live-model")]

use realworld::provider::{
    ApprovalLimits, CancellationToken, LiveApproval, ModelRequest, ProviderInvocationContext,
    ProviderLimits, ProviderPermit, ProviderProfile, ResponseCaptureSink, TransportResponseCapture,
};
use realworld::provider_fake::{FakeHttpResponse, FakeHttpServer, HttpFault};
use realworld::provider_http::HttpModelTransport;
use realworld::{
    ModelTransport, ProviderSendReservation, ResearchHost, ResearchRole, ResearchWorldPack,
    WorldPackSnapshot, WorldRule,
};
use serde_json::json;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

struct RecordingCaptureSink {
    captures: Vec<TransportResponseCapture>,
    classifications: Vec<String>,
    cancel_on_capture: Option<CancellationToken>,
}

impl RecordingCaptureSink {
    fn new() -> Self {
        Self {
            captures: Vec::new(),
            classifications: Vec::new(),
            cancel_on_capture: None,
        }
    }
}

impl ResponseCaptureSink for RecordingCaptureSink {
    fn capture_response_body(
        &mut self,
        capture: &TransportResponseCapture,
    ) -> realworld::Result<()> {
        self.captures.push(capture.clone());
        if let Some(cancel) = &self.cancel_on_capture {
            cancel.cancel();
        }
        Ok(())
    }

    fn classify_response(
        &mut self,
        _capture: &TransportResponseCapture,
        classification: &'static str,
    ) -> realworld::Result<()> {
        self.classifications.push(classification.into());
        Ok(())
    }
}

const MATERIAL_DIGEST: &str =
    "sha256:5555555555555555555555555555555555555555555555555555555555555555";

fn profile(endpoint: String) -> ProviderProfile {
    ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "loopback-fake".into(),
        endpoint_url: endpoint,
        allowed_model_ids: vec!["fake-model".into()],
        requested_model: "fake-model".into(),
        credential_env_name: "WP4AB_FAKE_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: ProviderLimits {
            max_completion_tokens: 4096,
            ..Default::default()
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    }
}

fn approval(profile: &ProviderProfile) -> LiveApproval {
    LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: "approval-1".into(),
        stage: "A3".into(),
        implementation_manifest_digest:
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        study_manifest_digest:
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        provider_profile_digest: profile.digest().expect("profile digest"),
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![MATERIAL_DIGEST.into()],
        limits: ApprovalLimits {
            max_completion_tokens: 8192,
            ..Default::default()
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "approval-evidence".into(),
        review_attestation_refs: vec!["6sol-review".into()],
    }
}

fn request() -> ModelRequest {
    ModelRequest::new(
        "request-1",
        "job-1",
        ResearchRole::ActorIntent,
        "fake-model",
        br#"{"model":"fake-model","messages":[{"role":"system","content":"policy"},{"role":"user","content":"context"}],"stream":false}"#.to_vec(),
    )
    .expect("request")
}

fn approved_capture_request() -> ModelRequest {
    ModelRequest::new(
        "c1r4-request-1",
        "c1r4-job-1",
        ResearchRole::ActorIntent,
        "fixture:request-label",
        br#"{"model":"fixture:request-label","messages":[{"role":"system","content":"Return one ModelDecisionWireV2 JSON object."},{"role":"user","content":"visible actor context"}],"stream":false,"temperature":0,"max_tokens":8192}"#.to_vec(),
    )
    .expect("approved request")
}

fn approved_capture_profile(endpoint: String) -> ProviderProfile {
    ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "loopback-capture-fixture".into(),
        endpoint_url: endpoint,
        allowed_model_ids: vec![
            "fixture:request-label".into(),
            "fixture-returned-label".into(),
        ],
        requested_model: "fixture:request-label".into(),
        credential_env_name: "C1R4_SYNTHETIC_CREDENTIAL".into(),
        capabilities: vec![
            "json".into(),
            "chat_completions".into(),
            "research_response_label_alias".into(),
        ],
        sampling: json!({"temperature": 0}),
        limits: ProviderLimits {
            max_completion_tokens: 8192,
            ..Default::default()
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    }
}

#[test]
fn c1r4_approved_reqwest_faults_keep_http_capture_distinct_from_unknown() {
    let cases = [
        (HttpFault::Status(401), "PROVIDER_AUTH_OR_MODEL", true),
        (HttpFault::InvalidJson, "INVALID_PROVIDER_RESPONSE", true),
        (HttpFault::Disconnect, "PROVIDER_TRANSPORT", false),
    ];
    for (fault, expected_code, expect_capture) in cases {
        let server = FakeHttpServer::start_with_fault(fault);
        let profile = approved_capture_profile(server.url());
        let request = approved_capture_request();
        let permit = ProviderPermit::authorize_for_call(
            &profile,
            &approval(&profile),
            &["6sol-review"],
            1,
            ResearchRole::ActorIntent,
            MATERIAL_DIGEST,
            &request.job_id,
            &request.request_digest,
        )
        .expect("approved permit");
        let context =
            ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
                .expect("context");
        let reservation = reservation_for(&request);
        let mut sink = RecordingCaptureSink::new();
        let error = HttpModelTransport::new_with_approved_research_label_variant(
            profile,
            "synthetic-c1r4-credential".into(),
            "fixture-returned-label",
        )
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
            &mut sink,
        )
        .expect_err("fault must fail closed");
        assert_eq!(error.code(), expected_code);
        assert_eq!(sink.captures.len() == 1, expect_capture);
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn research_response_label_requires_exact_profile_and_route_approval() {
    let cases = [
        (
            true,
            "fixture-returned-label",
            "fixture-returned-label",
            true,
        ),
        (true, "unapproved-label", "fixture-returned-label", false),
        (true, "fixture-returned-label", "unapproved-label", false),
        (
            false,
            "fixture-returned-label",
            "fixture-returned-label",
            false,
        ),
    ];
    for (profile_allows_alias, explicit_alias, reported, accepted) in cases {
        let server = FakeHttpServer::start(FakeHttpResponse::json(json!({
            "id": "response-1", "model": reported, "choices": [{
                "message": {"role": "assistant", "content": r#"{"kind":"idle"}"#},
                "finish_reason": "stop",
            }],
        })));
        let mut profile = approved_capture_profile(server.url());
        if !profile_allows_alias {
            profile
                .capabilities
                .retain(|cap| cap != "research_response_label_alias");
        }
        let request = approved_capture_request();
        let permit = ProviderPermit::authorize_for_call(
            &profile,
            &approval(&profile),
            &["6sol-review"],
            1,
            ResearchRole::ActorIntent,
            MATERIAL_DIGEST,
            &request.job_id,
            &request.request_digest,
        )
        .expect("approved permit");
        let context =
            ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
                .expect("context");
        let reservation = reservation_for(&request);
        let transport = HttpModelTransport::new_with_approved_research_label_variant(
            profile,
            "synthetic-capture-credential".into(),
            explicit_alias,
        );
        let result = transport.invoke(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
        );
        if accepted {
            assert_eq!(
                result
                    .expect("approved exact configured alias")
                    .reported_model,
                reported
            );
            assert_eq!(
                transport.last_diagnostics().unwrap().model_identity_status,
                "LABEL_VARIANT_UNVERIFIED"
            );
        } else {
            assert_eq!(
                result.expect_err("unexpected alias").code(),
                "MODEL_ID_MISMATCH"
            );
        }
        assert_eq!(server.request_count(), 1);
    }
}

#[test]
fn cancellation_before_start_and_after_capture_preserves_the_boundary() {
    let server = FakeHttpServer::start(FakeHttpResponse::json(json!({
        "id":"response-1","model":"fake-model","choices":[{
            "message":{"role":"assistant","content":"{}"},"finish_reason":"stop"
        }]
    })));
    let profile = profile(server.url());
    let request = request();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .unwrap();
    let context =
        ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST).unwrap();
    let transport = HttpModelTransport::new(profile);
    for cancel_before_start in [true, false] {
        let reservation = reservation_for(&request);
        let cancel = CancellationToken::new();
        let mut sink = RecordingCaptureSink::new();
        if cancel_before_start {
            cancel.cancel();
        } else {
            sink.cancel_on_capture = Some(cancel.clone());
        }
        let error = transport
            .invoke_with_response_capture(
                &permit,
                &request,
                &context,
                &reservation,
                &cancel,
                &mut sink,
            )
            .unwrap_err();
        assert_eq!(error.code(), "CANCELLED");
        assert_eq!(sink.captures.len(), usize::from(!cancel_before_start));
        assert_eq!(server.request_count(), usize::from(!cancel_before_start));
        if !cancel_before_start {
            assert_eq!(sink.classifications, ["CANCELLED"]);
        }
    }
}

#[test]
fn cancelled_live_transport_closes_stalled_body_without_accepting_or_resending() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let cancel = CancellationToken::new();
    let peer_cancel = cancel.clone();
    let request = request();
    let body_len = request.body.len();
    let peer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "POST did not reach loopback");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut received = Vec::new();
        let mut buf = [0; 1024];
        loop {
            let count = stream.read(&mut buf).unwrap();
            assert!(count > 0, "POST closed before the request was read");
            received.extend_from_slice(&buf[..count]);
            if let Some(split) = received.windows(4).position(|w| w == b"\r\n\r\n")
                && received.len() >= split + 4 + body_len
            {
                break;
            }
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n{")
            .unwrap();
        peer_cancel.cancel();
        match stream.read(&mut buf) {
            Ok(0) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            result => panic!("cancelled exchange left its connection open: {result:?}"),
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
    let profile = profile(endpoint);
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .unwrap();
    let context =
        ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST).unwrap();
    let reservation = reservation_for(&request);
    let transport = HttpModelTransport::new(profile);
    let mut sink = RecordingCaptureSink::new();
    let error = transport
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &cancel,
            &mut sink,
        )
        .unwrap_err();
    assert_eq!(error.code(), "CANCELLED");
    assert!(sink.captures.is_empty());
    assert!(sink.classifications.is_empty());
    let error = transport
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
            &mut sink,
        )
        .unwrap_err();
    assert_eq!(error.code(), "PROVIDER_CALL_NOT_AVAILABLE");
    peer.join().unwrap();
}

#[test]
fn local_fake_http_uses_a_real_socket_and_returns_one_response() {
    let content = r#"{"version":"r1.research/2.0","job_id":"job-1","kind":"idle","text":"no change","requested_listener_ids":[]}"#;
    let server = FakeHttpServer::start(FakeHttpResponse::json(
        json!({"id":"resp-1","model":"fake-model","choices":[{"message":{"role":"assistant","content":content},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":2}}),
    ));
    let profile = profile(server.url());
    let request = request();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("trusted invocation context");
    let reservation = reservation_for(&request);
    let transport = HttpModelTransport::new(profile);
    let result = transport
        .invoke(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
        )
        .expect("provider result");
    assert_eq!(result.provider_request_id, "resp-1");
    assert_eq!(server.request_count(), 1);
    assert_eq!(result.usage.input_total, Some(1));
}

#[test]
fn missing_approval_is_blocked_before_any_socket_or_credential_access() {
    let server = FakeHttpServer::start(FakeHttpResponse::json(json!({"ok":true})));
    let profile = profile(server.url());
    let error = ProviderPermit::authorize(&profile, &approval(&profile), &[], 1)
        .expect_err("missing review catalog");
    assert_eq!(error.code(), "A3_A4_REQUIRED");
    assert_eq!(server.request_count(), 0);
}

#[test]
fn protocol_faults_are_errors_and_never_role_outcomes() {
    let server = FakeHttpServer::start_with_fault(HttpFault::DuplicateJsonKey);
    let profile = profile(server.url());
    let request = request();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("trusted invocation context");
    let reservation = reservation_for(&request);
    let error = HttpModelTransport::new(profile)
        .invoke(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
        )
        .expect_err("duplicate keys");
    assert_eq!(error.code(), "INVALID_PROVIDER_RESPONSE");
}

#[test]
fn malformed_outer_response_is_captured_before_provider_result_exists() {
    let server = FakeHttpServer::start_with_fault(HttpFault::InvalidJson);
    let profile = profile(server.url());
    let request = request();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("trusted invocation context");
    let reservation = reservation_for(&request);
    let mut sink = RecordingCaptureSink::new();
    let error = HttpModelTransport::new(profile)
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
            &mut sink,
        )
        .expect_err("invalid outer JSON");
    assert_eq!(error.code(), "INVALID_PROVIDER_RESPONSE");
    assert_eq!(sink.captures.len(), 1);
    assert_eq!(sink.captures[0].raw_body, b"not-json");
    assert_eq!(sink.captures[0].http_status, 200);
    assert_eq!(sink.classifications, vec!["INVALID_PROVIDER_RESPONSE"]);
}

#[test]
fn non_200_response_is_captured_before_retry_classification() {
    let server = FakeHttpServer::start_with_fault(HttpFault::Status(503));
    let profile = profile(server.url());
    let request = request();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("trusted invocation context");
    let reservation = reservation_for(&request);
    let mut sink = RecordingCaptureSink::new();
    let error = HttpModelTransport::new(profile)
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
            &mut sink,
        )
        .expect_err("non-200 response");
    assert_eq!(error.code(), "PROVIDER_RETRYABLE");
    assert_eq!(sink.captures.len(), 1);
    assert_eq!(sink.captures[0].http_status, 503);
    assert_eq!(sink.captures[0].raw_body, br#"{"error":"fault"}"#);
    assert_eq!(sink.classifications, vec!["PROVIDER_RETRYABLE"]);
}

#[test]
fn pre_body_disconnect_does_not_fabricate_a_response_capture() {
    let server = FakeHttpServer::start_with_fault(HttpFault::Disconnect);
    let profile = profile(server.url());
    let request = request();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("trusted invocation context");
    let reservation = reservation_for(&request);
    let mut sink = RecordingCaptureSink::new();
    let error = HttpModelTransport::new(profile)
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
            &mut sink,
        )
        .expect_err("disconnect before body");
    assert_eq!(error.code(), "PROVIDER_TRANSPORT");
    assert!(sink.captures.is_empty());
    assert!(sink.classifications.is_empty());
}

#[test]
fn malformed_outer_response_is_durable_in_research_sqlite_before_parse() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "g1-transport-capture-sqlite-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("test root");
    let db_path = root.join("research.sqlite");
    let pack = WorldPackSnapshot::new(
        "transport-capture-world",
        "1",
        vec![WorldRule::public("transport-capture-rule", "synthetic")],
    )
    .expect("pack");
    let mut host = ResearchHost::create(
        &db_path,
        ResearchWorldPack::from_pack(
            pack,
            ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
            ["room-a", "room-b", "room-c"],
        ),
        "transport-capture-branch",
        "transport-capture-session",
    )
    .expect("host");
    let pending = host
        .prepare_call_for_actor(ResearchRole::ActorIntent, "job-1", "npc-a")
        .expect("pending");
    let request = request();
    let reservation = host
        .reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)
        .expect("provider reservation");
    let server = FakeHttpServer::start_with_fault(HttpFault::InvalidJson);
    let profile = profile(server.url());
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("trusted invocation context");
    let error = HttpModelTransport::new(profile)
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
            &mut host,
        )
        .expect_err("invalid outer JSON");
    assert_eq!(error.code(), "INVALID_PROVIDER_RESPONSE");
    host.close().expect("close host");

    let conn = rusqlite::Connection::open(&db_path).expect("research db");
    let (state, raw, content, provider_request): (String, Vec<u8>, Option<Vec<u8>>, Vec<u8>) = conn
        .query_row(
            "SELECT state,raw_body,content_body,provider_request_bytes FROM open_research_v2_calls WHERE call_id=?1",
            [&pending.call_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("captured call");
    assert_eq!(state, "response_captured");
    assert_eq!(raw, b"not-json");
    assert!(content.is_none());
    assert!(!provider_request.is_empty());
    let audit: String = conn
        .query_row(
            "SELECT json FROM open_research_v2_audit WHERE audit_id LIKE 'provider-capture:%'",
            [],
            |row| row.get(0),
        )
        .expect("capture audit");
    let audit: serde_json::Value = serde_json::from_str(&audit).expect("capture JSON");
    assert_eq!(audit["capture_stage"], "before_provider_parse");
    assert_eq!(audit["classification"], "INVALID_PROVIDER_RESPONSE");

    if let Ok(destination) = std::env::var("G1_MALFORMED_HTTP_DB") {
        fs::copy(&db_path, destination).expect("copy malformed HTTP evidence");
    }
}

#[test]
fn valid_outer_http_invalid_v2_is_durable_with_distinct_raw_and_content() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "g1-invalid-v2-http-sqlite-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("test root");
    let db_path = root.join("research.sqlite");
    let pack = WorldPackSnapshot::new(
        "invalid-v2-http-world",
        "1",
        vec![WorldRule::public("invalid-v2-http-rule", "synthetic")],
    )
    .expect("pack");
    let mut host = ResearchHost::create(
        &db_path,
        ResearchWorldPack::from_pack(
            pack,
            ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
            ["room-a", "room-b", "room-c"],
        ),
        "invalid-v2-http-branch",
        "invalid-v2-http-session",
    )
    .expect("host");
    let pending = host
        .prepare_call_for_actor(ResearchRole::ActorIntent, "job-1", "npc-a")
        .expect("pending");
    let request = request();
    let reservation = host
        .reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)
        .expect("provider reservation");
    let invalid_content = r#"{"kind":"idle","unexpected":"reject"}"#;
    let server = FakeHttpServer::start(FakeHttpResponse::json(json!({
        "id": "invalid-v2-response",
        "model": "fake-model",
        "choices": [{
            "message": {"role": "assistant", "content": invalid_content},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1}
    })));
    let profile = profile(server.url());
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval(&profile),
        &["6sol-review"],
        1,
        ResearchRole::ActorIntent,
        MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .expect("permit");
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), MATERIAL_DIGEST)
        .expect("trusted invocation context");
    let result = HttpModelTransport::new(profile)
        .invoke_with_response_capture(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
            &mut host,
        )
        .expect("valid outer envelope");
    host.capture_provider_response(&pending.call_id, &pending.request_digest, &result)
        .expect("capture provider result");
    host.record_protocol_invalid_response(
        &pending.call_id,
        &pending.request_digest,
        &result,
        "INVALID_SCHEMA",
    )
    .expect("protocol-invalid receipt");
    host.close().expect("close host");

    let conn = rusqlite::Connection::open(&db_path).expect("research db");
    let (state, raw, content): (String, Vec<u8>, Vec<u8>) = conn
        .query_row(
            "SELECT state,raw_body,content_body FROM open_research_v2_calls WHERE call_id=?1",
            [&pending.call_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("invalid V2 call");
    assert_eq!(state, "response_received_protocol_invalid");
    assert_ne!(raw, content);
    assert!(raw.len() > content.len());
    if let Ok(destination) = std::env::var("G1_INVALID_V2_HTTP_DB") {
        fs::copy(&db_path, destination).expect("copy invalid V2 HTTP evidence");
    }
}

fn reservation_for(request: &ModelRequest) -> ProviderSendReservation {
    let pack = WorldPackSnapshot::new(
        "live-provider-test-world",
        "1",
        vec![WorldRule::public("live-provider-test-rule", "synthetic")],
    )
    .expect("pack");
    let mut host = ResearchHost::new_mock(
        ResearchWorldPack::from_pack(
            pack,
            ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
            ["room-a", "room-b", "room-c"],
        ),
        "live-provider-test-branch",
        "live-provider-test-session",
    )
    .expect("host");
    let pending = host
        .prepare_call_for_actor(ResearchRole::ActorIntent, "job-1", "npc-a")
        .expect("pending");
    host.reserve_provider_send(&pending.call_id, &request.request_digest)
        .expect("reservation")
}
