//! Minimal deterministic, source-preserving summaries for WP2-B.
//!
//! A summary is a derived record owned by one NPC. It never changes a
//! WorldFact and can only cite receipts already visible to that NPC. Revoking
//! a summary changes its typed status while retaining the original record.

use crate::{AuthContext, Binding, Error, Result, Runtime, domain::*, runtime};
use std::collections::BTreeSet;

pub const SUMMARY_VERSION: &str = "wp2.summary/0.1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryInput {
    pub summary_id: String,
    pub text: String,
    pub evidence_receipts: Vec<String>,
    pub source_mode: String,
    pub supersedes: Vec<String>,
    pub revokes: Vec<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.is_ascii()
        && !id.bytes().any(|byte| byte.is_ascii_control())
}

fn unique_ids(ids: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    ids.iter()
        .all(|id| valid_id(id) && seen.insert(id.as_str()))
}

fn source_mode_for_channel(channel: &str) -> Option<&'static str> {
    match channel {
        "reported_statement" | "hearsay" | "speech" | "whisper" | "direct_message" => {
            Some("hearsay")
        }
        "initial_authorized_knowledge" | "mock_marker" => Some("observation"),
        _ => None,
    }
}

fn supports_summary_protocol(schema_version: &str) -> bool {
    matches!(
        schema_version,
        crate::WP2_PROTOCOL_VERSION | crate::WP2C_PROTOCOL_VERSION | crate::WP3C_PROTOCOL_VERSION
    )
}

