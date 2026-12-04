//! The only G2-specific admission path that may reach `ModelTransport::invoke`.
//!
//! This module is transport-agnostic. Tests use an in-memory spy; a guarded
//! HTTP adapter can call the same function. No caller-supplied expected object
//! is accepted as authorization and no automatic retry exists.

use crate::open_runtime::OpenRuntime;
#[cfg(feature = "r1-research-pilot")]
use crate::provider::ResponseCaptureSink;
use crate::provider::{
    CancellationToken, ModelRequest, ModelTransport, ProviderInvocationContext, ProviderPermit,
    ProviderResult, ProviderSendReservation,
};
use crate::provider_admission_ledger::{G2AdmissionIdentity, G2AdmissionLedger};
use crate::research_context::AuthoritativePublicSource;
use crate::research_domain::PendingCall;
use crate::research_host::ResearchHost;
use crate::research_multinpc::actor_decision_request_with_contract;
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct G2AdmissionAttempt {
    pub batch_id: String,
    pub slot: String,
    pub approval_id: String,
    pub nonce: String,
    pub world_id: String,
    pub branch_id: String,
    pub actor: String,
    pub head_digest: String,
    pub run_epoch: String,
    pub context_digest: String,
    pub public_source_ids: Vec<String>,
    pub prior_slot: Option<String>,
    pub prior_commit_digest: Option<String>,
}

/// Offline-only fault placements used to prove the existing admission path's
/// crash fences. They are not part of the normal transport API and are never
/// selected by the production entry point.
#[cfg(feature = "g2-admission-offline")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum G2AdmissionTransportFaultPoint {
    AfterSendAttemptedBeforeSpy,
    AfterSpyBeforeResearchStore,
    AfterWorldCommitBeforeLedgerCommit,
}

pub fn digest_public_sources(source_ids: &[String]) -> Result<String> {
    if source_ids.is_empty()
        || source_ids
            .iter()
            .any(|source| source.trim().is_empty() || source.starts_with("private:"))
    {
        return Err(Error::new("STOP_NO_POST"));
    }
    let mut sorted = source_ids.to_vec();
    sorted.sort();
    if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Error::new("STOP_NO_POST"));
    }
    let bytes = canonical_json(&serde_json::json!(sorted))
        .map_err(|_| Error::new("G2_ADMISSION_SOURCE_DIGEST_FAILED"))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

pub fn bind_actual_identity(
    attempt: &G2AdmissionAttempt,
    permit: &ProviderPermit,
    request: &ModelRequest,
    context: &ProviderInvocationContext,
) -> Result<G2AdmissionIdentity> {
    let source_digest = digest_public_sources(&attempt.public_source_ids)?;
    permit.validate_for_request(context, request)?;
    let profile = context.profile();
    Ok(G2AdmissionIdentity {
        approval_id: attempt.approval_id.clone(),
        approval_digest: permit.approval_digest().into(),
        approval_expires_at: permit.valid_until(),
        batch_id: attempt.batch_id.clone(),
        slot: attempt.slot.clone(),
        call_id: request.request_id.clone(),
        world_id: attempt.world_id.clone(),
        branch_id: attempt.branch_id.clone(),
        actor: attempt.actor.clone(),
        role: format!("{:?}", request.role),
        head_digest: attempt.head_digest.clone(),
        run_epoch: attempt.run_epoch.clone(),
        context_digest: attempt.context_digest.clone(),
        material_digest: context.material_digest().into(),
        source_digest,
        request_digest: request.request_digest.clone(),
        provider_alias: profile.provider_alias.clone(),
        endpoint_url: profile.endpoint_url.clone(),
        model_alias: request.model.clone(),
        nonce: attempt.nonce.clone(),
        prior_slot: attempt.prior_slot.clone(),
        prior_commit_digest: attempt.prior_commit_digest.clone(),
    })
}

