//! Model transport contracts.  A permit is the only path that can authorize
//! credentials or a network request; profiles and approvals are inert data.

use crate::research_domain::{PROVIDER_PROTOCOL_VERSION, ResearchRole};
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderLimits {
    pub max_request_bytes: u64,
    pub max_response_bytes: u64,
    pub max_completion_tokens: u64,
    pub max_calls: u64,
    pub max_cost_micros: Option<u64>,
}

impl Default for ProviderLimits {
    fn default() -> Self {
        Self {
            max_request_bytes: 262_144,
            max_response_bytes: 1_048_576,
            max_completion_tokens: 32768,
            max_calls: 64,
            max_cost_micros: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderProfile {
    pub version: String,
    pub provider_alias: String,
    pub endpoint_url: String,
    pub allowed_model_ids: Vec<String>,
    pub requested_model: String,
    pub credential_env_name: String,
    pub capabilities: Vec<String>,
    pub sampling: Value,
    pub limits: ProviderLimits,
    pub pricing_snapshot_ref: Option<String>,
    #[serde(default)]
    pub test_permit_nonce: Option<String>,
}

/// Wire protocol selected explicitly by the approved profile, never by a model label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderProtocol {
    ChatCompletions,
    OpenAiResponses,
    AnthropicMessages,
    GeminiGenerateContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderAuthentication {
    Bearer,
    XApiKey,
    GoogleApiKey,
    NoneLoopback,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ChatParameterPolicy {
    pub max_completion_tokens: bool,
    pub omit_temperature: bool,
}

impl ProviderProfile {
    pub(crate) fn authentication(&self) -> ProviderAuthentication {
        for capability in &self.capabilities {
            match capability.as_str() {
                "auth_bearer" => return ProviderAuthentication::Bearer,
                "auth_x_api_key" => return ProviderAuthentication::XApiKey,
                "auth_x_goog_api_key" => return ProviderAuthentication::GoogleApiKey,
                "auth_none_loopback" => return ProviderAuthentication::NoneLoopback,
                _ => {}
            }
        }
        match self.protocol() {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                ProviderAuthentication::Bearer
            }
            ProviderProtocol::AnthropicMessages => ProviderAuthentication::XApiKey,
            ProviderProtocol::GeminiGenerateContent => ProviderAuthentication::GoogleApiKey,
        }
    }

    pub(crate) fn chat_parameters(&self) -> ChatParameterPolicy {
        ChatParameterPolicy {
            max_completion_tokens: self
                .capabilities
                .iter()
                .any(|capability| capability == "chat_max_completion_tokens"),
            omit_temperature: self
                .capabilities
                .iter()
                .any(|capability| capability == "chat_omit_temperature"),
        }
    }

    pub(crate) fn product_player_cause_only_v2(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == "product_player_cause_only_v2")
    }

    pub(crate) fn product_player_bound_action_v3(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == "product_player_bound_action_v3")
    }

    pub(crate) fn product_actor_json_object(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == "product_actor_json_object")
    }

