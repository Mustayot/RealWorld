//! Non-streaming provider transport and read-only model catalog discovery.
//! Inference has one permit-bound send path, with no redirect, proxy, cookie,
//! tool, or implicit retry path.

use crate::g2_admission::G2AdmissionLedger;
use crate::g2_live_admission::G2AdmissionAttempt;
use crate::provider::{
    CancellationToken, ModelRequest, ModelTransport, ProviderInvocationContext, ProviderPermit,
    ProviderProfile, ProviderProtocol, ProviderResult, ProviderSendReservation, ProviderUsage,
    ResponseCaptureSink, TransportResponseCapture,
};
use crate::{Error, Result};
#[cfg(feature = "live-model")]
use reqwest::blocking::Client;
#[cfg(feature = "live-model")]
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
#[cfg(not(feature = "live-model"))]
use std::io::Write;
#[cfg(not(feature = "live-model"))]
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderResponseDiagnostics {
    pub http_status: u16,
    pub response_body_sha256: String,
    pub response_body_bytes: usize,
    pub requested_model: String,
    pub reported_response_model: Option<String>,
    pub model_identity_status: String,
    pub identity_confidence: String,
    pub provider_request_id: Option<String>,
    pub finish_reason: Option<String>,
    pub usage: Option<ProviderUsage>,
    pub latency_ms: Option<u64>,
}

pub struct HttpModelTransport {
    profile: ProviderProfile,
    credential: Option<String>,
    last_diagnostics: Arc<Mutex<Option<ProviderResponseDiagnostics>>>,
    allow_research_label_variant: bool,
    research_response_model_alias: Option<String>,
}

impl HttpModelTransport {
    pub fn new(profile: ProviderProfile) -> Self {
        Self {
            profile,
            credential: None,
            last_diagnostics: Arc::new(Mutex::new(None)),
            allow_research_label_variant: false,
            research_response_model_alias: None,
        }
    }

    #[cfg(feature = "live-model")]
    pub fn new_with_credential(profile: ProviderProfile, credential: String) -> Self {
        Self {
            profile,
            credential: Some(credential),
            last_diagnostics: Arc::new(Mutex::new(None)),
            allow_research_label_variant: false,
            research_response_model_alias: None,
        }
    }

    #[cfg(feature = "live-model")]
    pub fn new_with_research_label_variant(profile: ProviderProfile, credential: String) -> Self {
        let mut transport = Self::new_with_credential(profile, credential);
        transport.allow_research_label_variant = true;
        transport
    }

    #[cfg(feature = "live-model")]
    pub fn new_with_approved_research_label_variant(
        profile: ProviderProfile,
        credential: String,
        response_model_alias: &str,
    ) -> Self {
        let mut transport = Self::new_with_credential(profile, credential);
        transport.allow_research_label_variant = true;
        transport.research_response_model_alias = Some(response_model_alias.into());
        transport
    }

    pub fn last_diagnostics(&self) -> Option<ProviderResponseDiagnostics> {
        self.last_diagnostics
            .lock()
            .ok()
            .and_then(|diagnostics| diagnostics.clone())
    }

    /// G2-only transport entry point. Admission is performed before this
    /// adapter can consume the one-shot reservation or open a socket.
    pub fn invoke_g2_admitted(
        &self,
        ledger: &G2AdmissionLedger,
        attempt: &G2AdmissionAttempt,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        crate::g2_live_admission::invoke_g2_admitted(
            ledger, attempt, permit, request, context, self, cancel,
        )
    }

    /// B03J's only live transport entry.  The capture sink stays below the
    /// G2 reservation/send fence so raw response bytes are persisted before
    /// provider-envelope interpretation without creating a second admission
    /// path.
    #[cfg(feature = "r1-research-pilot")]
    pub fn invoke_g2_admitted_with_response_capture(
        &self,
        ledger: &G2AdmissionLedger,
        attempt: &G2AdmissionAttempt,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        cancel: &CancellationToken,
        sink: &mut dyn ResponseCaptureSink,
    ) -> Result<ProviderResult> {
        crate::g2_live_admission::invoke_g2_admitted_with_response_capture(
            ledger, attempt, permit, request, context, self, cancel, sink,
        )
    }

    /// Research-only transport entry point. The sink is called after the
    /// complete response body is acquired and before any outer-envelope or
    /// model-content interpretation. The ordinary ModelTransport path uses a
    /// no-op sink and therefore keeps existing callers unchanged.
    pub fn invoke_with_response_capture(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
        sink: &mut dyn ResponseCaptureSink,
    ) -> Result<ProviderResult> {
        self.invoke_inner(permit, request, context, reservation, cancel, sink)
    }