/// Derive the admission attempt from the live OpenRuntime/ResearchHost pair.
/// The caller supplies only frozen batch metadata; world, head, actor, epoch,
/// context, and public sources are read from the actual pending call and
/// current projection.  The provider request must be the exact compact wire
/// derived from that persisted call.
pub fn bind_runtime_attempt(
    runtime: &OpenRuntime,
    host: &ResearchHost,
    pending: &PendingCall,
    request: &ModelRequest,
    authoritative_source: &AuthoritativePublicSource,
    batch_id: &str,
    slot: &str,
    approval_id: &str,
    nonce: &str,
    prior_slot: Option<String>,
    prior_commit_digest: Option<String>,
) -> Result<G2AdmissionAttempt> {
    let stop = || Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH");
    if [batch_id, slot, approval_id, nonce, pending.call_id.as_str()]
        .iter()
        .any(|value| value.trim().is_empty())
    {
        return Err(stop());
    }
    if host
        .call_state(&pending.call_id)
        .map_err(|_| stop())?
        .as_deref()
        != Some("issued")
    {
        return Err(stop());
    }
    if pending.role != crate::ResearchRole::ActorIntent
        || request.role != crate::ResearchRole::ActorIntent
        || request.request_id != pending.call_id
        || request.job_id != pending.job_id
    {
        return Err(stop());
    }
    let expected_request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        pending.role,
        &request.model,
        &pending.request_bytes,
    )
    .map_err(|_| stop())?;
    if request != &expected_request {
        return Err(stop());
    }
    let projection = runtime.projection().map_err(|_| stop())?;
    if !authoritative_source
        .matches_projection(&projection)
        .map_err(|_| stop())?
    {
        return Err(Error::new("G2_ADMISSION_STOP_SOURCE_HEAD_DRIFT"));
    }
    // The authorized public-source set is a property of the host-side research
    // envelope, not of the provider wire framing: the wire gained an ordered
    // multi-message layout (model-context/2) while the admission invariant that
    // the authoritative source must be present among public sources is
    // unchanged. Read it from the prepared envelope so a wire-format change can
    // neither weaken nor silently break this check.
    let public_source_ids =
        public_source_ids_from_envelope(&pending.request_bytes).map_err(|_| stop())?;
    if !public_source_ids
        .iter()
        .any(|source_id| source_id == &authoritative_source.source().qualified_id)
    {
        return Err(stop());
    }
    Ok(G2AdmissionAttempt {
        batch_id: batch_id.into(),
        slot: slot.into(),
        approval_id: approval_id.into(),
        nonce: nonce.into(),
        world_id: projection.world_id,
        branch_id: projection.branch_id,
        actor: pending.principal.clone(),
        head_digest: projection.head_digest,
        run_epoch: pending.run_epoch.clone(),
        context_digest: pending.context_digest.clone(),
        public_source_ids,
        prior_slot,
        prior_commit_digest,
    })
}

fn public_source_ids_from_envelope(envelope_bytes: &[u8]) -> Result<Vec<String>> {
    let envelope: Value = serde_json::from_slice(envelope_bytes)
        .map_err(|_| Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH"))?;
    let sources = envelope
        .get("context")
        .and_then(|context| context.get("visible_sources"))
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH"))?;
    let mut public_ids = Vec::new();
    for source in sources {
        if source.get("read_scope").and_then(Value::as_str) == Some("public")
            || source.get("content_scope").and_then(Value::as_str) == Some("public")
        {
            if source.get("read_scope").and_then(Value::as_str) != Some("public")
                || source.get("content_scope").and_then(Value::as_str) != Some("public")
            {
                return Err(Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH"));
            }
            let id = source
                .get("qualified_id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH"))?;
            public_ids.push(id.to_string());
        }
    }
    if public_ids.is_empty() {
        return Err(Error::new("G2_ADMISSION_STOP_RUNTIME_BINDING_MISMATCH"));
    }
    Ok(public_ids)
}

pub fn invoke_g2_admitted<T: ModelTransport + ?Sized>(
    ledger: &G2AdmissionLedger,
    attempt: &G2AdmissionAttempt,
    permit: &ProviderPermit,
    request: &ModelRequest,
    context: &ProviderInvocationContext,
    transport: &T,
    cancel: &CancellationToken,
) -> Result<ProviderResult> {
    let identity = bind_actual_identity(attempt, permit, request, context)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    ledger.reserve_once(&identity, now)?;
    ledger.mark_send_attempted(&identity)?;
    let reservation = ProviderSendReservation::new(&request.request_id, &request.request_digest);
    match transport.invoke(permit, request, context, &reservation, cancel) {
        Ok(result) => {
            if result.request_digest != request.request_digest {
                let _ = ledger.mark_outcome_unknown(&identity, None);
                return Err(Error::new("G2_ADMISSION_STOP_RESPONSE_REQUEST_MISMATCH"));
            }
            // The authoritative world commit is deliberately a separate call
            // by the owning runtime. Until then the slot remains SEND_ATTEMPTED
            // and reopen is fail-closed.
            Ok(result)
        }
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            Err(error)
        }
    }
}

