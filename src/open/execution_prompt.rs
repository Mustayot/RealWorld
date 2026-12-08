//! Canonical Mock request construction from sealed Host-owned context.

use crate::open_context::{OpenRole, SealedRoleContext, TrustedJobBinding};
use crate::open_execution::{
    MOCK_PROMPT_VERSION, MOCK_PURPOSE, MOCK_RESPONSE_CONTRACT_VERSION, MockRequestPayload,
};
use crate::{Error, Result};

pub fn build_mock_request(
    binding: &TrustedJobBinding,
    sealed: &SealedRoleContext,
    original_text: &str,
) -> Result<MockRequestPayload> {
    if original_text.is_empty() || original_text.len() > 20_000 {
        return Err(Error::new("LIMIT_REACHED"));
    }
    if sealed.binding_digest() != binding.digest()?.as_str()
        || sealed.pack_digest() != binding.world_pack_digest
        || sealed.world_id() != binding.world_id
        || sealed.branch_id() != binding.branch_id
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let envelope = sealed
        .host_context()
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    envelope.verify_integrity()?;
    envelope.verify_binding(binding)?;
    let role_instructions = match binding.role {
        OpenRole::ActorIntent => {
            "仅基于所附授权资料返回 r1.open/1.0 脚本化提议；不确定用 clarify；不支持/不成立用 reject；不写数据库或叙述".to_string()
        }
        OpenRole::NpcSpeech => {
            "仅基于所附授权资料返回 r1.open/1.0 脚本化提议；不确定用 clarify；不支持/不成立用 reject；不写数据库或叙述；发言人必须为绑定 NPC，保持 exact_text 和合法听者".to_string()
        }
        _ => return Err(Error::new("CAPABILITY_UNAVAILABLE")),
    };
    Ok(MockRequestPayload {
        protocol_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
        purpose: MOCK_PURPOSE.into(),
        binding: binding.clone(),
        prompt_version: MOCK_PROMPT_VERSION.into(),
        response_contract_version: MOCK_RESPONSE_CONTRACT_VERSION.into(),
        role_instructions,
        original_text: original_text.into(),
        authorized_context: envelope.final_context.clone(),
    })
}