    fn invoke_inner(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
        sink: &mut dyn ResponseCaptureSink,
    ) -> Result<ProviderResult> {
        if let Ok(mut diagnostics) = self.last_diagnostics.lock() {
            *diagnostics = None;
        }
        #[cfg(feature = "live-model")]
        {
            return invoke_reqwest(
                &self.profile,
                self.credential.as_deref(),
                permit,
                request,
                context,
                reservation,
                cancel,
                &self.last_diagnostics,
                self.allow_research_label_variant,
                self.research_response_model_alias.as_deref(),
                sink,
            );
        }
        #[cfg(not(feature = "live-model"))]
        {
            let _ = &self.credential;
            self.profile.validate()?;
            if self.profile.digest()? != context.profile().digest()? {
                return Err(Error::new("PROVIDER_PROFILE_CONTEXT_MISMATCH"));
            }
            permit.validate_for_request(context, request)?;
            if request.model != permit.model
                || request.body.len() > self.profile.limits.max_request_bytes as usize
            {
                return Err(Error::new("CAPABILITY_MISMATCH"));
            }
            if cancel.is_cancelled() {
                return Err(Error::new("CANCELLED"));
            }
            reservation.consume_for_request(&request.request_digest)?;
            sink.transport_started()?;
            let (host, port, path) = parse_loopback_url(&permit.endpoint_url)?;
            let started = std::time::Instant::now();
            let mut stream = TcpStream::connect_timeout(
                &format!("{host}:{port}")
                    .parse()
                    .map_err(|_| Error::new("PROVIDER_ENDPOINT"))?,
                Duration::from_secs(10),
            )
            .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
            stream
                .set_read_timeout(Some(Duration::from_millis(100)))
                .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
            stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
            // The only supported adapter endpoint in WP4a is the test-owned
            // loopback fake. It deliberately never resolves credentials; real
            // provider authorization is outside this work package.
            let credential = String::new();
            let authorization = if credential.is_empty() {
                String::new()
            } else {
                format!("Authorization: Bearer {credential}\r\n")
            };
            let test_nonce = permit
                .test_permit_nonce
                .as_deref()
                .map(|nonce| format!("X-WP4AB-Test-Nonce: {nonce}\r\n"))
                .unwrap_or_default();
            let head = format!(
                "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{authorization}{test_nonce}\r\n",
                request.body.len(),
            );
            stream
                .write_all(head.as_bytes())
                .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
            stream
                .write_all(&request.body)
                .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
            let mut raw = Vec::new();
            let mut buffer = [0_u8; 4096];
            let mut header_end = None;
            loop {
                if cancel.is_cancelled() {
                    return Err(Error::new("CANCELLED"));
                }
                if started.elapsed() >= Duration::from_secs(90) {
                    return Err(Error::new("PROVIDER_TRANSPORT"));
                }
                match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        raw.extend_from_slice(&buffer[..read]);
                        if header_end.is_none() {
                            header_end = raw.windows(4).position(|w| w == b"\r\n\r\n");
                        }
                        if let Some(split) = header_end {
                            let body_len = raw.len().saturating_sub(split + 4);
                            if body_len > self.profile.limits.max_response_bytes as usize {
                                return Err(Error::new("RESPONSE_TOO_LARGE"));
                            }
                        }
                        if raw.len() > self.profile.limits.max_response_bytes as usize + 64 * 1024 {
                            return Err(Error::new("RESPONSE_TOO_LARGE"));
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => return Err(Error::new("PROVIDER_TRANSPORT")),
                }
            }
            let split = raw
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))?;
            let header = String::from_utf8_lossy(&raw[..split]);
            let status = header
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let content_type = header
                .lines()
                .find_map(|line| {
                    line.split_once(':').and_then(|(name, value)| {
                        name.eq_ignore_ascii_case("content-type")
                            .then(|| value.trim().to_owned())
                    })
                })
                .unwrap_or_default();
            let body = raw[split + 4..].to_vec();
            let capture = TransportResponseCapture::new(
                reservation.call_id(),
                &request.request_digest,
                status,
                &content_type,
                body.clone(),
            );
            sink.capture_response_body(&capture)?;
            if status == 0 {
                return classify_and_error(sink, &capture, "INVALID_PROVIDER_RESPONSE");
            }
            if status != 200 {
                let code = if matches!(status, 429 | 502 | 503 | 504) {
                    "PROVIDER_RETRYABLE"
                } else {
                    "PROVIDER_AUTH_OR_MODEL"
                };
                return classify_and_error(sink, &capture, code);
            }
            if !content_type
                .to_ascii_lowercase()
                .starts_with("application/json")
            {
                return classify_and_error(sink, &capture, "INVALID_PROVIDER_RESPONSE");
            }
            if let Some(expected_nonce) = permit.test_permit_nonce.as_deref()
                && !header.lines().any(|line| {
                    line.split_once(':').is_some_and(|(name, value)| {
                        name.eq_ignore_ascii_case("X-WP4AB-Test-Nonce")
                            && value.trim() == expected_nonce
                    })
                })
            {
                return classify_and_error(sink, &capture, "TEST_PERMIT_NONCE_MISMATCH");
            }
            decode_provider_response(
                &self.profile,
                request,
                &capture,
                &self.last_diagnostics,
                self.allow_research_label_variant,
                self.research_response_model_alias.as_deref(),
                started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                cancel,
                sink,
            )
        }
    }
}

struct NoopResponseCaptureSink;

impl ResponseCaptureSink for NoopResponseCaptureSink {
    fn capture_response_body(&mut self, _capture: &TransportResponseCapture) -> Result<()> {
        Ok(())
    }

    fn classify_response(
        &mut self,
        _capture: &TransportResponseCapture,
        _classification: &'static str,
    ) -> Result<()> {
        Ok(())
    }
}

impl ModelTransport for HttpModelTransport {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        let mut sink = NoopResponseCaptureSink;
        self.invoke_inner(permit, request, context, reservation, cancel, &mut sink)
    }
}

