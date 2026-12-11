//! Non-streaming provider transport and read-only model catalog discovery.
//! Inference has one permit-bound send path, with no redirect, proxy, cookie,
//! tool, or implicit retry path.

use crate::provider::{
    CancellationToken, ModelRequest, ModelTransport, ProviderInvocationContext, ProviderPermit,
    ProviderProfile, ProviderProtocol, ProviderResult, ProviderSendReservation, ProviderUsage,
    ResponseCaptureSink, TransportResponseCapture,
};
use crate::provider_admission_ledger::AdmissionLedger;
use crate::provider_live_admission::AdmissionAttempt;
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

enum ResponseLabelPolicy {
    Strict,
    #[cfg(feature = "live-model")]
    Product,
    #[cfg(feature = "live-model")]
    Research,
    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    FrozenResearch(crate::research_vertical_slice::FrozenResearchResponseLabel),
}

impl ResponseLabelPolicy {
    fn approved_alias<'a>(&'a self, _profile: &'a ProviderProfile) -> Option<&'a str> {
        match self {
            Self::Strict => None,
            #[cfg(feature = "live-model")]
            Self::Product => _profile.product_response_model_alias(),
            #[cfg(feature = "live-model")]
            Self::Research => _profile.research_response_model_alias(),
            #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
            Self::FrozenResearch(label)
                if _profile.protocol() == ProviderProtocol::ChatCompletions
                    && is_loopback_endpoint(&_profile.endpoint_url) =>
            {
                label.for_requested_model(&_profile.requested_model)
            }
            #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
            Self::FrozenResearch(_) => None,
        }
    }
}

pub struct HttpModelTransport {
    profile: ProviderProfile,
    credential: Option<String>,
    last_diagnostics: Arc<Mutex<Option<ProviderResponseDiagnostics>>>,
    response_label_policy: ResponseLabelPolicy,
}

impl HttpModelTransport {
    pub fn new(profile: ProviderProfile) -> Self {
        Self {
            profile,
            credential: None,
            last_diagnostics: Arc::new(Mutex::new(None)),
            response_label_policy: ResponseLabelPolicy::Strict,
        }
    }

    #[cfg(feature = "live-model")]
    pub fn new_with_credential(profile: ProviderProfile, credential: String) -> Self {
        Self {
            profile,
            credential: Some(credential),
            last_diagnostics: Arc::new(Mutex::new(None)),
            response_label_policy: ResponseLabelPolicy::Strict,
        }
    }

    #[cfg(feature = "live-model")]
    pub(crate) fn new_with_product_credential(
        profile: ProviderProfile,
        credential: String,
    ) -> Self {
        let mut transport = Self::new_with_credential(profile, credential);
        transport.response_label_policy = ResponseLabelPolicy::Product;
        transport
    }

    #[cfg(feature = "live-model")]
    pub fn new_with_research_label_variant(profile: ProviderProfile, credential: String) -> Self {
        let mut transport = Self::new_with_credential(profile, credential);
        transport.response_label_policy = ResponseLabelPolicy::Research;
        transport
    }

    #[cfg(feature = "live-model")]
    pub fn new_with_approved_research_label_variant(
        profile: ProviderProfile,
        credential: String,
        response_model_alias: &str,
    ) -> Self {
        if profile.research_response_model_alias() == Some(response_model_alias) {
            Self::new_with_research_label_variant(profile, credential)
        } else {
            Self::new_with_credential(profile, credential)
        }
    }