    pub(crate) fn product_chat_extensions(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == "product_chat_extensions")
    }

    pub(crate) fn product_response_model_alias(&self) -> Option<&str> {
        self.response_model_alias("product_response_label_alias")
    }

    pub(crate) fn research_response_model_alias(&self) -> Option<&str> {
        self.response_model_alias("research_response_label_alias")
    }

    fn response_model_alias(&self, capability: &str) -> Option<&str> {
        if !self.capabilities.iter().any(|cap| cap == capability)
            || self.protocol() != ProviderProtocol::ChatCompletions
            || !explicit_loopback_url(&self.endpoint_url)
        {
            return None;
        }
        let [first, second] = self.allowed_model_ids.as_slice() else {
            return None;
        };
        let alias = if first == &self.requested_model {
            second
        } else if second == &self.requested_model {
            first
        } else {
            return None;
        };
        (!alias.trim().is_empty() && alias != &self.requested_model).then_some(alias.as_str())
    }

    pub(crate) fn protocol(&self) -> ProviderProtocol {
        if self
            .capabilities
            .iter()
            .any(|c| c == "protocol_openai_responses")
        {
            ProviderProtocol::OpenAiResponses
        } else if self
            .capabilities
            .iter()
            .any(|c| c == "protocol_anthropic_messages")
        {
            ProviderProtocol::AnthropicMessages
        } else if self
            .capabilities
            .iter()
            .any(|c| c == "protocol_gemini_generate_content")
        {
            ProviderProtocol::GeminiGenerateContent
        } else {
            ProviderProtocol::ChatCompletions
        }
    }

    pub fn digest(&self) -> Result<String> {
        let bytes = canonical_json(
            &serde_json::to_value(self).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(bytes))
        ))
    }

    pub fn validate(&self) -> Result<()> {
        let mut protocols = self
            .capabilities
            .iter()
            .filter(|capability| capability.starts_with("protocol_"));
        if let Some(protocol) = protocols.next()
            && (!matches!(
                protocol.as_str(),
                "protocol_openai_chat_completions"
                    | "protocol_openai_responses"
                    | "protocol_anthropic_messages"
                    | "protocol_gemini_generate_content"
            ) || protocols.next().is_some())
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let mut auth = self
            .capabilities
            .iter()
            .filter(|capability| capability.starts_with("auth_"));
        if let Some(method) = auth.next()
            && (!matches!(
                method.as_str(),
                "auth_bearer" | "auth_x_api_key" | "auth_x_goog_api_key" | "auth_none_loopback"
            ) || auth.next().is_some())
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.capabilities.iter().any(|capability| {
            capability.starts_with("chat_")
                && capability != "chat_completions"
                && (!matches!(
                    capability.as_str(),
                    "chat_max_completion_tokens" | "chat_omit_temperature"
                ) || self.protocol() != ProviderProtocol::ChatCompletions)
        }) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.product_player_bound_action_v3() && self.product_player_cause_only_v2() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.product_actor_json_object() && self.protocol() != ProviderProtocol::ChatCompletions
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.product_chat_extensions()
            && (self.protocol() != ProviderProtocol::ChatCompletions
                || self.chat_parameters() != ChatParameterPolicy::default()
                || self.authentication() != ProviderAuthentication::Bearer)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let product_alias = self
            .capabilities
            .iter()
            .any(|cap| cap == "product_response_label_alias");
        let research_alias = self
            .capabilities
            .iter()
            .any(|cap| cap == "research_response_label_alias");
        if (product_alias && self.product_response_model_alias().is_none())
            || (research_alias && self.research_response_model_alias().is_none())
            || (product_alias && research_alias)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.authentication() == ProviderAuthentication::NoneLoopback {
            if !self.credential_env_name.is_empty() || !explicit_loopback_url(&self.endpoint_url) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        } else if self.credential_env_name.trim().is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.protocol() == ProviderProtocol::GeminiGenerateContent
            && !gemini_endpoint_matches_model(&self.endpoint_url, &self.requested_model)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.version != PROVIDER_PROTOCOL_VERSION
            || self.provider_alias.is_empty()
            || self.endpoint_url.is_empty()
            || self.requested_model.is_empty()
            || !self
                .allowed_model_ids
                .iter()
                .any(|id| id == &self.requested_model)
            || self.limits.max_request_bytes == 0
            || self.limits.max_response_bytes == 0
            || self.test_permit_nonce.as_deref().is_some_and(str::is_empty)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

/// No-auth profiles are restricted to explicitly named loopback hosts.
fn explicit_loopback_url(endpoint: &str) -> bool {
    let Some(rest) = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = if let Some((host, port)) = authority.rsplit_once(':') {
        if port.parse::<u16>().is_ok_and(|port| port > 0) {
            host
        } else {
            authority
        }
    } else {
        authority
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

/// The Gemini wire has no model field: bind the model in the approved URL.
fn gemini_endpoint_matches_model(endpoint: &str, model: &str) -> bool {
    !model.is_empty()
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !endpoint.contains('?')
        && !endpoint.contains('#')
        && endpoint.ends_with(&format!("/models/{model}:generateContent"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalLimits {
    pub max_calls: u64,
    pub max_completion_tokens: u64,
}

impl Default for ApprovalLimits {
    fn default() -> Self {
        Self {
            max_calls: 64,
            max_completion_tokens: 4096,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveApproval {
    pub version: String,
    pub approval_id: String,
    pub stage: String,
    pub implementation_manifest_digest: String,
    pub study_manifest_digest: String,
    pub provider_profile_digest: String,
    pub allowed_roles: Vec<ResearchRole>,
    pub allowed_material_digests: Vec<String>,
    pub limits: ApprovalLimits,
    pub valid_until: u64,
    pub user_authorization_evidence_ref: String,
    pub review_attestation_refs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ProviderPermit {
    pub(crate) endpoint_url: String,
    pub(crate) model: String,
    pub(crate) roles: Vec<ResearchRole>,
    bound_role: Option<ResearchRole>,
    pub(crate) limits: ApprovalLimits,
    pub(crate) approval_digest: String,
    pub(crate) profile_digest: String,
    pub(crate) material_digest: String,
    pub(crate) job_id: String,
    pub(crate) request_digest: String,
    pub(crate) valid_until: u64,
    pub(crate) test_permit_nonce: Option<String>,
}

impl ProviderPermit {
    pub fn authorize(
        profile: &ProviderProfile,
        approval: &LiveApproval,
        review_catalog: &[&str],
        now: u64,
    ) -> Result<Self> {
        profile.validate()?;
        if approval.stage != "A3" && approval.stage != "A4" {
            return Err(Error::new("A3_A4_REQUIRED"));
        }
        if approval.valid_until <= now
            || approval.user_authorization_evidence_ref.is_empty()
            || approval
                .review_attestation_refs
                .iter()
                .any(|item| !review_catalog.contains(&item.as_str()))
            || approval.provider_profile_digest != profile.digest()?
            || approval.allowed_roles.is_empty()
        {
            return Err(Error::new("A3_A4_REQUIRED"));
        }
        if approval.limits.max_calls == 0 || approval.limits.max_completion_tokens == 0 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        Ok(Self {
            endpoint_url: profile.endpoint_url.clone(),
            model: profile.requested_model.clone(),
            roles: approval.allowed_roles.clone(),
            bound_role: None,
            limits: approval.limits.clone(),
            approval_digest: digest_approval(approval)?,
            profile_digest: String::new(),
            material_digest: String::new(),
            job_id: String::new(),
            request_digest: String::new(),
            valid_until: approval.valid_until,
            test_permit_nonce: profile.test_permit_nonce.clone(),
        })
    }

    /// Authorize a permit for one concrete research call. The binding is
    /// created inside the provider core, alongside the approval/profile
    /// checks, so an adapter cannot manufacture an apparently valid permit by
    /// inspecting or rewriting private fields.
    pub fn authorize_for_call(
        profile: &ProviderProfile,
        approval: &LiveApproval,
        review_catalog: &[&str],
        now: u64,
        role: ResearchRole,
        material_digest: &str,
        job_id: &str,
        request_digest: &str,
    ) -> Result<Self> {
        if !is_sha256_digest(material_digest)
            || job_id.is_empty()
            || !is_sha256_digest(request_digest)
        {
            return Err(Error::new("PROVIDER_PERMIT_BINDING"));
        }
        if !approval.allowed_roles.contains(&role) {
            return Err(Error::new("PROVIDER_PERMIT_ROLE_MISMATCH"));
        }
        if !approval
            .allowed_material_digests
            .iter()
            .any(|allowed| allowed == material_digest)
        {
            return Err(Error::new("PROVIDER_PERMIT_MATERIAL_MISMATCH"));
        }
        let mut permit = Self::authorize(profile, approval, review_catalog, now)?;
        permit.profile_digest = profile.digest()?;
        permit.bound_role = Some(role);
        permit.material_digest = material_digest.into();
        permit.job_id = job_id.into();
        permit.request_digest = request_digest.into();
        Ok(permit)
    }

    /// Validate the opaque permit against the actual call that is about to
    /// cross a trusted effect boundary. This method intentionally exposes no
    /// permit fields; callers provide the concrete request binding instead.
    pub fn validate_for_call(
        &self,
        profile: &ProviderProfile,
        role: ResearchRole,
        material_digest: &str,
        job_id: &str,
        request_digest: &str,
        now: u64,
    ) -> Result<()> {
        if self.profile_digest.is_empty()
            || self.material_digest.is_empty()
            || self.job_id.is_empty()
            || self.request_digest.is_empty()
        {
            return Err(Error::new("PROVIDER_PERMIT_UNBOUND"));
        }
        profile.validate()?;
        if self.endpoint_url != profile.endpoint_url || self.model != profile.requested_model {
            return Err(Error::new("PROVIDER_PERMIT_ENDPOINT_MODEL_MISMATCH"));
        }
        if self.profile_digest != profile.digest()? {
            return Err(Error::new("PROVIDER_PERMIT_PROFILE_MISMATCH"));
        }
        if now >= self.valid_until {
            return Err(Error::new("PROVIDER_PERMIT_EXPIRED"));
        }
        if self.approval_digest.is_empty() || self.limits.max_calls == 0 {
            return Err(Error::new("PROVIDER_PERMIT_INVALID"));
        }
        if self.bound_role != Some(role) {
            return Err(Error::new("PROVIDER_PERMIT_ROLE_MISMATCH"));
        }
        if self.material_digest != material_digest {
            return Err(Error::new("PROVIDER_PERMIT_MATERIAL_MISMATCH"));
        }
        if self.job_id != job_id {
            return Err(Error::new("PROVIDER_PERMIT_JOB_MISMATCH"));
        }
        if self.request_digest != request_digest {
            return Err(Error::new("PROVIDER_PERMIT_REQUEST_MISMATCH"));
        }
        Ok(())
    }

    /// Validate the complete request binding immediately before a transport
    /// can perform a socket, credential, or scripted-result side effect.
    ///
    /// The request digest is recomputed from the bytes that will actually be
    /// sent.  A caller cannot keep an old digest valid after changing the
    /// body, even when the permit itself was correctly authorized.
    pub fn validate_for_request(
        &self,
        context: &ProviderInvocationContext,
        request: &ModelRequest,
    ) -> Result<()> {
        if request.body.is_empty() {
            return Err(Error::new("PROVIDER_PERMIT_REQUEST_BODY_INVALID"));
        }
        let recomputed_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&request.body))
        );
        if recomputed_digest != request.request_digest {
            return Err(Error::new("PROVIDER_PERMIT_REQUEST_DIGEST_MISMATCH"));
        }
        if request.model != context.profile.requested_model {
            return Err(Error::new("PROVIDER_PERMIT_REQUEST_MODEL_MISMATCH"));
        }
        match context.profile.protocol() {
            ProviderProtocol::ChatCompletions => {
                validate_profile_chat_body(
                    &request.body,
                    &request.model,
                    context.profile.chat_parameters(),
                    context.profile.product_actor_json_object()
                        && matches!(request.role, ResearchRole::ActorIntent),
                    self.limits
                        .max_completion_tokens
                        .min(context.profile.limits.max_completion_tokens),
                )?;
            }
            ProviderProtocol::OpenAiResponses => {
                validate_responses_body(
                    &request.body,
                    &request.model,
                    self.limits
                        .max_completion_tokens
                        .min(context.profile.limits.max_completion_tokens),
                )?;
            }
            ProviderProtocol::AnthropicMessages => {
                validate_anthropic_body(
                    &request.body,
                    &request.model,
                    self.limits
                        .max_completion_tokens
                        .min(context.profile.limits.max_completion_tokens),
                )?;
            }
            ProviderProtocol::GeminiGenerateContent => {
                validate_gemini_body(
                    &request.body,
                    self.limits
                        .max_completion_tokens
                        .min(context.profile.limits.max_completion_tokens),
                )?;
            }
        }
        self.validate_for_call(
            context.profile(),
            request.role,
            context.material_digest(),
            &request.job_id,
            &request.request_digest,
            context.current_time()?,
        )
    }

    pub(crate) fn allows(&self, role: ResearchRole, now: u64) -> Result<()> {
        if now >= self.valid_until
            || self.approval_digest.is_empty()
            || self.limits.max_calls == 0
            || !self.roles.contains(&role)
        {
            return Err(Error::new("A3_A4_REQUIRED"));
        }
        Ok(())
    }

    pub fn approval_digest(&self) -> &str {
        &self.approval_digest
    }

    pub fn valid_until(&self) -> u64 {
        self.valid_until
    }
}

/// Trusted per-invocation data supplied by the core call site.  Transport
/// adapters may consume this context but cannot construct a bound permit by
/// inspecting or rewriting permit internals.
#[derive(Debug, Clone)]
pub struct ProviderInvocationContext {
    profile: ProviderProfile,
    material_digest: String,
    sampled_at: u64,
}

impl ProviderInvocationContext {
    pub fn from_trusted_clock(profile: ProviderProfile, material_digest: &str) -> Result<Self> {
        let sampled_at = trusted_unix_seconds()?;
        Self::from_sample(profile, material_digest, sampled_at)
    }

    #[cfg(test)]
    fn for_test(profile: ProviderProfile, material_digest: &str, sampled_at: u64) -> Result<Self> {
        Self::from_sample(profile, material_digest, sampled_at)
    }

    fn from_sample(
        profile: ProviderProfile,
        material_digest: &str,
        sampled_at: u64,
    ) -> Result<Self> {
        profile.validate()?;
        if !is_sha256_digest(material_digest) {
            return Err(Error::new("PROVIDER_INVOCATION_CONTEXT_INVALID"));
        }
        Ok(Self {
            profile,
            material_digest: material_digest.into(),
            sampled_at,
        })
    }

    pub fn profile(&self) -> &ProviderProfile {
        &self.profile
    }

    pub fn material_digest(&self) -> &str {
        &self.material_digest
    }

    fn current_time(&self) -> Result<u64> {
        let now = trusted_unix_seconds()?;
        if now < self.sampled_at {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        Ok(now)
    }
}

fn trusted_unix_seconds() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))
}

fn is_sha256_digest(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRequest {
    pub request_id: String,
    pub job_id: String,
    pub role: ResearchRole,
    pub model: String,
    pub body: Vec<u8>,
    pub request_digest: String,
}

impl ModelRequest {
    pub fn new(
        request_id: &str,
        job_id: &str,
        role: ResearchRole,
        model: &str,
        body: Vec<u8>,
    ) -> Result<Self> {
        if request_id.is_empty() || job_id.is_empty() || model.is_empty() || body.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let request_digest = format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&body)));
        Ok(Self {
            request_id: request_id.into(),
            job_id: job_id.into(),
            role,
            model: model.into(),
            body,
            request_digest,
        })
    }

    pub fn from_research_envelope(
        request_id: &str,
        job_id: &str,
        role: ResearchRole,
        model: &str,
        research_body: &[u8],
    ) -> Result<Self> {
        // ResearchHost emits this envelope from trusted, canonical SQLite state.
        // It may contain the numeric `final_input` witness before the actor
        // contract compacts that witness, so use the persisted-input limit here;
        // external provider responses and control-plane JSON remain on the
        // smaller strict parser.
        let envelope = crate::wire::parse_json_persisted(research_body)
            .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
        let object = envelope
            .as_object()
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
        for field in ["protocol_version", "role", "job_id", "context"] {
            if !object.contains_key(field) {
                return Err(Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"));
            }
        }
        let content = String::from_utf8(
            canonical_json(&envelope)
                .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?,
        )
        .map_err(|_| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
        let body = canonical_json(&serde_json::json!({
            "model": model,
            "messages": [{"role": "user", "content": content}],
            "stream": false
        }))?;
        let request = Self::new(request_id, job_id, role, model, body)?;
        validate_chat_completions_body(&request.body, model)?;
        Ok(request)
    }
}

/// Validate the native request without changing the bytes bound to the permit.
/// Tools, server-side state and streaming are not part of this contract.
fn validate_responses_body(bytes: &[u8], expected_model: &str, max_tokens: u64) -> Result<()> {
    let value = crate::wire::parse_json_persisted(bytes)
        .map_err(|_| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let object = value
        .as_object()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    if object.len() != 5
        || value["store"] != Value::Bool(false)
        || value["stream"] != Value::Bool(false)
        || value["max_output_tokens"]
            .as_u64()
            .is_none_or(|n| !(1..=32768.min(max_tokens)).contains(&n))
        || !object.contains_key("input")
        || !object.contains_key("model")
    {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    // The existing strict text-message contract also applies to Responses.
    let chat = serde_json::json!({
        "model": value["model"],
        "messages": value["input"],
        "max_tokens": value["max_output_tokens"],
        "stream": false,
    });
    validate_chat_completions_body(&canonical_json(&chat)?, expected_model)
}

/// Validate only the stateless, text-only product subset of Messages.
fn validate_anthropic_body(bytes: &[u8], expected_model: &str, max_tokens: u64) -> Result<()> {
    let invalid = || Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID");
    let value = crate::wire::parse_json_persisted(bytes).map_err(|_| invalid())?;
    let object = value.as_object().ok_or_else(invalid)?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "model" | "messages" | "system" | "stream" | "max_tokens"
        )
    }) || value["stream"] != Value::Bool(false)
        || value["max_tokens"]
            .as_u64()
            .is_none_or(|n| !(1..=32768.min(max_tokens)).contains(&n))
    {
        return Err(invalid());
    }
    let messages = value["messages"].as_array().ok_or_else(invalid)?;
    if messages
        .iter()
        .any(|message| message["role"].as_str() != Some("user"))
    {
        return Err(invalid());
    }
    let mut ordered = Vec::new();
    if let Some(system) = object.get("system") {
        let blocks = system.as_array().ok_or_else(invalid)?;
        if blocks.is_empty() || blocks.len() > 128 {
            return Err(invalid());
        }
        for block in blocks {
            if block.as_object().is_none_or(|block| block.len() != 2)
                || block["type"].as_str() != Some("text")
            {
                return Err(invalid());
            }
            ordered.push(serde_json::json!({"role":"system","content":block["text"]}));
        }
    }
    if messages.is_empty() || messages.len() > 128 - ordered.len() {
        return Err(invalid());
    }
    ordered.extend(messages.iter().cloned());
    let chat = serde_json::json!({
        "model": value["model"],
        "messages": ordered,
        "max_tokens": value["max_tokens"],
        "stream": false,
    });
    validate_chat_completions_body(&canonical_json(&chat)?, expected_model)
}

fn validate_gemini_body(bytes: &[u8], max_tokens: u64) -> Result<()> {
    let invalid = || Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID");
    let value = crate::wire::parse_json_persisted(bytes).map_err(|_| invalid())?;
    let object = value.as_object().ok_or_else(invalid)?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "contents" | "systemInstruction" | "generationConfig"
        )
    }) {
        return Err(invalid());
    }
    let config = value["generationConfig"].as_object().ok_or_else(invalid)?;
    if config.len() != 2
        || value["generationConfig"]["candidateCount"].as_u64() != Some(1)
        || value["generationConfig"]["maxOutputTokens"]
            .as_u64()
            .is_none_or(|n| !(1..=32768.min(max_tokens)).contains(&n))
    {
        return Err(invalid());
    }
    let contents = value["contents"].as_array().ok_or_else(invalid)?;
    if contents.len() != 1
        || contents[0]
            .as_object()
            .is_none_or(|content| content.len() != 2)
        || contents[0]["role"].as_str() != Some("user")
    {
        return Err(invalid());
    }
    let validate_parts = |parts: &Value| -> Result<usize> {
        let parts = parts.as_array().ok_or_else(invalid)?;
        if parts.is_empty()
            || parts.len() > 128
            || parts.iter().any(|part| {
                part.as_object().is_none_or(|part| part.len() != 1)
                    || part["text"].as_str().is_none_or(str::is_empty)
            })
        {
            return Err(invalid());
        }
        Ok(parts.len())
    };
    let mut count = validate_parts(&contents[0]["parts"])?;
    if let Some(system) = object.get("systemInstruction") {
        if system.as_object().is_none_or(|system| system.len() != 1) {
            return Err(invalid());
        }
        count += validate_parts(&system["parts"])?;
    }
    if count > 128 {
        return Err(invalid());
    }
    Ok(())
}

fn validate_profile_chat_body(
    bytes: &[u8],
    expected_model: &str,
    policy: ChatParameterPolicy,
    require_json_object: bool,
    max_tokens: u64,
) -> Result<()> {
    let invalid = || Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID");
    let mut value = crate::wire::parse_json_persisted(bytes).map_err(|_| invalid())?;
    // Inspect the parsed copy only. The permit remains bound to the exact wire bytes.
    if require_json_object {
        let object = value.as_object_mut().ok_or_else(invalid)?;
        if object.remove("response_format") != Some(serde_json::json!({"type":"json_object"}))
            || (!object.contains_key("max_tokens") && !policy.max_completion_tokens)
        {
            return Err(invalid());
        }
    }
    if policy == ChatParameterPolicy::default() {
        return validate_chat_value(&value, expected_model, max_tokens);
    }
    let object = value.as_object_mut().ok_or_else(invalid)?;
    if policy.omit_temperature && object.contains_key("temperature") {
        return Err(invalid());
    }
    if policy.max_completion_tokens {
        if object.contains_key("max_tokens") {
            return Err(invalid());
        }
        let limit = object.remove("max_completion_tokens").ok_or_else(invalid)?;
        object.insert("max_tokens".to_owned(), limit);
    }
    if !object.contains_key("max_tokens") {
        return Err(invalid());
    }
    validate_chat_value(&value, expected_model, max_tokens)
}

fn validate_chat_completions_body(bytes: &[u8], expected_model: &str) -> Result<()> {
    let value = crate::wire::parse_json_persisted(bytes)
        .map_err(|_| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    validate_chat_value(&value, expected_model, 32768)
}

fn validate_chat_value(value: &Value, expected_model: &str, max_tokens: u64) -> Result<()> {
    let object = value
        .as_object()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "model"
                | "messages"
                | "stream"
                | "temperature"
                | "max_tokens"
                | "thinking"
                | "prompt_cache_key"
        )
    }) {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    if object.get("model").and_then(Value::as_str) != Some(expected_model) {
        return Err(Error::new("PROVIDER_PERMIT_REQUEST_MODEL_MISMATCH"));
    }
    if object.get("stream") != Some(&Value::Bool(false)) {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    if object
        .get("temperature")
        .is_some_and(|value| value.as_u64() != Some(0))
        || object.get("max_tokens").is_some_and(|value| {
            value
                .as_u64()
                .is_none_or(|value| !(1..=32768.min(max_tokens)).contains(&value))
        })
    {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    if object
        .get("thinking")
        .is_some_and(|value| value.get("type").and_then(Value::as_str) != Some("disabled"))
    {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    if object.get("prompt_cache_key").is_some_and(|value| {
        value.as_str().is_none_or(|key| {
            key.len() < 8 || key.len() > 128 || key.chars().any(char::is_whitespace)
        })
    }) {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty() && messages.len() <= 128)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    for message in messages {
        let message = message
            .as_object()
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
        if message
            .keys()
            .any(|key| !matches!(key.as_str(), "role" | "content"))
            || message.len() != 2
            || !matches!(
                message.get("role").and_then(Value::as_str),
                Some("system" | "user" | "assistant")
            )
            || message
                .get("content")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        {
            return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ProviderUsage {
    pub input_total: Option<u64>,
    pub completion_total: Option<u64>,
    pub reasoning_subset: Option<u64>,
    /// An independently reported count of visible tokens when the reasoning
    /// split is absent (e.g., Gemini candidate tokens). Not an estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_visible_output: Option<u64>,
    pub cached_input: Option<u64>,
    #[serde(default)]
    pub cache_miss_input: Option<u64>,
    #[serde(default)]
    pub cache_write_input: Option<u64>,
    #[serde(default)]
    pub estimated: bool,
}

impl ProviderUsage {
    pub fn visible_output(&self) -> Option<u64> {
        match (self.completion_total, self.reasoning_subset) {
            (Some(total), Some(reasoning)) => total.checked_sub(reasoning).filter(|visible| {
                self.reported_visible_output
                    .is_none_or(|reported| reported == *visible)
            }),
            (total, _) => self
                .reported_visible_output
                .filter(|visible| total.is_none_or(|count| *visible <= count)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderResult {
    pub provider_request_id: String,
    #[serde(default)]
    pub request_digest: String,
    pub reported_model: String,
    pub raw_body_digest: String,
    #[serde(default)]
    pub raw_body_bytes: Option<Vec<u8>>,
    pub content_bytes: Vec<u8>,
    pub finish_reason: String,
    pub usage: ProviderUsage,
    pub latency_ms: u64,
    pub transport_status: u16,
}

impl ProviderResult {
    pub fn mock(
        call_id: &str,
        request_digest: &str,
        model: &str,
        content_bytes: Vec<u8>,
        usage: ProviderUsage,
    ) -> Result<Self> {
        Self::mock_with_raw_body(
            call_id,
            request_digest,
            model,
            content_bytes.clone(),
            content_bytes,
            usage,
        )
    }

    pub fn mock_with_raw_body(
        call_id: &str,
        request_digest: &str,
        model: &str,
        raw_body_bytes: Vec<u8>,
        content_bytes: Vec<u8>,
        usage: ProviderUsage,
    ) -> Result<Self> {
        if call_id.is_empty() || request_digest.is_empty() || model.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if raw_body_bytes.is_empty() || content_bytes.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(Self {
            provider_request_id: call_id.into(),
            request_digest: request_digest.into(),
            reported_model: model.into(),
            raw_body_digest: format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(&raw_body_bytes))
            ),
            raw_body_bytes: Some(raw_body_bytes),
            content_bytes,
            finish_reason: "stop".into(),
            usage,
            latency_ms: 0,
            transport_status: 200,
        })
    }
}

/// A complete response body captured by the research-only transport boundary
/// before the provider envelope is interpreted.  The body is intentionally
/// kept as bytes; callers decide whether it is safe to expose or parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportResponseCapture {
    pub call_id: String,
    pub provider_request_digest: String,
    pub http_status: u16,
    pub content_type: String,
    pub raw_body_digest: String,
    pub raw_body: Vec<u8>,
}

impl TransportResponseCapture {
    pub fn new(
        call_id: &str,
        provider_request_digest: &str,
        http_status: u16,
        content_type: &str,
        raw_body: Vec<u8>,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            provider_request_digest: provider_request_digest.into(),
            http_status,
            content_type: content_type.into(),
            raw_body_digest: format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(&raw_body))
            ),
            raw_body,
        }
    }
}

/// Sink used only by the bounded research bridge.  It lets the transport
/// commit the raw response before any JSON/model/content interpretation and
/// then classify the same receipt if interpretation rejects it.
pub trait ResponseCaptureSink {
    /// Called exactly after the one-shot reservation is consumed and before
    /// the adapter opens a socket or starts reqwest.  Research evidence may
    /// use this to distinguish a transport-started attempt from a local
    /// pre-send rejection; existing sinks remain compatible through the
    /// no-op default.
    fn transport_started(&mut self) -> Result<()> {
        Ok(())
    }

    fn capture_response_body(&mut self, capture: &TransportResponseCapture) -> Result<()>;
    fn classify_response(
        &mut self,
        capture: &TransportResponseCapture,
        classification: &'static str,
    ) -> Result<()>;
}

#[derive(Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A durable ResearchHost reservation paired with an in-process one-shot
/// guard.  The constructor and binding fields remain crate-private so callers
/// cannot manufacture a token that was not issued after the SQLite reservation.
#[derive(Debug)]
pub struct ProviderSendReservation {
    call_id: String,
    request_digest: String,
    consumed: Arc<AtomicBool>,
}

impl ProviderSendReservation {
    pub(crate) fn new(call_id: &str, request_digest: &str) -> Self {
        Self {
            call_id: call_id.into(),
            request_digest: request_digest.into(),
            consumed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn consume_for_request(&self, request_digest: &str) -> Result<()> {
        if self.call_id.is_empty() || self.request_digest != request_digest {
            return Err(Error::new("PROVIDER_CALL_NOT_AVAILABLE"));
        }
        self.consumed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| Error::new("PROVIDER_CALL_NOT_AVAILABLE"))
    }

    pub fn call_id(&self) -> &str {
        &self.call_id
    }
}

pub trait ModelTransport: Send + Sync {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult>;
}

fn digest_approval(value: &LiveApproval) -> Result<String> {
    let bytes =
        canonical_json(&serde_json::to_value(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?)?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

#[cfg(test)]
mod cut5_followup_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn stale_context_cannot_extend_a_matching_permit() {
        let current = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let old = current.saturating_sub(60);
        let profile = ProviderProfile {
            version: PROVIDER_PROTOCOL_VERSION.into(),
            provider_alias: "loopback-fake".into(),
            endpoint_url: "http://127.0.0.1:1/v1/chat/completions".into(),
            allowed_model_ids: vec!["fake-model".into()],
            requested_model: "fake-model".into(),
            credential_env_name: "CUT5_UNUSED_CREDENTIAL".into(),
            capabilities: vec!["json".into()],
            sampling: serde_json::json!({"temperature": 0}),
            limits: Default::default(),
            pricing_snapshot_ref: None,
            test_permit_nonce: Some("cut5-unit".into()),
        };
        let body =
            br#"{"model":"fake-model","messages":[{"role":"user","content":"x"}],"stream":false}"#;
        let request = ModelRequest::new(
            "cut5-stale-request",
            "cut5-stale-job",
            ResearchRole::ActorIntent,
            "fake-model",
            body.to_vec(),
        )
        .unwrap();
        let approval = LiveApproval {
            version: "r1.approval/1".into(),
            approval_id: "cut5-unit-approval".into(),
            stage: "A3".into(),
            implementation_manifest_digest: "sha256:implementation".into(),
            study_manifest_digest: "sha256:study".into(),
            provider_profile_digest: profile.digest().unwrap(),
            allowed_roles: vec![ResearchRole::ActorIntent],
            allowed_material_digests: vec![
                "sha256:411f96e67f81e9b88812c4a32c8361947411d5e268044a582188dba76998f1cf".into(),
            ],
            limits: ApprovalLimits {
                max_calls: 1,
                max_completion_tokens: 32,
            },
            valid_until: old + 1,
            user_authorization_evidence_ref: "cut5-unit-user".into(),
            review_attestation_refs: vec!["cut5-unit-review".into()],
        };
        let permit = ProviderPermit::authorize_for_call(
            &profile,
            &approval,
            &["cut5-unit-review"],
            old,
            ResearchRole::ActorIntent,
            "sha256:411f96e67f81e9b88812c4a32c8361947411d5e268044a582188dba76998f1cf",
            &request.job_id,
            &request.request_digest,
        )
        .unwrap();
        let context = ProviderInvocationContext::for_test(
            profile,
            "sha256:411f96e67f81e9b88812c4a32c8361947411d5e268044a582188dba76998f1cf",
            old,
        )
        .unwrap();
        assert_eq!(
            permit
                .validate_for_request(&context, &request)
                .unwrap_err()
                .code(),
            "PROVIDER_PERMIT_EXPIRED"
        );
    }
}

#[cfg(test)]
mod cache_request_tests {
    use super::*;

    #[test]
    fn legacy_chat_completions_capability_preserves_profile_validation() {
        let mut profile = ProviderProfile {
            version: PROVIDER_PROTOCOL_VERSION.into(),
            provider_alias: "loopback-legacy".into(),
            endpoint_url: "http://127.0.0.1:1/v1/chat/completions".into(),
            allowed_model_ids: vec!["fake-model".into()],
            requested_model: "fake-model".into(),
            credential_env_name: "UNUSED_LOOPBACK_CREDENTIAL".into(),
            capabilities: vec!["json".into(), "chat_completions".into()],
            sampling: serde_json::json!({"temperature": 0}),
            limits: Default::default(),
            pricing_snapshot_ref: None,
            test_permit_nonce: None,
        };
        assert!(profile.validate().is_ok());
        assert_eq!(profile.protocol(), ProviderProtocol::ChatCompletions);
        assert_eq!(profile.chat_parameters(), ChatParameterPolicy::default());
        profile.capabilities.push("chat_unknown".into());
        assert_eq!(profile.validate().unwrap_err().code(), "INVALID_SCHEMA");
    }

    #[test]
    fn responses_request_rejects_unapproved_model_state_and_budget() {
        let body = serde_json::json!({
            "model": "model",
            "input": [{"role": "user", "content": "test"}],
            "stream": false,
            "store": false,
            "max_output_tokens": 16
        });
        let encode = |value: &Value| crate::canonical_json(value).unwrap();
        assert!(validate_responses_body(&encode(&body), "model", 16).is_ok());
        assert!(validate_responses_body(&encode(&body), "other", 16).is_err());
        assert!(validate_responses_body(&encode(&body), "model", 15).is_err());
        for (key, value) in [
            ("store", Value::Bool(true)),
            ("stream", Value::Bool(true)),
            ("previous_response_id", serde_json::json!("previous")),
            ("tools", serde_json::json!([])),
        ] {
            let mut invalid = body.clone();
            invalid[key] = value;
            assert!(validate_responses_body(&encode(&invalid), "model", 16).is_err());
        }
    }

    #[test]
    fn anthropic_request_rejects_tools_roles_and_excess_budget() {
        let body = serde_json::json!({
            "model": "model",
            "system": [{"type":"text","text":"contract"}],
            "messages": [{"role":"user","content":"task"}],
            "stream": false,
            "max_tokens": 16
        });
        let encode = |value: &Value| crate::canonical_json(value).unwrap();
        assert!(validate_anthropic_body(&encode(&body), "model", 16).is_ok());
        assert!(validate_anthropic_body(&encode(&body), "other", 16).is_err());
        assert!(validate_anthropic_body(&encode(&body), "model", 15).is_err());
        for (key, value) in [
            ("tools", serde_json::json!([])),
            ("stream", Value::Bool(true)),
            ("system", serde_json::json!([{"type":"image","text":"bad"}])),
            (
                "messages",
                serde_json::json!([{"role":"assistant","content":"bad"}]),
            ),
        ] {
            let mut invalid = body.clone();
            invalid[key] = value;
            assert!(validate_anthropic_body(&encode(&invalid), "model", 16).is_err());
        }
    }

    #[test]
    fn gemini_request_binds_model_url_and_rejects_unapproved_fields() {
        assert!(gemini_endpoint_matches_model(
            "https://example.com/v1beta/models/model:generateContent",
            "model"
        ));
        assert!(!gemini_endpoint_matches_model(
            "https://example.com/v1beta/models/other:generateContent",
            "model"
        ));
        assert!(!gemini_endpoint_matches_model(
            "https://example.com/?path=/models/model:generateContent",
            "model"
        ));
        let body = serde_json::json!({
            "systemInstruction": {"parts":[{"text":"contract"}]},
            "contents": [{"role":"user","parts":[{"text":"task"}]}],
            "generationConfig": {"candidateCount":1,"maxOutputTokens":16}
        });
        let encode = |value: &Value| crate::canonical_json(value).unwrap();
        assert!(validate_gemini_body(&encode(&body), 16).is_ok());
        assert!(validate_gemini_body(&encode(&body), 15).is_err());
        let mut invalid = body.clone();
        invalid["tools"] = serde_json::json!([]);
        assert!(validate_gemini_body(&encode(&invalid), 16).is_err());
        let mut invalid = body;
        invalid["contents"][0]["parts"][0]["functionCall"] = serde_json::json!({});
        assert!(validate_gemini_body(&encode(&invalid), 16).is_err());
    }

    #[test]
    fn actor_json_object_requires_exact_bound_format() {
        let mut body = serde_json::json!({
            "model": "model", "messages":[{"role":"user","content":"JSON"}],
            "stream": false, "max_tokens": 16
        });
        let check = |body: &Value, enabled, limit| {
            validate_profile_chat_body(
                &crate::canonical_json(body).unwrap(),
                "model",
                ChatParameterPolicy::default(),
                enabled,
                limit,
            )
        };
        assert!(check(&body, true, 16).is_err());
        body["response_format"] = serde_json::json!({"type":"json_object"});
        assert!(check(&body, true, 16).is_ok());
        assert!(check(&body, false, 16).is_err());
        assert!(check(&body, true, 15).is_err());
        for invalid in [
            serde_json::json!({"type":"json_schema"}),
            serde_json::json!({"type":"json_object","extra":true}),
            Value::Null,
        ] {
            body["response_format"] = invalid;
            assert!(check(&body, true, 16).is_err());
        }
    }

    #[test]
    fn default_chat_parameters_enforce_explicit_approved_budget() {
        let body = serde_json::json!({
            "model": "model",
            "messages": [{"role":"user","content":"task"}],
            "stream": false,
            "max_tokens": 16
        });
        let policy = ChatParameterPolicy::default();
        let bytes = crate::canonical_json(&body).unwrap();
        assert!(validate_profile_chat_body(&bytes, "model", policy, false, 16).is_ok());
        let error = validate_profile_chat_body(&bytes, "model", policy, false, 15).unwrap_err();
        assert_eq!(error.code(), "PROVIDER_REQUEST_PROTOCOL_INVALID");
        let mut legacy = body;
        legacy.as_object_mut().unwrap().remove("max_tokens");
        let bytes = crate::canonical_json(&legacy).unwrap();
        assert!(validate_profile_chat_body(&bytes, "model", policy, false, 15).is_ok());
    }

    #[test]
    fn configured_chat_parameters_require_exact_bounded_request() {
        let policy = ChatParameterPolicy {
            max_completion_tokens: true,
            omit_temperature: true,
        };
        let body = serde_json::json!({
            "model": "model",
            "messages": [{"role":"user","content":"task"}],
            "stream": false,
            "max_completion_tokens": 16
        });
        let encode = |value: &Value| crate::canonical_json(value).unwrap();
        assert!(validate_profile_chat_body(&encode(&body), "model", policy, false, 16).is_ok());
        assert!(validate_profile_chat_body(&encode(&body), "model", policy, false, 15).is_err());
        assert!(validate_chat_completions_body(&encode(&body), "model").is_err());
        for key in ["max_tokens", "temperature"] {
            let mut invalid = body.clone();
            invalid[key] = serde_json::json!(16);
            assert!(
                validate_profile_chat_body(&encode(&invalid), "model", policy, false, 16).is_err()
            );
        }
    }

    #[test]
    fn no_auth_loopback_does_not_match_remote_or_userinfo() {
        for endpoint in [
            "http://127.0.0.1:11434/v1/chat/completions",
            "http://localhost:8080/v1/chat/completions",
            "http://[::1]:8080/v1/chat/completions",
        ] {
            assert!(explicit_loopback_url(endpoint));
        }
        for endpoint in [
            "https://localhost.example.com/v1/chat/completions",
            "https://localhost@remote.example/v1/chat/completions",
            "https://remote.example/localhost",
        ] {
            assert!(!explicit_loopback_url(endpoint));
        }
    }

    #[test]
    fn prompt_cache_key_is_a_bounded_provider_request_field() {
        let body = serde_json::json!({
            "model": "cache-model",
            "messages": [{"role": "system", "content": "stable"}],
            "stream": false,
            "prompt_cache_key": "rw1-0123456789abcdef"
        });
        let bytes = crate::canonical_json(&body).unwrap();
        assert!(validate_chat_completions_body(&bytes, "cache-model").is_ok());
    }
}