fn classify_and_error<T>(
    sink: &mut dyn ResponseCaptureSink,
    capture: &TransportResponseCapture,
    classification: &'static str,
) -> Result<T> {
    sink.classify_response(capture, classification)?;
    Err(Error::new(classification))
}
#[cfg(feature = "live-model")]
fn invoke_reqwest(
    profile: &ProviderProfile,
    explicit_credential: Option<&str>,
    permit: &ProviderPermit,
    request: &ModelRequest,
    context: &ProviderInvocationContext,
    reservation: &ProviderSendReservation,
    cancel: &CancellationToken,
    last_diagnostics: &Arc<Mutex<Option<ProviderResponseDiagnostics>>>,
    allow_research_label_variant: bool,
    research_response_model_alias: Option<&str>,
    sink: &mut dyn ResponseCaptureSink,
) -> Result<ProviderResult> {
    profile.validate()?;
    if profile.digest()? != context.profile().digest()? {
        return Err(Error::new("PROVIDER_PROFILE_CONTEXT_MISMATCH"));
    }
    permit.validate_for_request(context, request)?;
    if request.model != permit.model
        || request.body.len() > profile.limits.max_request_bytes as usize
    {
        return Err(Error::new("CAPABILITY_MISMATCH"));
    }
    if cancel.is_cancelled() {
        return Err(Error::new("CANCELLED"));
    }
    validate_http_endpoint(&permit.endpoint_url)?;
    if permit.test_permit_nonce.is_some() && !is_loopback_endpoint(&permit.endpoint_url) {
        return Err(Error::new("TEST_PERMIT_ENDPOINT"));
    }
    reservation.consume_for_request(&request.request_digest)?;
    sink.transport_started()?;
    let client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .http1_only()
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    let auth = profile.authentication();
    if auth == crate::provider::ProviderAuthentication::NoneLoopback
        && !is_loopback_endpoint(&permit.endpoint_url)
    {
        return Err(Error::new("PROVIDER_ENDPOINT"));
    }
    let credential = if auth != crate::provider::ProviderAuthentication::NoneLoopback
        && permit.test_permit_nonce.is_none()
    {
        if let Some(credential) = explicit_credential {
            if credential.is_empty() {
                return Err(Error::new("CREDENTIAL_UNAVAILABLE"));
            }
            Some(credential.to_owned())
        } else if !is_loopback_endpoint(&permit.endpoint_url) {
            let credential = std::env::var(&profile.credential_env_name)
                .map_err(|_| Error::new("CREDENTIAL_UNAVAILABLE"))?;
            if credential.is_empty() {
                return Err(Error::new("CREDENTIAL_UNAVAILABLE"));
            }
            Some(credential)
        } else {
            None
        }
    } else {
        None
    };
    let started = std::time::Instant::now();
    let max_response_bytes = profile.limits.max_response_bytes as usize;
    let (body_tx, body_rx) = std::sync::mpsc::channel();
    let endpoint = permit.endpoint_url.clone();
    let request_body = request.body.clone();
    let test_nonce = permit.test_permit_nonce.clone();
    let protocol = profile.protocol();
    let worker_cancel = cancel.clone();
    std::thread::spawn(move || {
        let mut builder = client
            .post(endpoint)
            .header("Content-Type", "application/json")
            .body(request_body);
        if protocol == ProviderProtocol::AnthropicMessages {
            builder = builder.header("anthropic-version", "2023-06-01");
        }
        if let Some(nonce) = test_nonce {
            builder = builder.header("X-WP4AB-Test-Nonce", nonce);
        } else if let Some(credential) = credential {
            builder = match apply_provider_auth(builder, auth, &credential) {
                Ok(builder) => builder,
                Err(_) => {
                    let _ = body_tx.send(Err(()));
                    return;
                }
            };
        }
        if worker_cancel.is_cancelled() {
            let _ = body_tx.send(Err(()));
            return;
        }
        let result = builder.send().map_err(|_| ()).and_then(|response| {
            let status = response.status().as_u16();
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if response
                .content_length()
                .is_some_and(|length| length > max_response_bytes as u64)
            {
                return Ok((status, content_type, vec![0; max_response_bytes + 1]));
            }
            let mut body = Vec::new();
            response
                .take(max_response_bytes.saturating_add(1) as u64)
                .read_to_end(&mut body)
                .map(|_| (status, content_type, body))
                .map_err(|_| ())
        });
        let _ = body_tx.send(result);
    });
    let (status, content_type, body) = loop {
        if cancel.is_cancelled() {
            return Err(Error::new("CANCELLED"));
        }
        match body_rx.recv_timeout(Duration::from_millis(25)) {
            Ok(Ok((_status, _content_type, body))) if body.len() > max_response_bytes => {
                return Err(Error::new("RESPONSE_TOO_LARGE"));
            }
            Ok(Ok(response)) => break response,
            Ok(Err(())) => {
                return Err(if cancel.is_cancelled() {
                    Error::new("CANCELLED")
                } else {
                    Error::new("PROVIDER_TRANSPORT")
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(if cancel.is_cancelled() {
                    Error::new("CANCELLED")
                } else {
                    Error::new("PROVIDER_TRANSPORT")
                });
            }
        }
    };
    let capture = TransportResponseCapture::new(
        reservation.call_id(),
        &request.request_digest,
        status,
        &content_type,
        body.clone(),
    );
    sink.capture_response_body(&capture)?;
    if status != 200 {
        let code = if matches!(status, 429 | 502 | 503 | 504) {
            "PROVIDER_RETRYABLE"
        } else {
            "PROVIDER_AUTH_OR_MODEL"
        };
        return classify_and_error(sink, &capture, code);
    }
    decode_provider_response(
        profile,
        request,
        &capture,
        last_diagnostics,
        allow_research_label_variant,
        research_response_model_alias,
        started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        cancel,
        sink,
    )
}

#[cfg(feature = "live-model")]
fn apply_provider_auth(
    builder: reqwest::blocking::RequestBuilder,
    auth: crate::provider::ProviderAuthentication,
    credential: &str,
) -> Result<reqwest::blocking::RequestBuilder> {
    use crate::provider::ProviderAuthentication;
    if auth == ProviderAuthentication::NoneLoopback {
        return Ok(builder);
    }
    let mut value = reqwest::header::HeaderValue::from_str(credential)
        .map_err(|_| Error::new("CREDENTIAL_UNAVAILABLE"))?;
    value.set_sensitive(true);
    Ok(match auth {
        ProviderAuthentication::Bearer => builder.bearer_auth(credential),
        ProviderAuthentication::XApiKey => builder.header("x-api-key", value),
        ProviderAuthentication::GoogleApiKey => builder.header("x-goog-api-key", value),
        ProviderAuthentication::NoneLoopback => builder,
    })
}

/// Explicit catalog requests are GET-only metadata operations. They never
/// take world material, issue permits, reserve inference slots or send POSTs.
#[cfg(feature = "live-model")]
pub(crate) fn discover_models(
    profile: &ProviderProfile,
    models_url: Option<&str>,
    cursor: Option<&str>,
) -> Result<Value> {
    use crate::provider::ProviderAuthentication;
    profile.validate()?;
    validate_http_endpoint(&profile.endpoint_url)?;
    let endpoint = reqwest::Url::parse(&profile.endpoint_url)
        .map_err(|_| Error::new("PROVIDER_ENDPOINT"))?;
    let protocol = profile.protocol();
    let mut url = if let Some(url) = models_url {
        validate_http_endpoint(url)?;
        reqwest::Url::parse(url).map_err(|_| Error::new("PROVIDER_ENDPOINT"))?
    } else {
        let prefix = match protocol {
            ProviderProtocol::ChatCompletions => endpoint.path().strip_suffix("/chat/completions"),
            ProviderProtocol::OpenAiResponses => endpoint.path().strip_suffix("/responses"),
            ProviderProtocol::AnthropicMessages => endpoint.path().strip_suffix("/messages"),
            ProviderProtocol::GeminiGenerateContent => {
                endpoint
                    .path()
                    .rsplit_once("/models/")
                    .map(|(prefix, _)| prefix)
            }
        }
        .ok_or_else(|| Error::new("PROVIDER_ENDPOINT"))?;
        let mut url = endpoint.clone();
        url.set_path(&format!("{prefix}/models"));
        url.set_query(None);
        url
    };
    if url.origin() != endpoint.origin()
        || !url.path().ends_with("/models")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::new("PROVIDER_ENDPOINT"));
    }
    if let Some(cursor) = cursor {
        if !valid_catalog_cursor(cursor) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let parameter = match protocol {
            ProviderProtocol::GeminiGenerateContent => "pageToken",
            ProviderProtocol::AnthropicMessages => "after_id",
            _ => "after",
        };
        url.query_pairs_mut().append_pair(parameter, cursor);
    }
    let client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .http1_only()
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    let mut request = client.get(url);
    if protocol == ProviderProtocol::AnthropicMessages {
        request = request.header("anthropic-version", "2023-06-01");
    }
    let auth = profile.authentication();
    if auth != ProviderAuthentication::NoneLoopback {
        let credential = std::env::var(&profile.credential_env_name)
            .map_err(|_| Error::new("CREDENTIAL_UNAVAILABLE"))?;
        if credential.trim().is_empty() {
            return Err(Error::new("CREDENTIAL_UNAVAILABLE"));
        }
        request = apply_provider_auth(request, auth, &credential)?;
    } else if !is_loopback_endpoint(&profile.endpoint_url) {
        return Err(Error::new("PROVIDER_ENDPOINT"));
    }
    let response = request
        .send()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(Error::new(if matches!(status, 429 | 502 | 503 | 504) {
            "PROVIDER_RETRYABLE"
        } else {
            "PROVIDER_AUTH_OR_MODEL"
        }));
    }
    if !response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(is_json_content_type)
    {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    let limit = profile.limits.max_response_bytes.min(2 * 1024 * 1024);
    let mut body = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut body)
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    if body.len() as u64 > limit {
        return Err(Error::new("RESPONSE_TOO_LARGE"));
    }
    if has_duplicate_object_key(&body) {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    let value: Value =
        serde_json::from_slice(&body).map_err(|_| Error::new("INVALID_PROVIDER_RESPONSE"))?;
    let page = parse_model_catalog(protocol, &value)?;
    if cursor.is_some_and(|cursor| page["next_cursor"].as_str() == Some(cursor)) {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    Ok(page)
}

#[cfg(any(feature = "live-model", test))]
fn valid_catalog_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.len() <= 2048 && !cursor.chars().any(char::is_control)
}

