//! Proof-carrying narration for authorized open observations.

use crate::Result;
use crate::open_observation::AuthorizedObservation;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NarrativeDraft {
    pub text: String,
    pub source_receipt_refs: Vec<String>,
    pub claims_player_agreement: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayPayload {
    pub text: String,
    pub source_receipt_refs: Vec<String>,
    pub used_fallback: bool,
}

pub trait NarrationGate {
    fn render_verified(
        &self,
        observation: &AuthorizedObservation,
        draft: NarrativeDraft,
    ) -> Result<DisplayPayload>;
}

#[derive(Debug, Clone, Default)]
pub struct SafeNarrationGate;

impl SafeNarrationGate {
    const FALLBACK: &'static str = "当前叙述无法根据已授权观察确认。";

    fn fallback() -> DisplayPayload {
        DisplayPayload {
            text: Self::FALLBACK.into(),
            source_receipt_refs: Vec::new(),
            used_fallback: true,
        }
    }
}

impl NarrationGate for SafeNarrationGate {
    fn render_verified(
        &self,
        observation: &AuthorizedObservation,
        draft: NarrativeDraft,
    ) -> Result<DisplayPayload> {
        if draft.text.is_empty() || draft.text.len() > 20_000 {
            return Ok(Self::fallback());
        }
        if draft.claims_player_agreement || draft.source_receipt_refs.is_empty() {
            return Ok(Self::fallback());
        }
        let allowed: BTreeSet<&str> = observation
            .source_receipt_refs
            .iter()
            .map(String::as_str)
            .collect();
        let cited: BTreeSet<&str> = draft
            .source_receipt_refs
            .iter()
            .map(String::as_str)
            .collect();
        if cited.len() != draft.source_receipt_refs.len()
            || cited.iter().any(|receipt| !allowed.contains(receipt))
        {
            return Ok(Self::fallback());
        }
        let Ok(payload) = crate::wire::parse_json_strict(observation.permitted_payload.as_bytes())
        else {
            return Ok(Self::fallback());
        };
        let Some(claims) = payload.get("claims").and_then(serde_json::Value::as_array) else {
            return Ok(Self::fallback());
        };
        let grounded = claims
            .iter()
            .any(|claim| claim.as_str() == Some(draft.text.as_str()));
        if !grounded {
            return Ok(Self::fallback());
        }
        Ok(DisplayPayload {
            text: draft.text,
            source_receipt_refs: draft.source_receipt_refs,
            used_fallback: false,
        })
    }
}