    #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
    pub(crate) fn new_with_frozen_research_label(
        profile: ProviderProfile,
        credential: String,
        label: crate::research_vertical_slice::FrozenResearchResponseLabel,
    ) -> Self {
        let mut transport = Self::new_with_credential(profile, credential);
        transport.response_label_policy = ResponseLabelPolicy::FrozenResearch(label);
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
    pub fn invoke_admitted_request(
        &self,
        ledger: &AdmissionLedger,
        attempt: &AdmissionAttempt,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        crate::provider_live_admission::invoke_admitted_request(
            ledger, attempt, permit, request, context, self, cancel,
        )
    }

    /// B03J's only live transport entry.  The capture sink stays below the
    /// G2 reservation/send fence so raw response bytes are persisted before
    /// provider-envelope interpretation without creating a second admission
    /// path.
    #[cfg(feature = "research-pilot")]
    pub fn invoke_admitted_request_with_response_capture(
        &self,
        ledger: &AdmissionLedger,
        attempt: &AdmissionAttempt,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        cancel: &CancellationToken,
        sink: &mut dyn ResponseCaptureSink,
    ) -> Result<ProviderResult> {
        crate::provider_live_admission::invoke_admitted_request_with_response_capture(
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
                &self.response_label_policy,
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
            let (host, address, path) = parse_loopback_url(&permit.endpoint_url)?;
            let port = address.port();
            // One absolute deadline covers the connect, the raw send and the
            // response read.  It starts before the connect so a peer cannot
            // extend the exchange by renewing a per-call socket timeout with
            // partial progress.
            let started = std::time::Instant::now();
            let deadline = started + LOOPBACK_EXCHANGE_BUDGET;
            let mut stream = TcpStream::connect_timeout(&address, LOOPBACK_CONNECT_TIMEOUT)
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
            write_loopback_request(
                &mut stream,
                &[head.as_bytes(), request.body.as_slice()],
                cancel,
                deadline,
                &SystemClock,
            )?;
            let raw = read_loopback_response(
                &mut stream,
                self.profile.limits.max_response_bytes as usize,
                cancel,
                deadline,
            )?;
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
            let body = &raw[split + 4..];
            validate_loopback_response_framing(&header, body.len())?;
            if body.len() > self.profile.limits.max_response_bytes as usize {
                return Err(Error::new("RESPONSE_TOO_LARGE"));
            }
            let capture = TransportResponseCapture::new(
                reservation.call_id(),
                &request.request_digest,
                status,
                &content_type,
                body.to_vec(),
            );
            sink.capture_response_body(&capture)?;
            if cancel.is_cancelled() {
                return classify_and_error(sink, &capture, "CANCELLED");
            }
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
                &self.response_label_policy,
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

#[cfg(not(feature = "live-model"))]
fn validate_loopback_response_framing(header: &str, received_bytes: usize) -> Result<()> {
    let mut length = None;
    for (name, value) in header
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
    {
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        if name.eq_ignore_ascii_case("content-length") {
            let value = value.trim();
            if length.is_some() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
            }
            length = Some(
                value
                    .parse::<usize>()
                    .map_err(|_| Error::new("INVALID_PROVIDER_RESPONSE"))?,
            );
        }
    }
    if length.is_some_and(|declared| declared != received_bytes) {
        return Err(Error::new("PROVIDER_TRANSPORT"));
    }
    Ok(())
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
    response_label_policy: &ResponseLabelPolicy,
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
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .http1_only()
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    let mut builder = client
        .post(&permit.endpoint_url)
        .header("Content-Type", "application/json")
        .body(request.body.clone());
    if profile.protocol() == ProviderProtocol::AnthropicMessages {
        builder = builder.header("anthropic-version", "2023-06-01");
    }
    if let Some(nonce) = &permit.test_permit_nonce {
        builder = builder.header("X-WP4AB-Test-Nonce", nonce);
    } else if let Some(credential) = credential
        && let Some((name, value)) = provider_auth_header(auth, &credential)?
    {
        builder = builder.header(name, value);
    }
    let outgoing = builder
        .build()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    if cancel.is_cancelled() {
        return Err(Error::new("CANCELLED"));
    }
    reservation.consume_for_request(&request.request_digest)?;
    sink.transport_started()?;

    let cancel_exchange = cancel.clone();
    // Isolate the I/O runtime from sync callers that already own a runtime.
    // Join the worker so cancellation closes this local exchange before return.
    let worker = std::thread::Builder::new()
        .spawn(move || {
            let result = runtime.block_on(async {
                let mut exchange =
                    std::pin::pin!(read_provider_exchange(client, outgoing, max_response_bytes,));
                loop {
                    if cancel_exchange.is_cancelled() {
                        return Err(Error::new("CANCELLED"));
                    }
                    if let Ok(result) =
                        tokio::time::timeout(Duration::from_millis(25), exchange.as_mut()).await
                    {
                        return result;
                    }
                }
            });
            // A blocking system DNS lookup may finish independently. The
            // exchange future and runtime I/O driver have no surviving POST.
            runtime.shutdown_background();
            result
        })
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    let exchange = worker
        .join()
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    let (status, content_type, body) = match exchange {
        Err(_) if cancel.is_cancelled() => return Err(Error::new("CANCELLED")),
        exchange => exchange?,
    };
    let capture = TransportResponseCapture::new(
        reservation.call_id(),
        &request.request_digest,
        status,
        &content_type,
        body.clone(),
    );
    sink.capture_response_body(&capture)?;
    if cancel.is_cancelled() {
        return classify_and_error(sink, &capture, "CANCELLED");
    }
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
        response_label_policy,
        started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        cancel,
        sink,
    )
}

#[cfg(feature = "live-model")]
async fn read_provider_exchange(
    client: reqwest::Client,
    request: reqwest::Request,
    max_response_bytes: usize,
) -> Result<(u16, String, Vec<u8>)> {
    let transport_error = |_| Error::new("PROVIDER_TRANSPORT");
    let mut response = client.execute(request).await.map_err(transport_error)?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let too_large = || Error::new("RESPONSE_TOO_LARGE");
    if response
        .content_length()
        .is_some_and(|length| length > max_response_bytes as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if chunk.len() > max_response_bytes - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, content_type, body))
}

#[cfg(feature = "live-model")]
fn provider_auth_header(
    auth: crate::provider::ProviderAuthentication,
    credential: &str,
) -> Result<Option<(&'static str, reqwest::header::HeaderValue)>> {
    use crate::provider::ProviderAuthentication;
    let (name, value) = match auth {
        ProviderAuthentication::Bearer => ("authorization", format!("Bearer {credential}")),
        ProviderAuthentication::XApiKey => ("x-api-key", credential.to_owned()),
        ProviderAuthentication::GoogleApiKey => ("x-goog-api-key", credential.to_owned()),
        ProviderAuthentication::NoneLoopback => return Ok(None),
    };
    let mut value = reqwest::header::HeaderValue::from_str(&value)
        .map_err(|_| Error::new("CREDENTIAL_UNAVAILABLE"))?;
    value.set_sensitive(true);
    Ok(Some((name, value)))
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
    let endpoint =
        reqwest::Url::parse(&profile.endpoint_url).map_err(|_| Error::new("PROVIDER_ENDPOINT"))?;
    let protocol = profile.protocol();
    let mut url = if let Some(url) = models_url {
        validate_http_endpoint(url)?;
        reqwest::Url::parse(url).map_err(|_| Error::new("PROVIDER_ENDPOINT"))?
    } else {
        let prefix = match protocol {
            ProviderProtocol::ChatCompletions => endpoint.path().strip_suffix("/chat/completions"),
            ProviderProtocol::OpenAiResponses => endpoint.path().strip_suffix("/responses"),
            ProviderProtocol::AnthropicMessages => endpoint.path().strip_suffix("/messages"),
            ProviderProtocol::GeminiGenerateContent => endpoint
                .path()
                .rsplit_once("/models/")
                .map(|(prefix, _)| prefix),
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
        if let Some((name, value)) = provider_auth_header(auth, &credential)? {
            request = request.header(name, value);
        }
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
        let display_name = row[if gemini {
            "displayName"
        } else {
            "display_name"
        }]
        .as_str();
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
    response_label_policy: &ResponseLabelPolicy,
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
    let label_variant = request.model == profile.requested_model
        && response_label_policy.approved_alias(profile) == Some(model);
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
    if cancel.is_cancelled() {
        return classify_and_error(sink, capture, "CANCELLED");
    }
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
    if choice["finish_reason"].as_str() != Some("stop")
        || choice
            .get("index")
            .is_some_and(|index| index.as_u64() != Some(0))
        || !value["error"].is_null()
    {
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
    {
        return Err(invalid());
    }

    // When the prompt count is absent, the aggregate itself still bounds
    // output. Subtracting nothing does not imply that the actual prompt was zero.
    let output_bound = total
        .map(|total| {
            total
                .checked_sub(input_total.unwrap_or(0))
                .ok_or_else(invalid)
        })
        .transpose()?;
    if reasoning_subset
        .zip(output_bound)
        .is_some_and(|(reasoning, bound)| reasoning > bound)
    {
        return Err(invalid());
    }
    let (completion_total, reported_visible_output) = match (candidates, reasoning_subset) {
        (Some(visible), Some(reasoning)) => {
            let completion = visible.checked_add(reasoning).ok_or_else(invalid)?;
            if output_bound.is_some_and(|bound| {
                completion > bound || (input_total.is_some() && completion != bound)
            }) {
                return Err(invalid());
            }
            (Some(completion), None)
        }
        (Some(visible), None) if output_bound.is_none_or(|bound| visible <= bound) => {
            // Keep the directly reported visible count. As before, a
            // completion total is known only when all non-prompt tokens are
            // accounted for, and the reasoning count remains unreported.
            let completion =
                output_bound.filter(|bound| input_total.is_some() && visible == *bound);
            (completion, Some(visible))
        }
        _ => (None, None),
    };
    Ok(ProviderUsage {
        input_total,
        completion_total,
        reasoning_subset,
        reported_visible_output,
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
        response_body_sha256: format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(body))),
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
fn parse_loopback_url(url: &str) -> Result<(&str, std::net::SocketAddr, String)> {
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
    // Bind both supported fixture spellings to literal IPv4 loopback; never
    // give an accepted authority to DNS or connect to a different interface.
    Ok((host, (std::net::Ipv4Addr::LOCALHOST, port).into(), path))
}

/// Absolute budget for one complete loopback exchange, measured from before the
/// connect and shared by the raw send and the response read.  The raw adapter
/// only ever talks to a test-owned loopback fixture, so a peer that stalls or
/// trickles bytes must end as a transport error: the per-call socket timeouts
/// below bound a single call, not the exchange, because every partial transfer
/// renews them.
#[cfg(not(feature = "live-model"))]
const LOOPBACK_EXCHANGE_BUDGET: Duration = Duration::from_secs(30);

/// Per-call connect timeout.  The exchange budget starts before the connect, so
/// a slow connect eats into the remaining send and read budget.
#[cfg(not(feature = "live-model"))]
const LOOPBACK_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Per-call read timeout.  `read_loopback_response` retries it until the
/// exchange deadline, so it only decides how quickly a cancellation or the
/// deadline is observed.
#[cfg(not(feature = "live-model"))]
const LOOPBACK_READ_TIMEOUT: Duration = Duration::from_millis(100);

/// Per-call write timeout.  A send times out only when the peer stopped
/// draining the socket, and the exchange deadline bounds the send regardless of
/// how much partial progress the peer allows.
#[cfg(not(feature = "live-model"))]
const LOOPBACK_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// One write-only byte sink for a loopback request.
///
/// The adapter's only production sink is `TcpStream`.  Tests inject a scripted
/// sink so the send loop's partial-progress and deadline accounting is observed
/// with an exact byte count, instead of depending on how much of a request the
/// kernel buffers before a deadline.
#[cfg(not(feature = "live-model"))]
trait LoopbackByteSink {
    fn set_write_timeout(&mut self, timeout: Duration) -> std::io::Result<()>;
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize>;
}

#[cfg(not(feature = "live-model"))]
impl LoopbackByteSink for TcpStream {
    fn set_write_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        TcpStream::set_write_timeout(self, Some(timeout))
    }

    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        std::io::Write::write(self, buffer)
    }
}

/// Monotonic time source for one loopback exchange.
///
/// Production always reads `Instant::now`.  Tests inject a scripted clock that
/// advances only when the scripted sink accepts bytes, so a budget violation is
/// deterministic instead of a race against real time and socket buffering.
#[cfg(not(feature = "live-model"))]
trait ExchangeClock {
    fn now(&self) -> std::time::Instant;
}

#[cfg(not(feature = "live-model"))]
struct SystemClock;

#[cfg(not(feature = "live-model"))]
impl ExchangeClock for SystemClock {
    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

/// Send the complete raw request within the absolute `deadline`.
///
/// `write_all` is deliberately not used: it retries every partial write, so
/// each sign of progress renews the per-call socket timeout and a peer that
/// drains slowly can hold the adapter indefinitely.  This loop advances only by
/// the byte count the sink reports and re-checks cancellation and the exchange
/// deadline before every call, so partial progress cannot extend the exchange.
///
/// A timed-out blocking write reports through the per-call timeout without a
/// usable byte count, so the request is not resumed from an intermediate
/// offset: it ends as `PROVIDER_TRANSPORT` instead of risking a duplicated
/// prefix.  Cancellation still wins, because it is the caller's decision rather
/// than a transport condition.
///
/// The last write of a send can still complete inside its own per-call timeout
/// after the exchange deadline has passed.  That final partial progress must not
/// be reported as a delivered request, so the deadline is re-checked once every
/// part is written; the response read repeats the check, and failing here keeps
/// the send loop responsible for its own budget.
#[cfg(not(feature = "live-model"))]
fn write_loopback_request(
    sink: &mut impl LoopbackByteSink,
    parts: &[&[u8]],
    cancel: &CancellationToken,
    deadline: std::time::Instant,
    clock: &impl ExchangeClock,
) -> Result<()> {
    for part in parts {
        let mut written = 0;
        while written < part.len() {
            if cancel.is_cancelled() {
                return Err(Error::new("CANCELLED"));
            }
            let remaining = deadline.saturating_duration_since(clock.now());
            if remaining.is_zero() {
                return Err(Error::new("PROVIDER_TRANSPORT"));
            }
            sink.set_write_timeout(LOOPBACK_WRITE_TIMEOUT.min(remaining))
                .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
            match sink.write(&part[written..]) {
                // Explicit progress accounting: a zero-length write on a
                // non-empty buffer means the peer can no longer receive.
                Ok(0) => return Err(Error::new("PROVIDER_TRANSPORT")),
                Ok(count) => written += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    return Err(if cancel.is_cancelled() {
                        Error::new("CANCELLED")
                    } else {
                        Error::new("PROVIDER_TRANSPORT")
                    });
                }
                Err(_) => return Err(Error::new("PROVIDER_TRANSPORT")),
            }
        }
    }
    // Cancellation keeps precedence over the transport deadline after the last
    // byte, as it does inside the loop.
    if cancel.is_cancelled() {
        return Err(Error::new("CANCELLED"));
    }
    if clock.now() >= deadline {
        return Err(Error::new("PROVIDER_TRANSPORT"));
    }
    Ok(())
}

/// Read one raw HTTP response from the loopback fixture.
///
/// `Ok(0)` (peer closed) ends the read and returns the bytes received so far,
/// which keeps the existing EOF behaviour for truncated responses.  A
/// cancellation or the absolute `deadline` ends the read without waiting for
/// the peer.  `TimedOut` (Windows read timeout) and `WouldBlock` (Unix or a
/// non-blocking stream) are retried until the deadline, so a slow writer is
/// tolerated while a stalled one cannot block the caller forever.
#[cfg(not(feature = "live-model"))]
fn read_loopback_response(
    stream: &mut TcpStream,
    max_response_bytes: usize,
    cancel: &CancellationToken,
    deadline: std::time::Instant,
) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut header_end = None;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::new("CANCELLED"));
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(Error::new("PROVIDER_TRANSPORT"));
        }
        stream
            .set_read_timeout(Some(LOOPBACK_READ_TIMEOUT.min(remaining)))
            .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(raw),
            Ok(read) => {
                raw.extend_from_slice(&buffer[..read]);
                if header_end.is_none() {
                    header_end = raw.windows(4).position(|w| w == b"\r\n\r\n");
                }
                if let Some(split) = header_end {
                    let body_len = raw.len().saturating_sub(split + 4);
                    if body_len > max_response_bytes {
                        return Err(Error::new("RESPONSE_TOO_LARGE"));
                    }
                }
                if raw.len() > max_response_bytes + 64 * 1024 {
                    return Err(Error::new("RESPONSE_TOO_LARGE"));
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return Err(Error::new("PROVIDER_TRANSPORT")),
        }
    }
}