#[cfg(any(feature = "live-model", test))]
fn parse_model_catalog(protocol: ProviderProtocol, value: &Value) -> Result<Value> {
    let invalid = || Error::new("INVALID_PROVIDER_RESPONSE");
    let gemini = protocol == ProviderProtocol::GeminiGenerateContent;
    let rows = value[if gemini { "models" } else { "data" }]
        .as_array()
        .ok_or_else(invalid)?;
    if rows.len() > 4096 {
        return Err(invalid());
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    for row in rows {
        let id = if gemini {
            row["name"]
                .as_str()
                .and_then(|name| name.strip_prefix("models/"))
        } else {
            row["id"].as_str()
        }
        .filter(|id| valid_catalog_cursor(id) && !id.trim().is_empty())
        .ok_or_else(invalid)?;
        if !seen.insert(id) {
            return Err(invalid());
        }
        let display_name = row[if gemini { "displayName" } else { "display_name" }].as_str();
        let supports_generation = if gemini {
            row["supportedGenerationMethods"]
                .as_array()
                .map(|methods| methods.iter().any(|method| method == "generateContent"))
        } else {
            None
        };
        models.push(serde_json::json!({
            "id": id,
            "display_name": display_name,
            "supports_generate_content": supports_generation,
        }));
    }
    let next_cursor = if gemini {
        if value["nextPageToken"].is_null() {
            None
        } else {
            Some(value["nextPageToken"].as_str().ok_or_else(invalid)?)
        }
    } else {
        match value.get("has_more") {
            Some(Value::Bool(true)) => Some(value["last_id"].as_str().ok_or_else(invalid)?),
            None | Some(Value::Bool(false)) => None,
            _ => return Err(invalid()),
        }
    };
    if next_cursor.is_some_and(|cursor| !valid_catalog_cursor(cursor)) {
        return Err(invalid());
    }
    Ok(serde_json::json!({
        "models": models,
        "next_cursor": next_cursor,
        "complete": next_cursor.is_none(),
    }))
}

// Interpret the exact captured bytes identically in both transports.
fn decode_provider_response(
    profile: &ProviderProfile,
    request: &ModelRequest,
    capture: &TransportResponseCapture,
    last_diagnostics: &Arc<Mutex<Option<ProviderResponseDiagnostics>>>,
    allow_research_label_variant: bool,
    research_response_model_alias: Option<&str>,
    latency_ms: u64,
    cancel: &CancellationToken,
    sink: &mut dyn ResponseCaptureSink,
) -> Result<ProviderResult> {
    if cancel.is_cancelled() {
        return classify_and_error(sink, capture, "CANCELLED");
    }
    let body = &capture.raw_body;
    let status = capture.http_status;
    if body.len() > profile.limits.max_response_bytes as usize
        || !is_json_content_type(&capture.content_type)
        || has_duplicate_object_key(body)
    {
        return classify_and_error(sink, capture, "INVALID_PROVIDER_RESPONSE");
    }
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return classify_and_error(sink, capture, "INVALID_PROVIDER_RESPONSE"),
    };
    let protocol = profile.protocol();
    let (id_key, model_key) = match protocol {
        ProviderProtocol::GeminiGenerateContent => ("responseId", "modelVersion"),
        _ => ("id", "model"),
    };
    let id = match value.get(id_key).and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => value,
        _ => return classify_and_error(sink, capture, "INVALID_PROVIDER_RESPONSE"),
    };
    // A present but blank label is an identity mismatch, not a malformed
    // envelope. Preserve diagnostics for the research quarantine ledger.
    let model = match value.get(model_key).and_then(Value::as_str) {
        Some(value) => value,
        None => return classify_and_error(sink, capture, "INVALID_PROVIDER_RESPONSE"),
    };
    let label_variant = protocol == ProviderProtocol::ChatCompletions
        && is_research_label_variant(
            allow_research_label_variant,
            &request.model,
            model,
            research_response_model_alias,
        );
    record_diagnostics(
        last_diagnostics,
        response_diagnostics(
            status,
            body,
            &request.model,
            model,
            Some(id),
            &value,
            label_variant,
            latency_ms,
            protocol,
        ),
    );
    if model.trim().is_empty()
        || ((model != request.model || model != profile.requested_model) && !label_variant)
    {
        return classify_and_error(sink, capture, "MODEL_ID_MISMATCH");
    }
    if !label_variant
        && !profile
            .allowed_model_ids
            .iter()
            .any(|allowed| allowed == model)
    {
        return classify_and_error(sink, capture, "MODEL_NOT_APPROVED");
    }
    let content = match protocol {
        ProviderProtocol::ChatCompletions => decode_chat_text(&value),
        ProviderProtocol::OpenAiResponses => decode_responses_text(&value),
        ProviderProtocol::AnthropicMessages => decode_anthropic_text(&value),
        ProviderProtocol::GeminiGenerateContent => decode_gemini_text(&value),
    };
    let content = match content {
        Ok(content) => content,
        Err(error) => return classify_and_error(sink, capture, error.code()),
    };
    let usage = match protocol {
        ProviderProtocol::ChatCompletions => parse_usage(value.get("usage")),
        ProviderProtocol::OpenAiResponses => parse_responses_usage(value.get("usage")),
        ProviderProtocol::AnthropicMessages => parse_anthropic_usage(value.get("usage")),
        ProviderProtocol::GeminiGenerateContent => parse_gemini_usage(value.get("usageMetadata")),
    };
    let usage = match usage {
        Ok(value) => value,
        Err(error) => return classify_and_error(sink, capture, error.code()),
    };
    Ok(ProviderResult {
        provider_request_id: id.into(),
        request_digest: request.request_digest.clone(),
        reported_model: model.into(),
        raw_body_digest: capture.raw_body_digest.clone(),
        raw_body_bytes: Some(body.clone()),
        content_bytes: content.into_bytes(),
        finish_reason: "stop".into(),
        usage,
        latency_ms,
        transport_status: status,
    })
}