fn validate_input(state: &WorldState, owner_id: &str, input: &SummaryInput) -> Result<()> {
    if !supports_summary_protocol(&state.versions.schema_version)
        || state.versions.retrieval_version != crate::WP2_RETRIEVAL_VERSION
    {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    if !valid_id(&input.summary_id)
        || input.text.is_empty()
        || input.text.len() > 1024
        || !matches!(
            input.source_mode.as_str(),
            "observation" | "hearsay" | "inference"
        )
        || !unique_ids(&input.evidence_receipts)
        || !unique_ids(&input.supersedes)
        || !unique_ids(&input.revokes)
        || input.supersedes.iter().any(|id| id == &input.summary_id)
        || input.revokes.iter().any(|id| id == &input.summary_id)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if state.summaries.contains_key(&input.summary_id) {
        return Err(Error::new("ID_COLLISION"));
    }
    if input.evidence_receipts.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let mut witnessed = false;
    for receipt_id in &input.evidence_receipts {
        let receipt = state
            .perception_receipts
            .get(receipt_id)
            .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        if receipt.observer_id != owner_id || receipt.perceived_sim_time_ms > state.sim_time_ms {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let receipt_mode = source_mode_for_channel(&receipt.channel)
            .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        witnessed |= receipt_mode == "observation";
        if input.source_mode == "observation" && receipt_mode != "observation" {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if input.source_mode == "hearsay" && receipt_mode != "hearsay" {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
    }
    if input.source_mode == "observation" && !witnessed {
        return Err(Error::new("UNAUTHORIZED_SOURCE"));
    }
    for id in input.supersedes.iter().chain(input.revokes.iter()) {
        let record = state
            .summaries
            .get(id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if record.owner_id != owner_id {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
    }
    if input.revokes.iter().any(|id| {
        state
            .summaries
            .get(id)
            .is_some_and(|record| record.status != "active")
    }) {
        return Err(Error::new("PRECONDITION_FAILED"));
    }
    Ok(())
}

pub(crate) fn validate_state_summaries(state: &WorldState) -> Result<()> {
    for (id, summary) in &state.summaries {
        if id != &summary.summary_id
            || !valid_id(id)
            || !state.principals.contains_key(&summary.owner_id)
            || summary.text.is_empty()
            || summary.text.len() > 1024
            || !matches!(
                summary.source_mode.as_str(),
                "observation" | "hearsay" | "inference"
            )
            || !matches!(summary.status.as_str(), "active" | "revoked")
            || !unique_ids(&summary.evidence_receipts)
            || summary.evidence_receipts.is_empty()
            || !unique_ids(&summary.supersedes)
            || summary.supersedes.iter().any(|record_id| {
                state
                    .summaries
                    .get(record_id)
                    .is_none_or(|record| record.owner_id != summary.owner_id)
            })
            || summary.created_event_ref.is_empty()
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        for receipt_id in &summary.evidence_receipts {
            if state
                .perception_receipts
                .get(receipt_id)
                .is_none_or(|receipt| receipt.observer_id != summary.owner_id)
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        match (
            &summary.status[..],
            &summary.revoked_by,
            summary.revoked_at_sim_time_ms,
        ) {
            ("active", None, None) => {}
            ("revoked", Some(revoked_by), Some(_))
                if state
                    .summaries
                    .get(revoked_by)
                    .is_some_and(|record| record.owner_id == summary.owner_id) => {}
            _ => return Err(Error::new("CORRUPT_STATE")),
        }
    }
    Ok(())
}

impl Runtime {
    pub fn submit_summary(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        input: SummaryInput,
    ) -> Result<crate::Ack> {
        let owner_id = match auth {
            AuthContext::Npc(id)
                if ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"].contains(&id.as_str()) =>
            {
                id.clone()
            }
            _ => return Err(Error::new("UNAUTHORIZED")),
        };
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = runtime::load_checked(&tx)?;
        runtime::check_binding(&control, binding)?;
        validate_input(&state, &owner_id, &input)?;
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let event_id = format!("event-{seq}");
        let mut parents = BTreeSet::new();
        for receipt_id in &input.evidence_receipts {
            parents.insert(
                state
                    .perception_receipts
                    .get(receipt_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .source_event_ref
                    .clone(),
            );
        }
        for summary_id in input.supersedes.iter().chain(input.revokes.iter()) {
            parents.insert(
                state
                    .summaries
                    .get(summary_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .created_event_ref
                    .clone(),
            );
        }
        if parents.is_empty() {
            parents.insert(state.world_identity.genesis_event_id.clone());
        }
        for summary_id in &input.revokes {
            let summary = state
                .summaries
                .get_mut(summary_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            summary.status = "revoked".into();
            summary.revoked_by = Some(input.summary_id.clone());
            summary.revoked_at_sim_time_ms = Some(state.sim_time_ms);
        }
        state.summaries.insert(
            input.summary_id.clone(),
            SummaryRecord {
                summary_id: input.summary_id,
                owner_id: owner_id.clone(),
                text: input.text,
                evidence_receipts: input.evidence_receipts,
                version: 0,
                source_mode: input.source_mode,
                supersedes: input.supersedes,
                status: "active".into(),
                revoked_by: None,
                revoked_at_sim_time_ms: None,
                created_event_ref: event_id.clone(),
            },
        );
        runtime::remember(
            &mut state,
            "summary",
            &event_id,
            runtime::hash_value(&event_id)?,
            &owner_id,
            "SummaryUpdate",
            seq,
            None,
        );
        runtime::notice(&mut state, seq, &owner_id);
        let ack = runtime::persist_event(
            &tx,
            &mut control,
            state,
            &owner_id,
            "SummaryUpdate",
            parents.into_iter().collect(),
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_protocol_support_is_explicitly_extended_to_wp3c() {
        assert!(supports_summary_protocol(crate::WP2_PROTOCOL_VERSION));
        assert!(supports_summary_protocol(crate::WP2C_PROTOCOL_VERSION));
        assert!(supports_summary_protocol(crate::WP3C_PROTOCOL_VERSION));
        assert!(!supports_summary_protocol(crate::WP3B_PROTOCOL_VERSION));
    }

    #[test]
    fn unknown_receipt_channel_cannot_be_promoted_to_observation() {
        let mut state = crate::genesis::state(1);
        state.versions.schema_version = crate::WP2_PROTOCOL_VERSION.into();
        state.versions.retrieval_version = crate::WP2_RETRIEVAL_VERSION.into();
        state
            .perception_receipts
            .get_mut("receipt-a-secret")
            .expect("genesis receipt")
            .channel = "unclassified_channel".into();
        let error = validate_input(
            &state,
            "npc-a",
            &SummaryInput {
                summary_id: "summary-unknown-channel".into(),
                text: "untrusted source".into(),
                evidence_receipts: vec!["receipt-a-secret".into()],
                source_mode: "observation".into(),
                supersedes: Vec::new(),
                revokes: Vec::new(),
            },
        )
        .expect_err("unknown channel must fail closed");
        assert_eq!(error.code(), "UNAUTHORIZED_SOURCE");
    }
}