#[cfg(all(test, not(feature = "live-model")))]
mod loopback_transport_tests {
    use super::{
        CancellationToken, ExchangeClock, LoopbackByteSink, SystemClock, TcpStream,
        read_loopback_response, write_loopback_request,
    };
    use std::cell::Cell;
    use std::io::{ErrorKind, Read, Write};
    use std::time::{Duration, Instant};

    /// Budget for one fixture connection or accept, so a stalled endpoint fails
    /// the test instead of hanging the binary.
    const FIXTURE_TIMEOUT: Duration = Duration::from_secs(5);
    /// Per-call socket timeout for the fixture's own raw operations.
    const FIXTURE_IO_TIMEOUT: Duration = Duration::from_millis(100);

    #[test]
    fn both_fixture_authorities_resolve_to_the_same_literal_socket_address() {
        for host in ["localhost", "127.0.0.1"] {
            let url = format!("http://{host}:4321/probe");
            let (header_host, address, path) = super::parse_loopback_url(&url).unwrap();
            assert_eq!(header_host, host);
            assert_eq!(address, (std::net::Ipv4Addr::LOCALHOST, 4321).into());
            assert_eq!(path, "/probe");
        }
    }

    fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let address = listener.local_addr().expect("listener address");
        let client =
            TcpStream::connect_timeout(&address, FIXTURE_TIMEOUT).expect("loopback client");
        let deadline = Instant::now() + FIXTURE_TIMEOUT;
        let server = loop {
            match listener.accept() {
                Ok((server, _)) => break server,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "loopback accept timed out");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("loopback accept failed: {error}"),
            }
        };
        for stream in [&client, &server] {
            stream
                .set_read_timeout(Some(FIXTURE_IO_TIMEOUT))
                .expect("read timeout");
            stream
                .set_write_timeout(Some(FIXTURE_IO_TIMEOUT))
                .expect("write timeout");
        }
        (client, server)
    }

    fn uncancelled() -> CancellationToken {
        CancellationToken::new()
    }

    /// Clock for the scripted send tests.  It advances only when the scripted
    /// sink accepts bytes, so the send loop observes an exact budget instead of
    /// racing real time and kernel buffering.
    struct ScriptedClock {
        started: Instant,
        offset: Cell<Duration>,
    }

    impl ScriptedClock {
        fn new() -> Self {
            Self {
                started: Instant::now(),
                offset: Cell::new(Duration::ZERO),
            }
        }

        fn advance(&self, delta: Duration) {
            self.offset.set(self.offset.get() + delta);
        }
    }

    impl ExchangeClock for ScriptedClock {
        fn now(&self) -> Instant {
            self.started + self.offset.get()
        }
    }

    /// Sink that accepts at most `chunk` bytes per write call and charges
    /// `advance_per_write` to the clock, so progress and elapsed budget stay in
    /// lockstep and the partial-progress path is reached with an exact count.
    struct ScriptedSink<'a> {
        clock: &'a ScriptedClock,
        chunk: usize,
        advance_per_write: Duration,
        cancel_after_first_write: Option<CancellationToken>,
        written: usize,
        calls: usize,
    }

    impl<'a> ScriptedSink<'a> {
        fn new(clock: &'a ScriptedClock, chunk: usize, advance_per_write: Duration) -> Self {
            Self {
                clock,
                chunk,
                advance_per_write,
                cancel_after_first_write: None,
                written: 0,
                calls: 0,
            }
        }

        /// Cancel the caller's token once the sink has accepted bytes, which
        /// models a caller that withdraws the request mid-send.
        fn cancelling_after_first_write(mut self, cancel: CancellationToken) -> Self {
            self.cancel_after_first_write = Some(cancel);
            self
        }
    }

    impl LoopbackByteSink for ScriptedSink<'_> {
        fn set_write_timeout(&mut self, _timeout: Duration) -> std::io::Result<()> {
            Ok(())
        }

        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            let count = self.chunk.min(buffer.len());
            self.calls += 1;
            self.written += count;
            self.clock.advance(self.advance_per_write);
            if let Some(cancel) = &self.cancel_after_first_write
                && self.calls == 1
            {
                cancel.cancel();
            }
            Ok(count)
        }
    }

    #[test]
    fn valid_json_prefix_cannot_hide_truncated_or_ambiguous_response_framing() {
        use super::validate_loopback_response_framing;
        let header = "HTTP/1.1 200 OK\r\nContent-Length: 4";
        assert!(validate_loopback_response_framing(header, 4).is_ok());
        let truncated = validate_loopback_response_framing(header, 2).unwrap_err();
        assert_eq!(truncated.code(), "PROVIDER_TRANSPORT");
        for extra in ["Content-Length: 4", "Transfer-Encoding: chunked"] {
            let ambiguous =
                validate_loopback_response_framing(&format!("{header}\r\n{extra}"), 4).unwrap_err();
            assert_eq!(ambiguous.code(), "INVALID_PROVIDER_RESPONSE");
        }
    }

    #[test]
    fn stalled_response_is_bounded_by_the_absolute_deadline() {
        let (mut client, mut server) = loopback_pair();
        server
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n")
            .expect("partial header");
        let started = Instant::now();
        let error = read_loopback_response(
            &mut client,
            4096,
            &uncancelled(),
            started + Duration::from_millis(400),
        )
        .expect_err("a stalled peer must not block the caller");
        assert_eq!(error.code(), "PROVIDER_TRANSPORT");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "stalled response outlived the short budget: {:?}",
            started.elapsed()
        );
        // The peer stays open on purpose: only the deadline can end this read.
        drop(server);
    }

    #[test]
    fn would_block_retries_until_bytes_arrive_and_eof_ends_the_read() {
        let (mut client, mut server) = loopback_pair();
        client.set_nonblocking(true).expect("nonblocking client");
        let response =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
                .to_vec();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            server.write_all(&response).expect("response write");
        });
        let raw = read_loopback_response(
            &mut client,
            4096,
            &uncancelled(),
            Instant::now() + Duration::from_secs(5),
        )
        .expect("a slow writer must be tolerated");
        writer.join().expect("writer");
        assert!(raw.starts_with(b"HTTP/1.1 200 OK"));
        assert!(raw.ends_with(b"{}"));
    }

    #[test]
    fn response_cap_and_cancellation_keep_their_error_codes() {
        let (mut client, mut server) = loopback_pair();
        server
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 512\r\n\r\n")
            .expect("header");
        server.write_all(&[b'x'; 512]).expect("body");
        let error = read_loopback_response(
            &mut client,
            64,
            &uncancelled(),
            Instant::now() + Duration::from_secs(5),
        )
        .expect_err("oversized response must be rejected");
        assert_eq!(error.code(), "RESPONSE_TOO_LARGE");
        drop(server);

        let (mut client, _server) = loopback_pair();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = read_loopback_response(
            &mut client,
            4096,
            &cancel,
            Instant::now() + Duration::from_secs(5),
        )
        .expect_err("cancellation must win over the peer");
        assert_eq!(error.code(), "CANCELLED");
    }

    #[test]
    fn request_send_accounts_for_every_reported_byte() {
        let (mut client, mut server) = loopback_pair();
        // The fixture drains in 4 KiB pieces, so one write call may have to wait
        // for the reader to be scheduled.  The bound stays well inside the
        // exchange budget the send loop enforces.
        let head = b"POST /v1/chat/completions HTTP/1.1\r\n\r\n".to_vec();
        let body = vec![b'r'; 64 * 1024];
        let expected = head.len() + body.len();
        let reader = std::thread::spawn(move || {
            let deadline = Instant::now() + FIXTURE_TIMEOUT;
            let mut total = 0;
            let mut buffer = [0_u8; 4096];
            while total < expected && Instant::now() < deadline {
                match server.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => total += count,
                    Err(error)
                        if matches!(
                            error.kind(),
                            ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                        ) => {}
                    Err(_) => break,
                }
            }
            total
        });
        write_loopback_request(
            &mut client,
            &[head.as_slice(), body.as_slice()],
            &uncancelled(),
            Instant::now() + FIXTURE_TIMEOUT,
            &SystemClock,
        )
        .expect("a draining peer must accept the whole request");
        assert_eq!(reader.join().expect("request reader"), expected);
    }

    #[test]
    fn request_send_stops_at_the_deadline_and_keeps_its_error_codes() {
        let (mut client, _server) = loopback_pair();
        let error = write_loopback_request(
            &mut client,
            &[b"unsigned".as_slice()],
            &uncancelled(),
            Instant::now(),
            &SystemClock,
        )
        .expect_err("an exhausted exchange deadline must not write");
        assert_eq!(error.code(), "PROVIDER_TRANSPORT");

        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = write_loopback_request(
            &mut client,
            &[b"unsigned".as_slice()],
            &cancel,
            Instant::now(),
            &SystemClock,
        )
        .expect_err("cancellation must win over the deadline");
        assert_eq!(error.code(), "CANCELLED");
    }

    // Regression: a peer that keeps accepting a little data keeps renewing the
    // per-call write timeout, so only the shared absolute deadline can end the
    // send.  The sink and clock are scripted so this path is reached with an
    // exact byte count: on Windows the kernel can absorb an entire body before a
    // short deadline, which made a real TCP trickle a non-deterministic oracle.
    #[test]
    fn partial_progress_cannot_extend_the_send_past_the_deadline() {
        const BUDGET: Duration = Duration::from_millis(300);
        const CHUNK: usize = 1024;
        const STEP: Duration = Duration::from_millis(100);
        let body = vec![b'x'; 8 * 1024 * 1024];

        let clock = ScriptedClock::new();
        let mut sink = ScriptedSink::new(&clock, CHUNK, STEP);
        let error = write_loopback_request(
            &mut sink,
            &[body.as_slice()],
            &uncancelled(),
            clock.started + BUDGET,
            &clock,
        )
        .expect_err("partial progress must not extend the exchange budget");
        assert_eq!(error.code(), "PROVIDER_TRANSPORT");
        // Three accepted chunks fit in the budget; the next iteration finds it
        // spent and fails before it touches the sink again.
        assert_eq!(sink.calls, 3, "the send must stop at the exchange deadline");
        assert_eq!(sink.written, 3 * CHUNK);
        assert!(sink.written < body.len());

        // Cancellation keeps precedence over the deadline while the send is
        // still progressing inside the budget.
        let clock = ScriptedClock::new();
        let cancel = CancellationToken::new();
        let mut sink = ScriptedSink::new(&clock, CHUNK, Duration::ZERO)
            .cancelling_after_first_write(cancel.clone());
        let error = write_loopback_request(
            &mut sink,
            &[body.as_slice()],
            &cancel,
            clock.started + BUDGET,
            &clock,
        )
        .expect_err("a cancelled send must stop writing");
        assert_eq!(error.code(), "CANCELLED");
        assert_eq!(sink.calls, 1);
    }

    // The last write of a send can complete inside its own per-call timeout
    // after the exchange deadline has passed.  A completed send must not report
    // success past budget, so the deadline is re-checked after the final byte.
    #[test]
    fn completed_send_past_the_deadline_is_not_reported_as_success() {
        const BUDGET: Duration = Duration::from_millis(300);
        let request = b"POST /v1/chat/completions HTTP/1.1\r\n\r\n".to_vec();

        let clock = ScriptedClock::new();
        let mut sink = ScriptedSink::new(&clock, request.len(), BUDGET + Duration::from_millis(1));
        let error = write_loopback_request(
            &mut sink,
            &[request.as_slice()],
            &uncancelled(),
            clock.started + BUDGET,
            &clock,
        )
        .expect_err("a send that completes past the budget must fail closed");
        assert_eq!(error.code(), "PROVIDER_TRANSPORT");
        assert_eq!(
            sink.written,
            request.len(),
            "the deadline check must not shorten an already completed send"
        );

        // Control: the same scripted sink inside the budget reports success, so
        // the rejection above comes from the deadline and not from the script.
        let clock = ScriptedClock::new();
        let mut sink = ScriptedSink::new(&clock, request.len(), Duration::ZERO);
        write_loopback_request(
            &mut sink,
            &[request.as_slice()],
            &uncancelled(),
            clock.started + BUDGET,
            &clock,
        )
        .expect("a send inside the budget must succeed");
        assert_eq!(sink.written, request.len());

        // Cancellation after the last byte wins over the transport deadline,
        // matching the precedence the send loop applies per call.
        let clock = ScriptedClock::new();
        let cancel = CancellationToken::new();
        let mut sink = ScriptedSink::new(&clock, request.len(), Duration::ZERO)
            .cancelling_after_first_write(cancel.clone());
        let error = write_loopback_request(
            &mut sink,
            &[request.as_slice()],
            &cancel,
            clock.started + BUDGET,
            &clock,
        )
        .expect_err("cancellation must win over a completed send");
        assert_eq!(error.code(), "CANCELLED");
    }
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
        reported_visible_output: None,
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
    fn chat_rejects_nonzero_choice_index_and_error_with_completed_text() {
        let valid = serde_json::json!({"choices":[{"index":0,"finish_reason":"stop",
            "message":{"role":"assistant","content":"{}"}}]});
        assert!(decode_chat_text(&valid).is_ok());
        let mut wrong_index = valid.clone();
        wrong_index["choices"][0]["index"] = serde_json::json!(1);
        assert!(decode_chat_text(&wrong_index).is_err());
        let mut conflicting_error = valid;
        conflicting_error["error"] = serde_json::json!({"message":"failed"});
        assert!(decode_chat_text(&conflicting_error).is_err());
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
    fn visible_usage_distinguishes_missing_zero_and_reported_counts() {
        let mut usage = serde_json::json!({"completion_tokens": 21});
        let unknown = parse_usage(Some(&usage)).unwrap();
        assert_eq!(unknown.visible_output(), None);
        let legacy = serde_json::to_value(&unknown).unwrap();
        assert!(legacy.get("reported_visible_output").is_none());
        assert_eq!(
            serde_json::from_value::<ProviderUsage>(legacy).unwrap(),
            unknown
        );
        for (reasoning, visible) in [(0, Some(21)), (7, Some(14)), (22, None)] {
            usage["completion_tokens_details"] = serde_json::json!({"reasoning_tokens": reasoning});
            assert_eq!(parse_usage(Some(&usage)).unwrap().visible_output(), visible);
        }

        // This protocol separately reports the visible candidate count, even
        // when it provides no information about the reasoning subset.
        let direct =
            parse_gemini_usage(Some(&serde_json::json!({"candidatesTokenCount": 17}))).unwrap();
        assert_eq!(direct.reasoning_subset, None);
        assert_eq!(direct.completion_total, None);
        assert_eq!(direct.visible_output(), Some(17));
        let restored: ProviderUsage =
            serde_json::from_value(serde_json::to_value(&direct).unwrap()).unwrap();
        assert_eq!(restored, direct);
    }

    #[test]
    fn gemini_visible_usage_with_missing_thoughts_respects_known_upper_bound() {
        for (usage, expected_completion, expected_visible) in [
            // A candidate count cannot exceed total minus the known prompt.
            (
                serde_json::json!({
                    "promptTokenCount":8, "candidatesTokenCount":9, "totalTokenCount":10
                }),
                None,
                None,
            ),
            // Without a reported prompt, the aggregate is still an upper bound.
            (
                serde_json::json!({"candidatesTokenCount":11, "totalTokenCount":10}),
                None,
                None,
            ),
            // Presence of a null thought count supplies no reasoning information.
            (
                serde_json::json!({
                    "promptTokenCount":8, "candidatesTokenCount":1,
                    "thoughtsTokenCount":null, "totalTokenCount":10
                }),
                None,
                Some(1),
            ),
            // Even an exact fit is not an explicitly reported zero thought count.
            (
                serde_json::json!({
                    "promptTokenCount":8, "candidatesTokenCount":2, "totalTokenCount":10
                }),
                Some(2),
                Some(2),
            ),
            (
                serde_json::json!({"candidatesTokenCount":9, "totalTokenCount":10}),
                None,
                Some(9),
            ),
            (
                serde_json::json!({"candidatesTokenCount":0, "totalTokenCount":0}),
                None,
                Some(0),
            ),
            // No aggregate means there is no bound to contradict the direct report.
            (
                serde_json::json!({"candidatesTokenCount":17}),
                None,
                Some(17),
            ),
            (
                serde_json::json!({"candidatesTokenCount":null, "totalTokenCount":10}),
                None,
                None,
            ),
        ] {
            let parsed = parse_gemini_usage(Some(&usage)).unwrap();
            assert_eq!(parsed.completion_total, expected_completion, "{usage}");
            assert_eq!(parsed.reasoning_subset, None, "{usage}");
            assert_eq!(parsed.visible_output(), expected_visible, "{usage}");
        }
    }

    #[test]
    fn gemini_usage_rejects_invalid_explicit_counts_and_preserves_explicit_zero() {
        let explicit_zero = serde_json::json!({
            "promptTokenCount":8, "candidatesTokenCount":2,
            "thoughtsTokenCount":0, "totalTokenCount":10
        });
        let parsed = parse_gemini_usage(Some(&explicit_zero)).unwrap();
        assert_eq!(parsed.reasoning_subset, Some(0));
        assert_eq!(parsed.completion_total, Some(2));
        assert_eq!(parsed.visible_output(), Some(2));

        for invalid in [
            serde_json::json!({"candidatesTokenCount":-1}),
            serde_json::json!({"thoughtsTokenCount":-1}),
            serde_json::json!({"candidatesTokenCount":1.5}),
            serde_json::json!({"thoughtsTokenCount":11, "totalTokenCount":10}),
            serde_json::json!({"totalTokenCount":"10"}),
            serde_json::json!({"promptTokenCount":11, "totalTokenCount":10}),
            serde_json::json!({"candidatesTokenCount":u64::MAX, "thoughtsTokenCount":1}),
            serde_json::json!({"candidatesTokenCount":9, "thoughtsTokenCount":2, "totalTokenCount":10}),
        ] {
            assert!(parse_gemini_usage(Some(&invalid)).is_err(), "{invalid}");
        }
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
            let (name, header) = provider_auth_header(auth, "test-key").unwrap().unwrap();
            let request = client
                .post("http://127.0.0.1:1")
                .header(name, header)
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
    fn preserves_flat_cache_read_miss_and_write_counters() {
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