fn record_diagnostics(
    slot: &Arc<Mutex<Option<ProviderResponseDiagnostics>>>,
    diagnostics: ProviderResponseDiagnostics,
) {
    if let Ok(mut slot) = slot.lock() {
        *slot = Some(diagnostics);
    }
}

fn decode_chat_text(value: &Value) -> Result<String> {
    let choices = value
        .get("choices")
        .and_then(Value::as_array)
        .filter(|choices| choices.len() == 1)
        .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))?;
    let choice = &choices[0];
    if choice["finish_reason"].as_str() != Some("stop") {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    Ok(response_content(choice)?.to_owned())
}

/// Only a completed assistant text message is a semantic output. Reasoning
/// metadata is retained in the raw capture, never interpreted as world input.
fn decode_responses_text(value: &Value) -> Result<String> {
    let invalid = || Error::new("INVALID_PROVIDER_RESPONSE");
    if value["object"].as_str() != Some("response")
        || value["status"].as_str() != Some("completed")
        || !value["error"].is_null()
        || !value["incomplete_details"].is_null()
    {
        return Err(invalid());
    }
    let output = value["output"].as_array().ok_or_else(invalid)?;
    let mut message = None;
    for item in output {
        match item["type"].as_str() {
            Some("reasoning") => {}
            Some("message")
                if message.is_none()
                    && item["role"].as_str() == Some("assistant")
                    && item["status"].as_str() == Some("completed") =>
            {
                message = Some(item);
            }
            _ => return Err(invalid()),
        }
    }
    let parts = message
        .and_then(|item| item["content"].as_array())
        .ok_or_else(invalid)?;
    let mut content = String::new();
    for part in parts {
        if part["type"].as_str() != Some("output_text") {
            return Err(invalid());
        }
        content.push_str(part["text"].as_str().ok_or_else(invalid)?);
    }
    if content.trim().is_empty() {
        return Err(invalid());
    }
    Ok(content)
}

fn parse_responses_usage(value: Option<&Value>) -> Result<ProviderUsage> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(ProviderUsage::default());
    };
    if !value.is_object() {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    let count = |value: &Value| -> Result<Option<u64>> {
        if value.is_null() {
            Ok(None)
        } else {
            value
                .as_u64()
                .map(Some)
                .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))
        }
    };
    let input_total = count(&value["input_tokens"])?;
    let completion_total = count(&value["output_tokens"])?;
    let cached_input = count(&value["input_tokens_details"]["cached_tokens"])?;
    let reasoning_subset = count(&value["output_tokens_details"]["reasoning_tokens"])?;
    if input_total
        .zip(cached_input)
        .is_some_and(|(total, part)| part > total)
        || completion_total
            .zip(reasoning_subset)
            .is_some_and(|(total, part)| part > total)
    {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    Ok(ProviderUsage {
        input_total,
        completion_total,
        cached_input,
        reasoning_subset,
        ..Default::default()
    })
}

fn decode_anthropic_text(value: &Value) -> Result<String> {
    let invalid = || Error::new("INVALID_PROVIDER_RESPONSE");
    if value["type"].as_str() != Some("message")
        || value["role"].as_str() != Some("assistant")
        || value["stop_reason"].as_str() != Some("end_turn")
        || !value["stop_sequence"].is_null()
    {
        return Err(invalid());
    }
    let mut content = String::new();
    for block in value["content"].as_array().ok_or_else(invalid)? {
        if block["type"].as_str() != Some("text") {
            return Err(invalid());
        }
        content.push_str(block["text"].as_str().ok_or_else(invalid)?);
    }
    if content.trim().is_empty() {
        return Err(invalid());
    }
    Ok(content)
}

/// Anthropic input_tokens excludes cache reads and cache creation. Do not
/// report a total unless all three component counts are available.
fn parse_anthropic_usage(value: Option<&Value>) -> Result<ProviderUsage> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(ProviderUsage::default());
    };
    let invalid = || Error::new("INVALID_PROVIDER_RESPONSE");
    if !value.is_object() {
        return Err(invalid());
    }
    let count = |key: &str| -> Result<Option<u64>> {
        if value[key].is_null() {
            Ok(None)
        } else {
            value[key].as_u64().map(Some).ok_or_else(invalid)
        }
    };
    let cache_miss_input = count("input_tokens")?;
    let cached_input = count("cache_read_input_tokens")?;
    let cache_write_input = count("cache_creation_input_tokens")?;
    let input_total = match (cache_miss_input, cached_input, cache_write_input) {
        (Some(input), Some(read), Some(write)) => Some(
            input
                .checked_add(read)
                .and_then(|total| total.checked_add(write))
                .ok_or_else(invalid)?,
        ),
        _ => None,
    };
    Ok(ProviderUsage {
        input_total,
        completion_total: count("output_tokens")?,
        cache_miss_input,
        cached_input,
        cache_write_input,
        ..Default::default()
    })
}

