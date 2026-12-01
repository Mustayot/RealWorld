//! Separate, inspectable authorization and evidence gate checks.

use crate::provider::{LiveApproval, ProviderProfile};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewCatalog {
    pub review_refs: Vec<String>,
    pub approved_material_digests: Vec<String>,
}

pub fn verify_live_gate(
    profile: &ProviderProfile,
    approval: &LiveApproval,
    catalog: &ReviewCatalog,
    now: u64,
) -> Result<()> {
    if approval.valid_until <= now
        || approval.provider_profile_digest != profile.digest()?
        || catalog.review_refs.is_empty()
        || approval
            .allowed_material_digests
            .iter()
            .any(|digest| !catalog.approved_material_digests.contains(digest))
    {
        return Err(Error::new("A3_A4_REQUIRED"));
    }
    if approval.stage != "A3" && approval.stage != "A4" {
        return Err(Error::new("A3_A4_REQUIRED"));
    }
    Ok(())
}

pub fn blocked_report(reason: &str) -> serde_json::Value {
    serde_json::json!({"conclusion":"BLOCKED","reason":reason,"real_model_calls":0,"external_requests":0})
}