/// Capture-aware sibling of `invoke_g2_admitted` for the one real B03J
/// provider seam.  It deliberately duplicates only the reservation/fence
/// choreography so the response sink remains inside the same send boundary;
/// callers cannot capture a response through a second, unfenced transport
/// path.
#[cfg(feature = "r1-research-pilot")]
pub fn invoke_g2_admitted_with_response_capture(
    ledger: &G2AdmissionLedger,
    attempt: &G2AdmissionAttempt,
    permit: &ProviderPermit,
    request: &ModelRequest,
    context: &ProviderInvocationContext,
    transport: &crate::provider_http::HttpModelTransport,
    cancel: &CancellationToken,
    sink: &mut dyn ResponseCaptureSink,
) -> Result<ProviderResult> {
    let identity = bind_actual_identity(attempt, permit, request, context)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    ledger.reserve_once(&identity, now)?;
    ledger.mark_send_attempted(&identity)?;
    if let Err(error) = ledger.record_real_http_post(&identity) {
        let _ = ledger.mark_outcome_unknown(&identity, None);
        return Err(error);
    }
    let reservation = ProviderSendReservation::new(&request.request_id, &request.request_digest);
    match transport.invoke_with_response_capture(
        permit,
        request,
        context,
        &reservation,
        cancel,
        sink,
    ) {
        Ok(result) => {
            if result.request_digest != request.request_digest {
                let _ = ledger.mark_outcome_unknown(&identity, None);
                return Err(Error::new("G2_ADMISSION_STOP_RESPONSE_REQUEST_MISMATCH"));
            }
            Ok(result)
        }
        Err(error) => {
            ledger.mark_outcome_unknown(&identity, None)?;
            Err(error)
        }
    }
}

#[cfg(feature = "g2-admission-offline")]
pub fn invoke_g2_admitted_with_fault<T: ModelTransport + ?Sized>(
    ledger: &G2AdmissionLedger,
    attempt: &G2AdmissionAttempt,
    permit: &ProviderPermit,
    request: &ModelRequest,
    context: &ProviderInvocationContext,
    transport: &T,
    cancel: &CancellationToken,
    fault: G2AdmissionTransportFaultPoint,
) -> Result<ProviderResult> {
    let identity = bind_actual_identity(attempt, permit, request, context)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::new("G2_ADMISSION_CLOCK_UNAVAILABLE"))?
        .as_secs();
    ledger.reserve_once(&identity, now)?;
    ledger.mark_send_attempted(&identity)?;
    if fault == G2AdmissionTransportFaultPoint::AfterSendAttemptedBeforeSpy {
        return Err(Error::new("G2_B03F_SIMULATED_CRASH_AFTER_SEND_ATTEMPTED"));
    }
    let reservation = ProviderSendReservation::new(&request.request_id, &request.request_digest);
    let result = transport.invoke(permit, request, context, &reservation, cancel)?;
    if result.request_digest != request.request_digest {
        let _ = ledger.mark_outcome_unknown(&identity, None);
        return Err(Error::new("G2_ADMISSION_STOP_RESPONSE_REQUEST_MISMATCH"));
    }
    if fault == G2AdmissionTransportFaultPoint::AfterSpyBeforeResearchStore {
        // Leave SEND_ATTEMPTED durable. Reopen must recover it to
        // OUTCOME_UNKNOWN without re-entering the transport boundary.
        return Err(Error::new("G2_B03F_SIMULATED_CRASH_AFTER_SPY"));
    }
    Ok(result)
}