fn decode_gemini_text(value: &Value) -> Result<String> {
    let invalid = || Error::new("INVALID_PROVIDER_RESPONSE");
    if !value["promptFeedback"]["blockReason"].is_null() {
        return Err(invalid());
    }
    let candidates = value["candidates"].as_array().ok_or_else(invalid)?;
    if candidates.len() != 1 {
        return Err(invalid());
    }
    let candidate = &candidates[0];
    if candidate["finishReason"].as_str() != Some("STOP")
        || candidate["content"]["role"].as_str() != Some("model")
        || candidate
            .get("index")
            .is_some_and(|index| index.as_u64() != Some(0))
    {
        return Err(invalid());
    }
    let mut content = String::new();
    for part in candidate["content"]["parts"]
        .as_array()
        .ok_or_else(invalid)?
    {
        let object = part.as_object().ok_or_else(invalid)?;
        if object
            .keys()
            .any(|key| !matches!(key.as_str(), "text" | "thought" | "thoughtSignature"))
            || part
                .get("thought")
                .is_some_and(|thought| !thought.is_boolean())
            || part
                .get("thoughtSignature")
                .is_some_and(|signature| !signature.is_string())
        {
            return Err(invalid());
        }
        let text = part["text"].as_str().ok_or_else(invalid)?;
        if part["thought"].as_bool() != Some(true) {
            content.push_str(text);
        }
    }
    if content.trim().is_empty() {
        return Err(invalid());
    }
    Ok(content)
}

/// Use reported counts only; a tool-use charge is outside this text contract.
fn parse_gemini_usage(value: Option<&Value>) -> Result<ProviderUsage> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(ProviderUsage::default());
    };
    let invalid = || Error::new("INVALID_PROVIDER_RESPONSE");
    if !value.is_object() {
        return Err(invalid());
    }
    let count = |key: &str| -> Result<Option<u64>> {
        if value[key].is_null() {
            Ok(None)
        } else {
            value[key].as_u64().map(Some).ok_or_else(invalid)
        }
    };
    let input_total = count("promptTokenCount")?;
    let cached_input = count("cachedContentTokenCount")?;
    let candidates = count("candidatesTokenCount")?;
    let reasoning_subset = count("thoughtsTokenCount")?;
    let total = count("totalTokenCount")?;
    if count("toolUsePromptTokenCount")?.is_some_and(|count| count > 0)
        || input_total
            .zip(cached_input)
            .is_some_and(|(input, cached)| cached > input)
        || input_total
            .zip(total)
            .is_some_and(|(input, total)| input > total)
    {
        return Err(invalid());
    }
    let completion_total = match (candidates, reasoning_subset) {
        (Some(visible), Some(reasoning)) => {
            Some(visible.checked_add(reasoning).ok_or_else(invalid)?)
        }
        (Some(visible), None)
            if total
                .zip(input_total)
                .is_some_and(|(total, input)| total - input == visible) =>
        {
            Some(visible)
        }
        _ => None,
    };
    if let (Some(input), Some(completion), Some(total)) = (input_total, completion_total, total)
        && input.checked_add(completion) != Some(total)
    {
        return Err(invalid());
    }
    Ok(ProviderUsage {
        input_total,
        completion_total,
        reasoning_subset,
        cached_input,
        ..Default::default()
    })
}

fn response_diagnostics(
    http_status: u16,
    body: &[u8],
    requested_model: &str,
    reported_model: &str,
    provider_request_id: Option<&str>,
    value: &Value,
    label_variant: bool,
    latency_ms: u64,
    protocol: ProviderProtocol,
) -> ProviderResponseDiagnostics {
    let model_identity_status = if label_variant {
        "LABEL_VARIANT_UNVERIFIED"
    } else if reported_model == requested_model {
        "EXACT"
    } else {
        "DIFFERENT_MODEL"
    };
    let finish_reason = match protocol {
        ProviderProtocol::ChatCompletions => value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(Value::as_str),
        ProviderProtocol::OpenAiResponses => value["status"].as_str(),
        ProviderProtocol::AnthropicMessages => value["stop_reason"].as_str(),
        ProviderProtocol::GeminiGenerateContent => value["candidates"]
            .as_array()
            .and_then(|candidates| candidates.first())
            .and_then(|candidate| candidate["finishReason"].as_str()),
    }
    .map(str::to_owned);
    let usage = match protocol {
        ProviderProtocol::ChatCompletions => parse_usage(value.get("usage")),
        ProviderProtocol::OpenAiResponses => parse_responses_usage(value.get("usage")),
        ProviderProtocol::AnthropicMessages => parse_anthropic_usage(value.get("usage")),
        ProviderProtocol::GeminiGenerateContent => parse_gemini_usage(value.get("usageMetadata")),
    }
    .ok();
    ProviderResponseDiagnostics {
        http_status,
        response_body_sha256: format!("sha256:{:x}", Sha256::digest(body)),
        response_body_bytes: body.len(),
        requested_model: requested_model.to_owned(),
        reported_response_model: Some(reported_model.to_owned()),
        model_identity_status: model_identity_status.to_owned(),
        identity_confidence: model_identity_status.to_owned(),
        provider_request_id: provider_request_id.map(str::to_owned),
        finish_reason,
        usage,
        latency_ms: Some(latency_ms),
    }
}

fn is_research_label_variant(
    allowed: bool,
    requested_model: &str,
    reported_model: &str,
    approved_response_model_alias: Option<&str>,
) -> bool {
    if !allowed {
        return false;
    }
    match approved_response_model_alias {
        Some(approved) => matches!(
            (requested_model, approved, reported_model),
            (
                "cn:deepseek-v4.1-flash",
                "deepseek-v4.1-flash",
                "deepseek-v4.1-flash"
            ) | ("cn:hy4flash-free", "hy4-flash-free", "hy4-flash-free")
        ),
        None => {
            requested_model == "cn:deepseek-v4.1-flash" && reported_model == "deepseek-v4.1-flash"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_research_label_variant;

    #[test]
    fn approved_research_label_variant_accepts_exact_hy4_pair_only() {
        assert!(is_research_label_variant(
            true,
            "cn:hy4flash-free",
            "hy4-flash-free",
            Some("hy4-flash-free"),
        ));
        assert!(!is_research_label_variant(
            true,
            "cn:hy4flash-free",
            "hy4-flash-free",
            Some("different-alias"),
        ));
        assert!(!is_research_label_variant(
            true,
            "cn:hy4flash-free",
            "unapproved-model",
            Some("hy4-flash-free"),
        ));
    }
}

fn response_content(choice: &Value) -> Result<&str> {
    let message = choice
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))?;
    if message.get("role").and_then(Value::as_str) != Some("assistant")
        || message.get("refusal").is_some_and(|value| !value.is_null())
        || message
            .get("tool_calls")
            .is_some_and(|value| !value.is_null())
        || message
            .get("function_call")
            .is_some_and(|value| !value.is_null())
    {
        return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
    }
    message
        .get("content")
        .and_then(Value::as_str)
        .filter(|content| !content.trim().is_empty())
        .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))
}

