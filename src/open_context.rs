//! Trusted bindings and role-scoped sealed model context.

use crate::open_context_envelope::{HostContextBuilder, HostContextEnvelopeV1};
use crate::{AuthContext, Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::open_pack::{WorldPackReader, WorldPackSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenRole {
    ActorIntent,
    WorldProposer,
    SemanticAdjudicator,
    NpcSpeech,
    PlayerNarrator,
    ResearcherReadonly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedJobBinding {
    pub job_id: String,
    pub attempt_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub actor_id_or_none: Option<String>,
    pub role: OpenRole,
    pub origin_command_id: String,
    pub idempotency_key: String,
    pub writer_generation: u64,
    pub run_epoch: u64,
    pub base_head: u64,
    pub read_set_digest: String,
    pub allowed_source_refs: Vec<String>,
    pub world_pack_digest: String,
    pub schema_version: String,
    pub job_context_digest: Option<String>,
    pub deadline_sim_time_ms: u64,
    pub remaining_budget: u64,
}

impl TrustedJobBinding {
    pub fn digest(&self) -> Result<String> {
        let value = serde_json::to_value(self).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&value)?))
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedRoleContext {
    binding_digest: String,
    pack_digest: String,
    role: OpenRole,
    world_id: String,
    branch_id: String,
    visible_source_ids: Vec<String>,
    payload_digest: String,
    host_context: Option<HostContextEnvelopeV1>,
}

impl SealedRoleContext {
    pub fn binding_digest(&self) -> &str {
        &self.binding_digest
    }
    pub fn pack_digest(&self) -> &str {
        &self.pack_digest
    }
    pub fn role(&self) -> OpenRole {
        self.role
    }
    pub fn world_id(&self) -> &str {
        &self.world_id
    }
    pub fn branch_id(&self) -> &str {
        &self.branch_id
    }
    pub fn visible_source_ids(&self) -> &[String] {
        &self.visible_source_ids
    }
    pub fn payload_digest(&self) -> &str {
        &self.payload_digest
    }
    pub fn host_context(&self) -> Option<&HostContextEnvelopeV1> {
        self.host_context.as_ref()
    }
}

#[derive(Debug, Clone)]
pub struct AuthorizedContextBuilder<R> {
    reader: R,
}

impl<R: WorldPackReader> AuthorizedContextBuilder<R> {
    pub fn new(reader: R) -> Self {
        Self { reader }
    }

    pub fn build(
        &self,
        binding: &TrustedJobBinding,
        auth: &AuthContext,
    ) -> Result<SealedRoleContext> {
        if binding.schema_version != crate::open_wire::OPEN_SCHEMA_VERSION
            || binding.world_id.is_empty()
            || binding.branch_id.is_empty()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if !auth_matches(binding, auth) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        let pack = self
            .reader
            .load_verified(&binding.world_id, &binding.world_pack_digest)?;
        let source_ids = visible_sources(&pack, binding);
        if source_ids.is_empty() {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let payload = serde_json::json!({
            "schema_version": crate::open_wire::OPEN_SCHEMA_VERSION,
            "world_id": binding.world_id,
            "branch_id": binding.branch_id,
            "role": binding.role,
            "pack_digest": pack.digest,
            "sources": source_ids,
            "base_head": binding.base_head.to_string(),
            "read_set_digest": binding.read_set_digest,
        });
        let payload_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&payload)?))
        );
        Ok(SealedRoleContext {
            binding_digest: binding.digest()?,
            pack_digest: pack.digest,
            role: binding.role,
            world_id: binding.world_id.clone(),
            branch_id: binding.branch_id.clone(),
            visible_source_ids: source_ids,
            payload_digest,
            host_context: None,
        })
    }

    pub fn build_with_host_envelope(
        &self,
        binding: &TrustedJobBinding,
        auth: &AuthContext,
        envelope: HostContextEnvelopeV1,
    ) -> Result<SealedRoleContext> {
        envelope.verify_integrity()?;
        envelope.verify_binding(binding)?;
        let pack = self
            .reader
            .load_verified(&binding.world_id, &binding.world_pack_digest)?;
        HostContextBuilder::verify_authorized_sources(&envelope, binding, &pack)?;
        if binding.job_context_digest.as_deref() != Some(envelope.digest()) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let mut sealed = self.build(binding, auth)?;
        sealed.payload_digest = envelope.digest().into();
        sealed.host_context = Some(envelope);
        Ok(sealed)
    }
}

fn auth_matches(binding: &TrustedJobBinding, auth: &AuthContext) -> bool {
    match binding.role {
        OpenRole::ActorIntent | OpenRole::NpcSpeech => {
            match (binding.actor_id_or_none.as_deref(), auth) {
                (Some(expected), AuthContext::Player) => expected == "player",
                (Some(expected), AuthContext::Npc(actual)) => expected == actual,
                _ => false,
            }
        }
        OpenRole::PlayerNarrator => matches!(auth, AuthContext::Player),
        OpenRole::ResearcherReadonly => matches!(auth, AuthContext::ResearcherReadOnly),
        OpenRole::WorldProposer | OpenRole::SemanticAdjudicator => matches!(
            auth,
            AuthContext::Administrator | AuthContext::ResearcherReadOnly
        ),
    }
}

fn visible_sources(pack: &WorldPackSnapshot, binding: &TrustedJobBinding) -> Vec<String> {
    let mut ids: Vec<String> = pack
        .rules
        .iter()
        .filter(|rule| {
            binding.allowed_source_refs.contains(&rule.rule_ref)
                && (rule.access_scope == "public"
                    || matches!(
                        binding.role,
                        OpenRole::WorldProposer
                            | OpenRole::SemanticAdjudicator
                            | OpenRole::ResearcherReadonly
                    ))
        })
        .map(|rule| rule.rule_ref.clone())
        .collect();
    ids.sort();
    ids
}
