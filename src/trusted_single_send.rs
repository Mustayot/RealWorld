//! Offline-verifiable owner capability and durable at-most-once send contract.
//!
//! The production authority variant intentionally has no trust anchor in this
//! crate.  The `test-authority` feature exposes only a fixed test public key
//! for injected Spy/transport tests; it cannot authorize a production route.

use crate::provider::{ModelRequest, ProviderInvocationContext};
use crate::{Error, Result, canonical_json, parse_json_strict};
#[cfg(feature = "test-authority")]
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(feature = "test-authority")]
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub const OWNER_CAPABILITY_SCHEMA: &str = "realworld.g1.s1.owner.single-post/1";

pub const TRUSTED_SINGLE_SEND_BASE7_PATHS: [&str; 7] = [
    "G123_MATERIALS/law_packs/WL-A.json",
    "G123_MATERIALS/role_views/ROLE_VIEW_POLICY.json",
    "G123_MATERIALS/scenarios/G123-01-WL-A-V1.json",
    "G123_MATERIALS/templates/G123-01.json",
    "G123_MATERIALS/variants/V1.json",
    "G123_ORACLE/G123_ORACLE_MANIFEST.json",
    "G123_SCENARIO_MANIFEST.json",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerCapabilityPayload {
    pub schema_version: String,
    pub approval_id: String,
    pub fixture_raw_sha256: String,
    pub fixture_canonical_sha256: String,
    pub base7_sha256: BTreeMap<String, String>,
    pub world_id: String,
    pub branch_id: String,
    pub actor_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub nonce: String,
    pub request_sha256: String,
    pub request_length_bytes: u64,
    pub provider_id: String,
    pub https_origin: String,
    pub https_path: String,
    pub model_id: String,
    pub inference_parameters: Value,
    pub max_output_tokens: u64,
    pub max_total_tokens_or_unknown: Option<u64>,
    pub not_before: u64,
    pub expires_at: u64,
    pub max_external_post: u64,
    pub retry: u64,
    pub redirect: u64,
}

impl OwnerCapabilityPayload {
    pub fn canonical_bytes(&self) -> Result<Vec<u8>> {
        self.validate_syntax()?;
        canonical_json(&serde_json::to_value(self).map_err(|_| Error::new("SERIALIZE_ERROR"))?)
    }

    pub fn scope(&self) -> TrustedSingleSendScope {
        TrustedSingleSendScope {
            fixture_raw_sha256: self.fixture_raw_sha256.clone(),
            fixture_canonical_sha256: self.fixture_canonical_sha256.clone(),
            base7_sha256: self.base7_sha256.clone(),
            world_id: self.world_id.clone(),
            branch_id: self.branch_id.clone(),
            actor_id: self.actor_id.clone(),
            job_id: self.job_id.clone(),
            attempt_id: self.attempt_id.clone(),
            nonce: self.nonce.clone(),
            request_sha256: self.request_sha256.clone(),
            request_length_bytes: self.request_length_bytes,
            provider_id: self.provider_id.clone(),
            https_origin: self.https_origin.clone(),
            https_path: self.https_path.clone(),
            model_id: self.model_id.clone(),
        }
    }

    pub fn validate_syntax(&self) -> Result<()> {
        if self.schema_version != OWNER_CAPABILITY_SCHEMA
            || self.approval_id.is_empty()
            || self.actor_id != "npc-a"
            || self.world_id.is_empty()
            || self.branch_id.is_empty()
            || self.job_id.is_empty()
            || self.attempt_id.is_empty()
            || self.nonce.is_empty()
            || self.provider_id.is_empty()
            || self.model_id.is_empty()
            || !self.https_origin.starts_with("https://")
            || !self.https_path.starts_with('/')
            || self.request_length_bytes == 0
            || self.max_output_tokens == 0
            || self.max_total_tokens_or_unknown == Some(0)
            || self.not_before >= self.expires_at
            || self.max_external_post != 1
            || self.retry != 0
            || self.redirect != 0
            || !is_sha256_digest(&self.fixture_raw_sha256)
            || !is_sha256_digest(&self.fixture_canonical_sha256)
            || !is_sha256_digest(&self.request_sha256)
            || self.base7_sha256.len() != TRUSTED_SINGLE_SEND_BASE7_PATHS.len()
            || TRUSTED_SINGLE_SEND_BASE7_PATHS.iter().any(|path| {
                self.base7_sha256
                    .get(*path)
                    .is_none_or(|value| !is_hex64(value))
            })
        {
            return Err(Error::new("OWNER_CAPABILITY_SCHEMA_INVALID"));
        }
        Ok(())
    }

    pub fn validate_at(&self, now: u64) -> Result<()> {
        self.validate_syntax()?;
        if now < self.not_before || now >= self.expires_at {
            return Err(Error::new("OWNER_CAPABILITY_EXPIRED"));
        }
        Ok(())
    }

    pub fn validate_scope(&self, expected: &TrustedSingleSendScope) -> Result<()> {
        self.validate_syntax()?;
        if self.scope() != *expected {
            return Err(Error::new("OWNER_CAPABILITY_SCOPE_MISMATCH"));
        }
        Ok(())
    }

    /// Bind the signed capability to independently loaded frozen bytes.  The
    /// caller supplies the digests computed by the existing material loader;
    /// this method never derives the pins from the capability itself.
    pub fn validate_external_source_pins(
        &self,
        fixture_raw_sha256: &str,
        fixture_canonical_sha256: &str,
        base7_sha256: &BTreeMap<String, String>,
    ) -> Result<()> {
        self.validate_syntax()?;
        if self.fixture_raw_sha256 != fixture_raw_sha256
            || self.fixture_canonical_sha256 != fixture_canonical_sha256
            || self.base7_sha256 != *base7_sha256
        {
            return Err(Error::new("OWNER_CAPABILITY_SOURCE_PIN_MISMATCH"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedSingleSendScope {
    pub fixture_raw_sha256: String,
    pub fixture_canonical_sha256: String,
    pub base7_sha256: BTreeMap<String, String>,
    pub world_id: String,
    pub branch_id: String,
    pub actor_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub nonce: String,
    pub request_sha256: String,
    pub request_length_bytes: u64,
    pub provider_id: String,
    pub https_origin: String,
    pub https_path: String,
    pub model_id: String,
}

/// Identity produced by the existing S1 material loader and the current
/// authoritative ResearchHost head.  Callers cannot construct a reservation
/// from a bare capability scope; the host must first bind this independently
/// loaded identity to the exact serialized ModelRequest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S1BoundMaterialIdentity {
    fixture_raw_sha256: String,
    fixture_canonical_sha256: String,
    base7_sha256: BTreeMap<String, String>,
    world_id: String,
    branch_id: String,
    projection_digest: String,
}

impl S1BoundMaterialIdentity {
    pub fn from_loaded_source_pins(
        fixture_raw_sha256: &str,
        fixture_canonical_sha256: &str,
        base7_sha256: BTreeMap<String, String>,
        world_id: &str,
        branch_id: &str,
        projection_digest: &str,
    ) -> Result<Self> {
        if !is_sha256_digest(fixture_raw_sha256)
            || !is_sha256_digest(fixture_canonical_sha256)
            || !is_sha256_digest(projection_digest)
            || base7_sha256.len() != TRUSTED_SINGLE_SEND_BASE7_PATHS.len()
            || TRUSTED_SINGLE_SEND_BASE7_PATHS
                .iter()
                .any(|path| base7_sha256.get(*path).is_none_or(|value| !is_hex64(value)))
            || world_id.is_empty()
            || branch_id.is_empty()
        {
            return Err(Error::new("S1_MATERIAL_IDENTITY_INVALID"));
        }
        Ok(Self {
            fixture_raw_sha256: fixture_raw_sha256.into(),
            fixture_canonical_sha256: fixture_canonical_sha256.into(),
            base7_sha256,
            world_id: world_id.into(),
            branch_id: branch_id.into(),
            projection_digest: projection_digest.into(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedOwnerCapability {
    payload_bytes: Vec<u8>,
    signature: Vec<u8>,
}

impl SignedOwnerCapability {
    pub fn from_parts(payload_bytes: Vec<u8>, signature: Vec<u8>) -> Self {
        Self {
            payload_bytes,
            signature,
        }
    }

    pub fn payload_bytes(&self) -> &[u8] {
        &self.payload_bytes
    }

    pub fn signature(&self) -> &[u8] {
        &self.signature
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerAuthority {
    ProductionUnavailable,
    #[cfg(feature = "test-authority")]
    TestPinned {
        public_key: [u8; 32],
    },
}

#[cfg(feature = "test-authority")]
pub const TEST_TRUST_ANCHOR_PUBLIC_KEY: [u8; 32] = [
    0xea, 0x4a, 0x6c, 0x63, 0xe2, 0x9c, 0x52, 0x0a, 0xbe, 0xf5, 0x50, 0x7b, 0x13, 0x2e, 0xc5, 0xf9,
    0x95, 0x47, 0x76, 0xae, 0xbe, 0xbe, 0x7b, 0x92, 0x42, 0x1e, 0xea, 0x69, 0x14, 0x46, 0xd2, 0x2c,
];

impl OwnerAuthority {
    pub fn production_unavailable() -> Self {
        Self::ProductionUnavailable
    }

    #[cfg(feature = "test-authority")]
    pub fn test_pinned() -> Self {
        Self::TestPinned {
            public_key: TEST_TRUST_ANCHOR_PUBLIC_KEY,
        }
    }

    pub fn verify(&self, signed: &SignedOwnerCapability) -> Result<VerifiedOwnerCapability> {
        let value = parse_json_strict(&signed.payload_bytes)
            .map_err(|_| Error::new("OWNER_CAPABILITY_PAYLOAD_INVALID"))?;
        let payload: OwnerCapabilityPayload = serde_json::from_value(value)
            .map_err(|_| Error::new("OWNER_CAPABILITY_PAYLOAD_INVALID"))?;
        #[cfg(feature = "test-authority")]
        {
            let public_key = match self {
                Self::ProductionUnavailable => {
                    return Err(Error::new("PRODUCTION_OWNER_AUTHORITY_UNAVAILABLE"));
                }
                Self::TestPinned { public_key } => public_key,
            };
            UnparsedPublicKey::new(&ED25519, public_key)
                .verify(&signed.payload_bytes, &signed.signature)
                .map_err(|_| Error::new("OWNER_CAPABILITY_SIGNATURE_INVALID"))?;
            let canonical = payload.canonical_bytes()?;
            if canonical != signed.payload_bytes {
                return Err(Error::new("OWNER_CAPABILITY_NONCANONICAL"));
            }
            let payload_digest = format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(&signed.payload_bytes))
            );
            return Ok(VerifiedOwnerCapability {
                payload,
                payload_digest,
            });
        }

        #[cfg(not(feature = "test-authority"))]
        {
            let _ = payload;
            Err(Error::new("PRODUCTION_OWNER_AUTHORITY_UNAVAILABLE"))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedOwnerCapability {
    payload: OwnerCapabilityPayload,
    payload_digest: String,
}

impl VerifiedOwnerCapability {
    pub fn payload(&self) -> &OwnerCapabilityPayload {
        &self.payload
    }

    pub fn payload_digest(&self) -> &str {
        &self.payload_digest
    }

    pub fn approval_id(&self) -> &str {
        &self.payload.approval_id
    }

    pub fn nonce(&self) -> &str {
        &self.payload.nonce
    }

    pub fn attempt_id(&self) -> &str {
        &self.payload.attempt_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedS1PreparedScope {
    scope: TrustedSingleSendScope,
    projection_digest: String,
}

impl VerifiedS1PreparedScope {
    pub(crate) fn from_loaded_material(
        capability: &VerifiedOwnerCapability,
        identity: &S1BoundMaterialIdentity,
        request: &ModelRequest,
    ) -> Result<Self> {
        capability.payload().validate_external_source_pins(
            &identity.fixture_raw_sha256,
            &identity.fixture_canonical_sha256,
            &identity.base7_sha256,
        )?;
        let scope = capability.payload().scope();
        if scope.world_id != identity.world_id
            || scope.branch_id != identity.branch_id
            || scope.request_sha256 != request.request_digest
            || scope.request_length_bytes != request.body.len() as u64
        {
            return Err(Error::new("OWNER_CAPABILITY_SCOPE_MISMATCH"));
        }
        Ok(Self {
            scope,
            projection_digest: identity.projection_digest.clone(),
        })
    }

    pub(crate) fn scope(&self) -> &TrustedSingleSendScope {
        &self.scope
    }

    pub(crate) fn projection_digest(&self) -> &str {
        &self.projection_digest
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedSendLedgerEntry {
    pub approval_id: String,
    pub nonce: String,
    pub fixture_raw_sha256: String,
    pub fixture_canonical_sha256: String,
    pub world_id: String,
    pub branch_id: String,
    pub actor_id: String,
    pub job_id: String,
    pub attempt_id: String,
    pub request_sha256: String,
    pub request_length_bytes: u64,
    pub provider_id: String,
    pub https_origin: String,
    pub https_path: String,
    pub model_id: String,
    pub status: String,
    pub created_at: u64,
    pub provider_trace_id: Option<String>,
}

#[derive(Debug)]
pub struct TrustedSendReservation {
    approval_id: String,
    nonce: String,
    scope: TrustedSingleSendScope,
    not_before: u64,
    expires_at: u64,
    consumed: Arc<AtomicBool>,
}

impl TrustedSendReservation {
    pub(crate) fn new(payload: &OwnerCapabilityPayload) -> Self {
        Self {
            approval_id: payload.approval_id.clone(),
            nonce: payload.nonce.clone(),
            scope: payload.scope(),
            not_before: payload.not_before,
            expires_at: payload.expires_at,
            consumed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn approval_id(&self) -> &str {
        &self.approval_id
    }

    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    pub fn request_sha256(&self) -> &str {
        &self.scope.request_sha256
    }

    pub fn attempt_id(&self) -> &str {
        &self.scope.attempt_id
    }

    pub(crate) fn validate_at(&self, now: u64) -> Result<()> {
        if now < self.not_before || now >= self.expires_at {
            return Err(Error::new("OWNER_CAPABILITY_EXPIRED"));
        }
        Ok(())
    }

    pub(crate) fn validate_invocation(
        &self,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
    ) -> Result<()> {
        let expected_endpoint = format!("{}{}", self.scope.https_origin, self.scope.https_path);
        if request.job_id != self.scope.job_id
            || request.role != crate::research_domain::ResearchRole::ActorIntent
            || request.model != self.scope.model_id
            || request.request_digest != self.scope.request_sha256
            || request.body.len() as u64 != self.scope.request_length_bytes
            || context.profile().provider_alias != self.scope.provider_id
            || context.profile().requested_model != self.scope.model_id
            || context.profile().endpoint_url != expected_endpoint
        {
            return Err(Error::new("OWNER_CAPABILITY_SCOPE_MISMATCH"));
        }
        Ok(())
    }

    pub fn consume_for_request(&self, request_sha256: &str) -> Result<()> {
        if request_sha256 != self.scope.request_sha256 {
            return Err(Error::new("TRUSTED_SEND_REQUEST_MISMATCH"));
        }
        self.consumed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| Error::new("TRUSTED_SEND_NOT_AVAILABLE"))
    }
}

fn is_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(is_hex64)
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