#[cfg(feature = "live-model")]
pub(crate) fn validate_http_endpoint(url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url).map_err(|_| Error::new("PROVIDER_ENDPOINT"))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return Err(Error::new("PROVIDER_ENDPOINT"));
    }
    if parsed.scheme() == "http" && !is_loopback_endpoint(url) {
        return Err(Error::new("PROVIDER_ENDPOINT"));
    }
    Ok(())
}

#[cfg(feature = "live-model")]
fn is_loopback_endpoint(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| {
            url.host_str().map(|host| {
                host == "127.0.0.1" || host == "localhost" || host == "[::1]" || host == "::1"
            })
        })
        .unwrap_or(false)
}

#[cfg(not(feature = "live-model"))]
fn parse_loopback_url(url: &str) -> Result<(String, u16, String)> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| Error::new("PROVIDER_ENDPOINT"))?;
    let (authority, path) = if let Some((authority, path)) = rest.split_once('/') {
        (authority, format!("/{path}"))
    } else {
        (rest, "/".to_string())
    };
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| Error::new("PROVIDER_ENDPOINT"))?;
    if host != "127.0.0.1" && host != "localhost" {
        return Err(Error::new("PROVIDER_ENDPOINT"));
    }
    let port = port.parse().map_err(|_| Error::new("PROVIDER_ENDPOINT"))?;
    Ok((host.into(), port, path))
}

fn parse_usage(value: Option<&Value>) -> Result<ProviderUsage> {
    let Some(object) = value.and_then(Value::as_object) else {
        return Ok(ProviderUsage::default());
    };
    let input_total = object.get("prompt_tokens").and_then(Value::as_u64);
    let completion_total = object.get("completion_tokens").and_then(Value::as_u64);
    let reasoning_subset = object
        .get("completion_tokens_details")
        .and_then(|v| v.get("reasoning_tokens"))
        .and_then(Value::as_u64);
    let cached_input = [
        object
            .get("prompt_tokens_details")
            .and_then(|v| v.get("cached_tokens")),
        object.get("cached_tokens"),
        object.get("cache_read_input_tokens"),
        object.get("prompt_cache_hit_tokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_u64);
    Ok(ProviderUsage {
        input_total,
        completion_total,
        reasoning_subset,
        cached_input,
        cache_miss_input: object
            .get("prompt_cache_miss_tokens")
            .or_else(|| object.get("cache_miss_input_tokens"))
            .and_then(Value::as_u64),
        cache_write_input: object
            .get("cache_creation_input_tokens")
            .or_else(|| object.get("prompt_cache_write_tokens"))
            .and_then(Value::as_u64),
        estimated: false,
    })
}

fn is_json_content_type(value: &str) -> bool {
    value
        .split(';')
        .next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

fn has_duplicate_object_key(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut stack: Vec<std::collections::HashSet<String>> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '{' => stack.push(std::collections::HashSet::new()),
            '}' => {
                stack.pop();
            }
            '"' if !stack.is_empty() => {
                let start = i + 1;
                i = start;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i >= chars.len() {
                    return true;
                }
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < chars.len() && chars[j] == ':' {
                    let quoted: String = chars[start - 1..=i].iter().collect();
                    let Ok(key) = serde_json::from_str::<String>(&quoted) else {
                        return true;
                    };
                    if let Some(keys) = stack.last_mut()
                        && !keys.insert(key)
                    {
                        return true;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod cache_usage_tests {
    use super::*;

    #[test]
    fn rejects_escaped_duplicate_keys_and_invalid_completion_content() {
        assert!(has_duplicate_object_key(br#"{"model":1,"\u006dodel":2}"#));
        assert!(has_duplicate_object_key(br#"{"outer":{"id":1,"id":2}}"#));
        assert!(!has_duplicate_object_key(br#"{"a":{"id":1},"b":{"id":2}}"#));
        assert!(is_json_content_type("Application/JSON; charset=utf-8"));
        assert!(!is_json_content_type("application/json-seq"));

        for message in [
            serde_json::json!({"role":"user","content":"{}"}),
            serde_json::json!({"role":"assistant","content":"  "}),
            serde_json::json!({"role":"assistant","content":"{}","function_call":{}}),
        ] {
            let choice = serde_json::json!({"message": message});
            assert!(response_content(&choice).is_err());
        }
        let choice = serde_json::json!({"message":{"role":"assistant","content":"{}"}});
        assert_eq!(response_content(&choice).unwrap(), "{}");
    }

    #[test]
    fn responses_rejects_incomplete_refusal_and_tool_output() {
        let body = serde_json::json!({
            "object": "response",
            "status": "completed",
            "output": [{"type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": "{}"}]}]
        });
        assert_eq!(decode_responses_text(&body).unwrap(), "{}");
        let mut incomplete = body.clone();
        incomplete["status"] = serde_json::json!("incomplete");
        assert!(decode_responses_text(&incomplete).is_err());
        let mut refusal = body.clone();
        refusal["output"][0]["content"][0]["type"] = serde_json::json!("refusal");
        assert!(decode_responses_text(&refusal).is_err());
        let mut tool = body.clone();
        tool["output"][0]["type"] = serde_json::json!("function_call");
        assert!(decode_responses_text(&tool).is_err());
        let mut ambiguous = body.clone();
        ambiguous["output"]
            .as_array_mut()
            .unwrap()
            .push(body["output"][0].clone());
        assert!(decode_responses_text(&ambiguous).is_err());

        let usage = serde_json::json!({
            "input_tokens": 100,
            "output_tokens": 20,
            "input_tokens_details": {"cached_tokens": 10},
            "output_tokens_details": {"reasoning_tokens": 5}
        });
        let parsed = parse_responses_usage(Some(&usage)).unwrap();
        assert_eq!(parsed.input_total, Some(100));
        assert_eq!(parsed.cached_input, Some(10));
        assert_eq!(parsed.completion_total, Some(20));
        assert_eq!(parsed.reasoning_subset, Some(5));
        assert_eq!(parsed.visible_output(), Some(15));
        assert_eq!(
            parse_responses_usage(None).unwrap(),
            ProviderUsage::default()
        );
        let mut impossible = usage;
        impossible["output_tokens_details"]["reasoning_tokens"] = serde_json::json!(21);
        assert!(parse_responses_usage(Some(&impossible)).is_err());
    }

    #[test]
    fn anthropic_rejects_non_text_and_non_stop_responses() {
        let body = serde_json::json!({
            "type":"message",
            "role":"assistant",
            "stop_reason":"end_turn",
            "content":[{"type":"text","text":"{}"}]
        });
        assert_eq!(decode_anthropic_text(&body).unwrap(), "{}");
        let mut truncated = body.clone();
        truncated["stop_reason"] = serde_json::json!("max_tokens");
        assert!(decode_anthropic_text(&truncated).is_err());
        let mut tool = body.clone();
        tool["content"][0]["type"] = serde_json::json!("tool_use");
        assert!(decode_anthropic_text(&tool).is_err());
        let mut empty = body;
        empty["content"][0]["text"] = serde_json::json!(" ");
        assert!(decode_anthropic_text(&empty).is_err());
    }

    #[test]
    fn anthropic_usage_keeps_missing_counts_unknown() {
        let mut usage = serde_json::json!({
            "input_tokens": 10,
            "output_tokens": 20,
            "cache_read_input_tokens": 30,
            "cache_creation_input_tokens": 40
        });
        let parsed = parse_anthropic_usage(Some(&usage)).unwrap();
        assert_eq!(parsed.input_total, Some(80));
        assert_eq!(parsed.completion_total, Some(20));
        assert_eq!(parsed.cache_miss_input, Some(10));
        assert_eq!(parsed.cached_input, Some(30));
        assert_eq!(parsed.cache_write_input, Some(40));
        usage
            .as_object_mut()
            .unwrap()
            .remove("cache_creation_input_tokens");
        let parsed = parse_anthropic_usage(Some(&usage)).unwrap();
        assert_eq!(parsed.input_total, None);
        assert_eq!(parsed.cache_write_input, None);
        usage["input_tokens"] = serde_json::json!(u64::MAX);
        usage["cache_creation_input_tokens"] = serde_json::json!(1);
        assert!(parse_anthropic_usage(Some(&usage)).is_err());
    }

    #[test]
    fn gemini_rejects_ambiguous_candidates_and_excludes_thoughts() {
        let body = serde_json::json!({
            "candidates": [{
                "finishReason":"STOP",
                "content":{"role":"model","parts":[
                    {"text":"private reasoning","thought":true},
                    {"text":"{}","thoughtSignature":"opaque"}
                ]}
            }]
        });
        assert_eq!(decode_gemini_text(&body).unwrap(), "{}");
        let mut invalid = body.clone();
        invalid["candidates"][0]["finishReason"] = serde_json::json!("MAX_TOKENS");
        assert!(decode_gemini_text(&invalid).is_err());
        let mut invalid = body.clone();
        invalid["candidates"][0]["content"]["parts"][1]["functionCall"] = serde_json::json!({});
        assert!(decode_gemini_text(&invalid).is_err());
        let mut invalid = body.clone();
        invalid["candidates"]
            .as_array_mut()
            .unwrap()
            .push(body["candidates"][0].clone());
        assert!(decode_gemini_text(&invalid).is_err());
    }

    #[test]
    fn gemini_usage_separates_prompt_and_reasoning() {
        let mut usage = serde_json::json!({
            "promptTokenCount":100,
            "cachedContentTokenCount":10,
            "candidatesTokenCount":20,
            "thoughtsTokenCount":5,
            "totalTokenCount":125
        });
        let parsed = parse_gemini_usage(Some(&usage)).unwrap();
        assert_eq!(parsed.input_total, Some(100));
        assert_eq!(parsed.cached_input, Some(10));
        assert_eq!(parsed.completion_total, Some(25));
        assert_eq!(parsed.reasoning_subset, Some(5));
        assert_eq!(parsed.visible_output(), Some(20));
        usage["totalTokenCount"] = serde_json::json!(124);
        assert!(parse_gemini_usage(Some(&usage)).is_err());
    }

    #[cfg(feature = "live-model")]
    #[test]
    fn configured_authentication_emits_only_selected_header() {
        use crate::provider::ProviderAuthentication;
        let client = Client::new();
        for (auth, expected, value) in [
            (
                ProviderAuthentication::Bearer,
                "authorization",
                "Bearer test-key",
            ),
            (ProviderAuthentication::XApiKey, "x-api-key", "test-key"),
            (
                ProviderAuthentication::GoogleApiKey,
                "x-goog-api-key",
                "test-key",
            ),
        ] {
            let request =
                apply_provider_auth(client.post("http://127.0.0.1:1"), auth, "test-key")
                    .unwrap()
                    .build()
                    .unwrap();
            for name in ["authorization", "x-api-key", "x-goog-api-key"] {
                if name == expected {
                    assert_eq!(request.headers()[name], value);
                    assert!(request.headers()[name].is_sensitive());
                } else {
                    assert!(!request.headers().contains_key(name));
                }
            }
        }
    }

    #[test]
    fn catalogs_preserve_model_ids_and_report_pagination() {
        let chat = serde_json::json!({"data":[{"id":"a"},{"id":"b"}]});
        let page = parse_model_catalog(ProviderProtocol::ChatCompletions, &chat).unwrap();
        assert_eq!(page["models"][1]["id"], "b");
        assert_eq!(page["complete"], true);
        let anthropic = serde_json::json!({
            "data":[{"id":"claude","display_name":"Claude"}],
            "has_more":true,
            "last_id":"claude"
        });
        let page = parse_model_catalog(ProviderProtocol::AnthropicMessages, &anthropic).unwrap();
        assert_eq!(page["next_cursor"], "claude");
        assert_eq!(page["complete"], false);
        let gemini = serde_json::json!({
            "models":[{"name":"models/gemini","supportedGenerationMethods":["generateContent"]}],
            "nextPageToken":"page-2"
        });
        let page = parse_model_catalog(ProviderProtocol::GeminiGenerateContent, &gemini).unwrap();
        assert_eq!(page["models"][0]["id"], "gemini");
        assert_eq!(page["models"][0]["supports_generate_content"], true);
        assert_eq!(page["next_cursor"], "page-2");
        let duplicate = serde_json::json!({"data":[{"id":"a"},{"id":"a"}]});
        assert!(parse_model_catalog(ProviderProtocol::ChatCompletions, &duplicate).is_err());
    }

    #[test]
    fn preserves_workbuddy_cache_read_miss_and_write_counters() {
        let value = serde_json::json!({
            "prompt_tokens": 100,
            "completion_tokens": 7,
            "cached_tokens": 64,
            "cache_read_input_tokens": 64,
            "prompt_cache_hit_tokens": 64,
            "prompt_cache_miss_tokens": 36,
            "cache_creation_input_tokens": 0,
            "prompt_cache_write_tokens": 0
        });
        let usage = parse_usage(Some(&value)).unwrap();
        assert_eq!(usage.cached_input, Some(64));
        assert_eq!(usage.cache_miss_input, Some(36));
        assert_eq!(usage.cache_write_input, Some(0));
    }
}
