//! Small host facade for the single-batch open flow.

use crate::open_context::{OpenRole, TrustedJobBinding};
use crate::open_context_envelope::{HostContextBuilder, HostContextEnvelopeV1, HostContextPlan};
use crate::open_domain::{AcceptedOpenEventRef, OpenProjection, OpenVisibilityReceipt};
use crate::open_jobs::{AttemptBinding, OpenJobStore};
use crate::open_narration::{DisplayPayload, NarrationGate, NarrativeDraft, SafeNarrationGate};
use crate::open_observation::AuthorizedObservation;
use crate::open_pack::WorldPackSnapshot;
use crate::open_research::ResearchCommitRequest;
use crate::open_semantics::{AdmissionDecision, OpenValidator};
use crate::open_storage::{
    OpenFaultPoint, OpenStore, TrustedCandidateRecord, TrustedCommitInput, TrustedDispatchRecord,
};
use crate::open_trusted::{
    DependencyCertificate, OPEN_TRUSTED_BATCH_VERSION, TrustedDispatchSetDraft,
    TrustedDispatchSetSeal, TrustedReadOnlyResult,
};
use crate::open_wire::{OpenCandidateKind, OpenProposal, OpenProposalDraft};
use crate::provider_admission_ledger::{AdmissionIdentity, AuthorityCommitWitness};
use crate::research_context::{AuthoritativePublicSource, ResearchSource};
use crate::research_domain::{PendingCall, ProviderCommitTicket, ResearchRole};
use crate::research_host::ResearchHost;
use crate::{ActionIntent, AuthContext, Error, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

mod execution;
mod product_input_recovery;
mod semantic_material;

pub use execution::MockExecutionHost;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenSubmissionStatus {
    Queued,
    Accepted,
    IdempotentReplay,
    Rejudge,
    Clarify,
    Rejected,
}

/// Fault injection used only by the isolated cross-store recovery proof. The
/// abort models a process dying after OpenRuntime has durably committed its
/// event/projection but before ResearchHost finalizes the provider ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCommitFault {
    AbortAfterOpenCommitBeforeResearchFinalize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSubmission {
    pub job_id: String,
    pub status: OpenSubmissionStatus,
    pub event: Option<AcceptedOpenEventRef>,
}

enum CandidateOrigin<'a> {
    Ordinary,
    OfflineBranchSetup,
    CapturedProduct(&'a mut Option<&'static str>),
}

pub struct OpenRuntime {
    store: OpenStore,
    pack: WorldPackSnapshot,
    branch_id: String,
    jobs: OpenJobStore,
    read_set_digest: String,
    paused: bool,
    model_calls: u64,
    accepted: BTreeMap<String, (String, AcceptedOpenEventRef)>,
    staged: BTreeMap<String, StagedOpenCandidate>,
    trusted_batch_enabled: bool,
    provider_commit_fault: Option<ProviderCommitFault>,
}

#[derive(Debug, Clone)]
struct StagedOpenCandidate {
    validated: crate::ValidatedOpenChanges,
    binding: TrustedJobBinding,
    command_digest: String,
}

fn validate_historical_source_proof(
    proof: &serde_json::Value,
    parent: &crate::OpenProjection,
    pack: &WorldPackSnapshot,
) -> Result<()> {
    let invalid = || Error::new("INVALID_REFERENCE");
    let object = proof.as_object().ok_or_else(invalid)?;
    if object.get("schema").and_then(serde_json::Value::as_str)
        != Some("g2.c4c.historical-fact-proof/1")
    {
        return Err(invalid());
    }
    if object.get("world_id").and_then(serde_json::Value::as_str) != Some(parent.world_id.as_str())
        || object.get("branch_id").and_then(serde_json::Value::as_str)
            != Some(parent.branch_id.as_str())
        || object
            .get("pack_digest")
            .and_then(serde_json::Value::as_str)
            != Some(pack.digest.as_str())
        || object
            .get("head_digest")
            .and_then(serde_json::Value::as_str)
            != Some(parent.head_digest.as_str())
    {
        return Err(invalid());
    }
    let source_seq = object
        .get("source_seq")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(invalid)?;
    let event_seq = object
        .get("event_seq")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(invalid)?;
    if source_seq != parent.seq || event_seq != parent.seq {
        return Err(invalid());
    }
    for key in [
        "event_id",
        "event_digest",
        "event_post_state_digest",
        "receipt_id",
        "observer_id",
    ] {
        if object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err(invalid());
        }
    }
    let source_refs = object
        .get("source_refs")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(invalid)?;
    if source_refs.is_empty()
        || source_refs
            .iter()
            .any(|value| value.as_str().is_none_or(str::is_empty))
    {
        return Err(invalid());
    }
    let typed_fact = object
        .get("typed_fact")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(invalid)?;
    if typed_fact
        .get("subject_ref")
        .and_then(serde_json::Value::as_str)
        != object
            .get("observer_id")
            .and_then(serde_json::Value::as_str)
        || typed_fact
            .get("predicate")
            .and_then(serde_json::Value::as_str)
            != Some("position_changed")
        || typed_fact.get("retired") != Some(&serde_json::Value::Bool(false))
        || typed_fact.get("source_refs") != object.get("source_refs")
    {
        return Err(invalid());
    }
    let fact_object = typed_fact
        .get("object")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(invalid)?;
    if fact_object.get("kind").and_then(serde_json::Value::as_str) != Some("ref")
        || fact_object
            .get("value")
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProductOccurrence {
    Unbound,
    Retryable,
    OneShot,
}

impl OpenRuntime {
    pub(crate) fn advance_product_clock(
        &mut self,
        head: &crate::OpenProjection,
        to: u64,
    ) -> Result<()> {
        self.store.advance_product_clock(head, to)
    }

    pub(crate) fn has_product_grant(&self, slot: &str, actor: &str) -> Result<bool> {
        self.store.has_product_grant(slot, actor)
    }

    pub(crate) fn settle_product_abstention(
        &mut self,
        head: &crate::OpenProjection,
        actor: &str,
        slot: &str,
    ) -> Result<()> {
        if self.store.scheduled_slot.is_some() {
            self.store.yield_product_turn(head, actor, slot)?;
        }
        Ok(())
    }

    // Only the selected actor's commit can consume this scheduling context.
    // Clear it on every Result path, before any mind work or later command.
    pub(crate) fn with_scheduled_slot<T>(
        &mut self,
        slot: Option<String>,
        run: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        self.store.scheduled_slot = slot;
        let result = run(self);
        self.store.scheduled_slot = None;
        result
    }

    pub fn new_in_memory(pack: WorldPackSnapshot) -> Result<Self> {
        Self::new_in_memory_with_branch(pack, "branch-open")
    }

    pub fn new_in_memory_with_branch(
        pack: WorldPackSnapshot,
        branch_id: impl Into<String>,
    ) -> Result<Self> {
        pack.verify()?;
        let branch_id = branch_id.into();
        let store = OpenStore::new_in_memory_with_branch(&pack, &branch_id)?;
        Self::from_store(store, pack, branch_id)
    }

    pub fn create(path: impl AsRef<std::path::Path>, pack: WorldPackSnapshot) -> Result<Self> {
        Self::create_with_branch(path, pack, "branch-open")
    }

    pub fn create_with_branch(
        path: impl AsRef<std::path::Path>,
        pack: WorldPackSnapshot,
        branch_id: impl Into<String>,
    ) -> Result<Self> {
        pack.verify()?;
        let branch_id = branch_id.into();
        let store = OpenStore::create(path, &pack, &branch_id)?;
        Self::from_store(store, pack, branch_id)
    }

    pub fn create_fork_from_projection(
        path: impl AsRef<std::path::Path>,
        pack: WorldPackSnapshot,
        parent: &crate::OpenProjection,
        branch_id: impl Into<String>,
        source_checkpoint_id: &str,
    ) -> Result<Self> {
        Self::create_fork_from_projection_with_historical_source(
            path,
            pack,
            parent,
            branch_id,
            source_checkpoint_id,
            None,
        )
    }

    /// Create a projection fork while binding a separately verified historical
    /// typed-fact proof to the immutable branch-origin metadata. The proof is
    /// intentionally opaque to the general open reducer: callers must provide
    /// the structured proof, and scoped-source validation later requires the
    /// exact same value from this branch origin.
    pub fn create_fork_from_projection_with_historical_source(
        path: impl AsRef<std::path::Path>,
        pack: WorldPackSnapshot,
        parent: &crate::OpenProjection,
        branch_id: impl Into<String>,
        source_checkpoint_id: &str,
        historical_source_proof: Option<serde_json::Value>,
    ) -> Result<Self> {
        pack.verify()?;
        let branch_id = branch_id.into();
        if branch_id.is_empty()
            || branch_id == parent.branch_id
            || source_checkpoint_id.is_empty()
            || parent.world_id != pack.world_id
            || parent.pack_digest != pack.digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let path = path.as_ref();
        if path.exists() {
            return Err(Error::new("STORAGE_ERROR"));
        }
        drop(OpenStore::create(path, &pack, &branch_id)?);
        let mut initial = parent.clone();
        initial.branch_id = branch_id.clone();
        let anchor = crate::LegacyAnchor {
            world_id: pack.world_id.clone(),
            branch_id: branch_id.clone(),
            head_seq: parent.seq,
            head_digest: parent.head_digest.clone(),
            schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
            reducer_version: initial.reducer_for_append(&[]).into(),
            initial_projection: initial,
        };
        OpenStore::persist_legacy_anchor(path, &anchor)?;
        let mut branch_origin = serde_json::json!({
            "version": "r1.open/branch-origin/1",
            "source_branch_id": parent.branch_id,
            "source_seq": parent.seq.to_string(),
            "source_head_digest": parent.head_digest,
            "source_projection_digest": parent.semantic_digest()?,
            "source_checkpoint_id": source_checkpoint_id,
            "branch_id": branch_id,
        });
        if let Some(proof) = historical_source_proof {
            validate_historical_source_proof(&proof, parent, &pack)?;
            branch_origin["historical_source_proof"] = proof;
        }
        OpenStore::persist_branch_origin(path, &branch_origin)?;
        let store = OpenStore::create(path, &pack, &branch_id)?;
        Self::from_store(store, pack, branch_id)
    }

    pub fn open(path: impl AsRef<std::path::Path>, pack: WorldPackSnapshot) -> Result<Self> {
        Self::open_with_branch(path, pack, "branch-open")
    }

    pub fn open_with_branch(
        path: impl AsRef<std::path::Path>,
        pack: WorldPackSnapshot,
        branch_id: impl Into<String>,
    ) -> Result<Self> {
        pack.verify()?;
        let branch_id = branch_id.into();
        let store = OpenStore::create(path, &pack, &branch_id)?;
        Self::from_store(store, pack, branch_id)
    }

    /// Product play requires an initialized history; legacy open callers keep
    /// their original create-or-open contract.
    pub(crate) fn open_existing_with_branch(
        path: impl AsRef<std::path::Path>,
        pack: WorldPackSnapshot,
        branch_id: impl Into<String>,
    ) -> Result<Self> {
        let branch_id = branch_id.into();
        let store = OpenStore::open_existing(path, &pack, &branch_id)?;
        Self::from_store(store, pack, branch_id)
    }

    pub fn create_with_registry(
        path: impl AsRef<std::path::Path>,
        pack: WorldPackSnapshot,
        branch_id: impl Into<String>,
        registry_path: impl AsRef<std::path::Path>,
        writer_lease_id: &str,
    ) -> Result<Self> {
        pack.verify()?;
        let branch_id = branch_id.into();
        let store = OpenStore::create_with_registry(
            path,
            &pack,
            &branch_id,
            registry_path,
            writer_lease_id,
        )?;
        Self::from_store(store, pack, branch_id)
    }

    pub fn open_with_registry(
        path: impl AsRef<std::path::Path>,
        pack: WorldPackSnapshot,
        branch_id: impl Into<String>,
        registry_path: impl AsRef<std::path::Path>,
        writer_lease_id: &str,
    ) -> Result<Self> {
        Self::create_with_registry(path, pack, branch_id, registry_path, writer_lease_id)
    }

    fn from_store(
        mut store: OpenStore,
        pack: WorldPackSnapshot,
        branch_id: String,
    ) -> Result<Self> {
        pack.verify()?;
        store.recover_settlements()?;
        let trusted_batch_enabled = store.trusted_batch_enabled()?;
        if trusted_batch_enabled {
            store.recover_trusted_settlements()?;
        }
        store.recover_mind_updates()?;
        let pending = store.pending_jobs()?;
        let mut jobs = OpenJobStore::default();
        for record in pending {
            jobs.restore(record)?;
        }
        let paused = store.is_paused()?;
        let mut runtime = Self {
            store,
            pack,
            branch_id,
            jobs,
            read_set_digest: "open-read-set-0".into(),
            paused,
            model_calls: 0,
            accepted: BTreeMap::new(),
            staged: BTreeMap::new(),
            trusted_batch_enabled,
            provider_commit_fault: None,
        };
        runtime.rehydrate_staged_candidates()?;
        Ok(runtime)
    }

    pub fn enable_trusted_batch(&mut self, auth: &AuthContext) -> Result<()> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        self.store.enable_trusted_batch()?;
        self.trusted_batch_enabled = true;
        Ok(())
    }

    pub fn accept_trusted_read_only(
        &mut self,
        auth: &AuthContext,
        binding: TrustedJobBinding,
        envelope: HostContextEnvelopeV1,
    ) -> Result<TrustedReadOnlyResult> {
        self.require_trusted_admin(auth)?;
        // This is deliberately a proof-only path. It does not look up,
        // complete, or settle a Job; A3 completion remains owned by the
        // persisted candidate and sealed dispatch state. The store performs
        // the final revalidation and proof audit atomically.
        self.store
            .commit_trusted_read_only_proof(&self.pack, &self.branch_id, &binding, &envelope)
    }

    pub fn begin_dispatch_set(
        &mut self,
        auth: &AuthContext,
        sim_tick_ms: u64,
    ) -> Result<TrustedDispatchSetDraft> {
        self.require_trusted_admin(auth)?;
        if self.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let draft = TrustedDispatchSetDraft {
            dispatch_set_id: trusted_dispatch_id(
                &self.pack.world_id,
                &self.branch_id,
                self.store.run_epoch(),
                self.store.writer_generation(),
                self.store.head_seq()?,
                sim_tick_ms,
                &self.pack.digest,
            )?,
            world_id: self.pack.world_id.clone(),
            branch_id: self.branch_id.clone(),
            run_epoch: self.store.run_epoch(),
            writer_generation: self.store.writer_generation(),
            base_head: self.store.head_seq()?,
            sim_tick_ms,
            pack_digest: self.pack.digest.clone(),
            protocol_version: OPEN_TRUSTED_BATCH_VERSION.into(),
        };
        self.store.begin_trusted_dispatch(&draft)
    }

    pub fn register_dispatched_job(
        &mut self,
        auth: &AuthContext,
        dispatch_set_id: &str,
        job_id: &str,
    ) -> Result<()> {
        self.require_trusted_admin(auth)?;
        self.store.register_trusted_job(dispatch_set_id, job_id)
    }

    pub fn seal_dispatch_set(
        &mut self,
        auth: &AuthContext,
        dispatch_set_id: &str,
    ) -> Result<TrustedDispatchSetSeal> {
        self.require_trusted_admin(auth)?;
        let seal = self.store.seal_trusted_dispatch(dispatch_set_id)?;
        self.store.recover_trusted_settlements()?;
        // Responses staged before the seal are now eligible for the one
        // trusted settlement pass.  The seal itself remains the only action
        // that closes membership; no model response can create or replace it.
        let _ = self.settle_trusted_dispatch(dispatch_set_id, "")?;
        Ok(seal)
    }

    pub fn cancel_dispatched_job(
        &mut self,
        auth: &AuthContext,
        dispatch_set_id: &str,
        job_id: &str,
        reason: &str,
    ) -> Result<OpenSubmission> {
        self.require_trusted_admin(auth)?;
        self.resolve_trusted_terminal(dispatch_set_id, job_id, "CANCELLED", "CANCELLED", reason)
    }

    pub fn timeout_dispatched_job(
        &mut self,
        auth: &AuthContext,
        dispatch_set_id: &str,
        job_id: &str,
        sim_tick_ms: u64,
    ) -> Result<OpenSubmission> {
        self.require_trusted_admin(auth)?;
        let dispatch = self
            .store
            .trusted_dispatch(dispatch_set_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if sim_tick_ms < dispatch.seal.sim_tick_ms {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.resolve_trusted_terminal(
            dispatch_set_id,
            job_id,
            "TIMEOUT",
            "TIMEOUT",
            &format!("sim_tick_ms={sim_tick_ms}"),
        )
    }

    fn resolve_trusted_terminal(
        &mut self,
        dispatch_set_id: &str,
        job_id: &str,
        status: &str,
        outcome_code: &str,
        reason: &str,
    ) -> Result<OpenSubmission> {
        let dispatch = self
            .store
            .trusted_dispatch(dispatch_set_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if !dispatch.seal.members.iter().any(|member| member == job_id) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if dispatch.state == "CLOSED" {
            return Err(Error::new("FRONTIER_CLOSED"));
        }
        self.refresh_jobs_from_storage()?;
        let attempt = self.jobs.begin_attempt(job_id)?;
        let record = self.jobs.record(job_id)?.clone();
        self.store.record_trusted_terminal(
            &TrustedCandidateRecord {
                job_id: job_id.into(),
                dispatch_set_id: dispatch_set_id.into(),
                actor_id: attempt.actor_id_or_none.clone(),
                attempt_id: attempt.attempt_id.clone(),
                proposal_digest: format!("trusted-terminal:{dispatch_set_id}:{job_id}:{status}"),
                raw: None,
                certificate: None,
                status: status.into(),
                rejudge_count: attempt.attempt_no,
            },
            outcome_code,
        )?;
        self.jobs.set_status(job_id, &status.to_ascii_lowercase())?;
        self.store.append_audit(
            &format!("audit-{job_id}-trusted-{status}-reason"),
            &serde_json::json!({
                "outcome_code": outcome_code,
                "job_id": job_id,
                "dispatch_set_id": dispatch_set_id,
                "reason": reason,
                "attempt_id": record.binding.attempt_id,
            }),
        )?;
        if dispatch.state == "SEALED" || dispatch.state == "SETTLING" {
            let _ = self.settle_trusted_dispatch(dispatch_set_id, job_id)?;
        }
        Ok(OpenSubmission {
            job_id: job_id.into(),
            status: OpenSubmissionStatus::Rejected,
            event: None,
        })
    }

    pub fn mock_return_trusted(&mut self, job_id: &str, raw: &[u8]) -> Result<OpenSubmission> {
        if !self.trusted_batch_enabled {
            return Err(Error::new("TRUSTED_MODE_REQUIRED"));
        }
        if self.paused {
            return Err(Error::new("STALE_EPOCH"));
        }
        if self.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let dispatch = self
            .store
            .trusted_dispatch_for_job(job_id)?
            .ok_or_else(|| Error::new("NOT_DISPATCHED"))?;
        let proposal_digest = OpenProposal::parse(raw)?.digest()?;
        if let Some(event) = self.store.lookup_idempotent(job_id, &proposal_digest)? {
            return Ok(OpenSubmission {
                job_id: job_id.into(),
                status: OpenSubmissionStatus::IdempotentReplay,
                event: Some(event),
            });
        }
        self.refresh_jobs_from_storage()?;
        let attempt = self.jobs.begin_attempt(job_id)?;
        let validator = OpenValidator::new(
            self.pack.clone(),
            self.store.run_epoch(),
            self.store.writer_generation(),
            self.store.head_seq()?,
            attempt.read_set_digest.clone(),
        )
        .with_projection(self.store.projection()?);
        match self.store.check_effects(
            validator.validate(&attempt, raw)?,
            &self.store.projection()?,
        )? {
            AdmissionDecision::Ready(validated) => {
                let projection = self.store.projection()?;
                let record = self.jobs.record(job_id)?.clone();
                let certificate = if let Some(envelope) = &record.context_envelope {
                    if !envelope.global_unknown() {
                        HostContextBuilder::revalidate(
                            envelope,
                            &record.binding,
                            &self.pack,
                            &projection,
                        )?;
                    }
                    DependencyCertificate::derive_with_context(&validated, &projection, envelope)?
                } else {
                    DependencyCertificate::derive(&validated, &projection)?
                };
                if certificate.global_unknown() {
                    // Unknown/global dependency is never a candidate for the
                    // bounded S2-06 rejudge path.  Record the conservative
                    // rejection first, then surface the explicit fail-closed
                    // code to the caller; no domain event is emitted.
                    self.store
                        .persist_trusted_candidate(&TrustedCandidateRecord {
                            job_id: job_id.into(),
                            dispatch_set_id: dispatch.seal.dispatch_set_id.clone(),
                            actor_id: attempt.actor_id_or_none.clone(),
                            attempt_id: attempt.attempt_id.clone(),
                            proposal_digest,
                            raw: Some(raw.to_vec()),
                            certificate: Some(certificate),
                            status: "REJECTED".into(),
                            rejudge_count: attempt.attempt_no,
                        })?;
                    self.store.reject_trusted_candidate(
                        &dispatch.seal.dispatch_set_id,
                        job_id,
                        "GLOBAL_UNKNOWN",
                    )?;
                    self.jobs.set_status(job_id, "rejected")?;
                    if dispatch.state == "SEALED" || dispatch.state == "SETTLING" {
                        let _ =
                            self.settle_trusted_dispatch(&dispatch.seal.dispatch_set_id, job_id)?;
                    }
                    return Err(Error::new("GLOBAL_UNKNOWN"));
                }
                self.store
                    .persist_trusted_candidate(&TrustedCandidateRecord {
                        job_id: job_id.into(),
                        dispatch_set_id: dispatch.seal.dispatch_set_id.clone(),
                        actor_id: attempt.actor_id_or_none.clone(),
                        attempt_id: attempt.attempt_id.clone(),
                        proposal_digest,
                        raw: Some(raw.to_vec()),
                        certificate: Some(certificate),
                        status: if dispatch.state == "SEALED" {
                            "READY".into()
                        } else {
                            "READY_BEFORE_SEAL".into()
                        },
                        rejudge_count: attempt.attempt_no,
                    })?;
                if (dispatch.state == "SEALED" || dispatch.state == "SETTLING")
                    && let Some(result) =
                        self.settle_trusted_dispatch(&dispatch.seal.dispatch_set_id, job_id)?
                {
                    return Ok(result);
                }
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: OpenSubmissionStatus::Queued,
                    event: None,
                })
            }
            AdmissionDecision::NeedsClarification { question } => {
                let record = self.jobs.record(job_id)?;
                self.store.record_outcome(
                    job_id,
                    "clarified",
                    record.rejudge_count,
                    &format!("audit-{job_id}-trusted-clarify"),
                    &serde_json::json!({"outcome_code":"NEEDS_CLARIFICATION","job_id":job_id,"question":question}),
                )?;
                self.store
                    .persist_trusted_candidate(&TrustedCandidateRecord {
                        job_id: job_id.into(),
                        dispatch_set_id: dispatch.seal.dispatch_set_id.clone(),
                        actor_id: attempt.actor_id_or_none.clone(),
                        attempt_id: attempt.attempt_id.clone(),
                        proposal_digest,
                        raw: None,
                        certificate: None,
                        status: format!("CLARIFIED:{question}"),
                        rejudge_count: attempt.attempt_no,
                    })?;
                if dispatch.state == "SEALED" || dispatch.state == "SETTLING" {
                    let _ = self.settle_trusted_dispatch(&dispatch.seal.dispatch_set_id, job_id)?;
                }
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: OpenSubmissionStatus::Clarify,
                    event: None,
                })
            }
            AdmissionDecision::Rejected { .. } => {
                let record = self.jobs.record(job_id)?;
                self.store.record_outcome(
                    job_id,
                    "rejected",
                    record.rejudge_count,
                    &format!("audit-{job_id}-trusted-rejected"),
                    &serde_json::json!({"outcome_code":"MODEL_REJECTED","job_id":job_id}),
                )?;
                self.store
                    .persist_trusted_candidate(&TrustedCandidateRecord {
                        job_id: job_id.into(),
                        dispatch_set_id: dispatch.seal.dispatch_set_id.clone(),
                        actor_id: attempt.actor_id_or_none.clone(),
                        attempt_id: attempt.attempt_id,
                        proposal_digest,
                        raw: None,
                        certificate: None,
                        status: "REJECTED".into(),
                        rejudge_count: 0,
                    })?;
                if dispatch.state == "SEALED" || dispatch.state == "SETTLING" {
                    let _ = self.settle_trusted_dispatch(&dispatch.seal.dispatch_set_id, job_id)?;
                }
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: OpenSubmissionStatus::Rejected,
                    event: None,
                })
            }
            AdmissionDecision::Rejudge { reason } => self.trusted_rejudge_or_reject(
                &dispatch,
                job_id,
                &attempt,
                raw,
                &proposal_digest,
                &reason,
            ),
            AdmissionDecision::Paused { .. } => Err(Error::new("WRITER_NOT_ACTIVE")),
        }
    }

    fn refresh_jobs_from_storage(&mut self) -> Result<()> {
        for record in self.store.pending_jobs()? {
            self.jobs.sync_from_storage(record);
        }
        Ok(())
    }

    fn trusted_rejudge_or_reject(
        &mut self,
        dispatch: &TrustedDispatchRecord,
        job_id: &str,
        attempt: &AttemptBinding,
        raw: &[u8],
        proposal_digest: &str,
        reason: &str,
    ) -> Result<OpenSubmission> {
        if attempt.attempt_no < 1 {
            let next = self.jobs.request_rejudge(job_id)?;
            let record = self.jobs.record(job_id)?.clone();
            self.store.persist_pending_job(&record)?;
            self.store
                .persist_trusted_candidate(&TrustedCandidateRecord {
                    job_id: job_id.into(),
                    dispatch_set_id: dispatch.seal.dispatch_set_id.clone(),
                    actor_id: attempt.actor_id_or_none.clone(),
                    attempt_id: next.attempt_id.clone(),
                    proposal_digest: proposal_digest.into(),
                    raw: Some(raw.to_vec()),
                    certificate: None,
                    status: "REJUDGING".into(),
                    rejudge_count: next.attempt_no,
                })?;
            self.store.mark_trusted_rejudge(
                &dispatch.seal.dispatch_set_id,
                job_id,
                next.attempt_no,
                &next.attempt_id,
                reason,
            )?;
            return Ok(OpenSubmission {
                job_id: job_id.into(),
                status: OpenSubmissionStatus::Rejudge,
                event: None,
            });
        }
        self.store.reject_trusted_candidate(
            &dispatch.seal.dispatch_set_id,
            job_id,
            "S206_REJUDGE_EXHAUSTED",
        )?;
        self.jobs.set_status(job_id, "rejected")?;
        Ok(OpenSubmission {
            job_id: job_id.into(),
            status: OpenSubmissionStatus::Rejected,
            event: None,
        })
    }

    fn settle_trusted_dispatch(
        &mut self,
        dispatch_set_id: &str,
        current_job_id: &str,
    ) -> Result<Option<OpenSubmission>> {
        'retry: loop {
            let dispatch = self
                .store
                .trusted_dispatch(dispatch_set_id)?
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            if dispatch.state != "SEALED" && dispatch.state != "SETTLING" {
                return Ok(None);
            }
            if dispatch.world_id != self.pack.world_id
                || dispatch.branch_id != self.branch_id
                || dispatch.run_epoch != self.store.run_epoch()
                || dispatch.writer_generation != self.store.writer_generation()
                || dispatch.pack_digest != self.pack.digest
            {
                return Err(Error::new("STALE_EPOCH"));
            }
            if dispatch.base_head > self.store.head_seq()? {
                return Err(Error::new("STALE_READ_SET"));
            }
            let candidates = self.store.trusted_candidates(dispatch_set_id)?;
            let all_terminal = dispatch.seal.members.iter().all(|job_id| {
                candidates
                    .iter()
                    .find(|candidate| &candidate.job_id == job_id)
                    .is_some_and(|candidate| {
                        matches!(
                            candidate.status.as_str(),
                            "READY"
                                | "READY_BEFORE_SEAL"
                                | "REJECTED"
                                | "ACCEPTED"
                                | "CANCELLED"
                                | "TIMEOUT"
                        ) || candidate.status.starts_with("CLARIFIED:")
                    })
            });
            if !all_terminal {
                return Ok(None);
            }
            let mut working_projection = self.store.projection()?;
            let mut inputs = Vec::new();
            let mut accepted_certificates = Vec::new();
            for job_id in &dispatch.seal.ordered_job_ids {
                let Some(candidate) = candidates
                    .iter()
                    .find(|candidate| &candidate.job_id == job_id)
                else {
                    continue;
                };
                if !matches!(candidate.status.as_str(), "READY" | "READY_BEFORE_SEAL") {
                    continue;
                }
                let raw = candidate
                    .raw
                    .as_deref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                self.refresh_jobs_from_storage()?;
                let record = self.jobs.record(job_id)?.clone();
                if working_projection.seq < record.binding.base_head {
                    return Err(Error::new("STALE_READ_SET"));
                }
                if working_projection.seq > record.binding.base_head
                    && record.context_envelope.is_none()
                {
                    // The current host path does not persist a complete proof
                    // of the model's actual world/fact/rule reads.  A
                    // structural certificate is therefore insufficient to
                    // justify automatic rebase after an earlier prefix has
                    // changed the projection.  Keep the safe prefix and
                    // reject this candidate instead of synthesizing a new
                    // attempt at the current head.
                    self.store.reject_trusted_candidate(
                        dispatch_set_id,
                        job_id,
                        "GLOBAL_UNKNOWN",
                    )?;
                    self.jobs.set_status(job_id, "rejected")?;
                    continue 'retry;
                }
                let attempt = trusted_attempt_from_record(&record, candidate);
                if let Some(envelope) = &record.context_envelope
                    && let Err(error) = HostContextBuilder::revalidate(
                        envelope,
                        &record.binding,
                        &self.pack,
                        &working_projection,
                    )
                {
                    let known_conflict = candidate
                        .certificate
                        .as_ref()
                        .filter(|_| !envelope.global_unknown())
                        .is_some_and(|candidate_certificate| {
                            !candidate_certificate.global_unknown()
                                && accepted_certificates.iter().any(
                                    |prior: &DependencyCertificate| {
                                        matches!(
                                            DependencyCertificate::relation(
                                                prior,
                                                candidate_certificate,
                                            ),
                                            crate::DependencyRelation::Conflict
                                        )
                                    },
                                )
                        });
                    if error.code() != "GLOBAL_UNKNOWN" || !known_conflict {
                        // Revalidation can fail because the envelope is
                        // incomplete, stale, tampered with, or otherwise
                        // outside the authenticated dependency boundary.  Only
                        // For a non-unknown persisted envelope, GLOBAL_UNKNOWN
                        // means an authenticated source value changed while
                        // the persisted certificate still proves a conflict
                        // with the accepted prefix.  Integrity, binding,
                        // identity, authorization, and explicit unknown
                        // dependencies must not turn a structural conflict
                        // into an automatic rebase.
                        self.store.reject_trusted_candidate(
                            dispatch_set_id,
                            job_id,
                            "GLOBAL_UNKNOWN",
                        )?;
                        self.jobs.set_status(job_id, "rejected")?;
                        continue 'retry;
                    }
                    let response = self.trusted_rejudge_or_reject(
                        &dispatch,
                        job_id,
                        &attempt,
                        raw,
                        &candidate.proposal_digest,
                        "S206_CONFLICT",
                    )?;
                    if response.status == OpenSubmissionStatus::Rejected {
                        continue 'retry;
                    }
                    return Ok((job_id == current_job_id).then_some(response));
                }
                let validator = OpenValidator::new(
                    self.pack.clone(),
                    self.store.run_epoch(),
                    self.store.writer_generation(),
                    attempt.base_head,
                    attempt.read_set_digest.clone(),
                )
                .with_projection(working_projection.clone());
                let validated = match self
                    .store
                    .check_effects(validator.validate(&attempt, raw)?, &working_projection)?
                {
                    AdmissionDecision::Ready(validated) => validated,
                    AdmissionDecision::Rejudge { reason } => {
                        let response = self.trusted_rejudge_or_reject(
                            &dispatch,
                            job_id,
                            &attempt,
                            raw,
                            &candidate.proposal_digest,
                            &reason,
                        )?;
                        if response.status == OpenSubmissionStatus::Rejected {
                            continue 'retry;
                        }
                        return Ok((job_id == current_job_id).then_some(response));
                    }
                    AdmissionDecision::NeedsClarification { .. }
                    | AdmissionDecision::Rejected { .. }
                    | AdmissionDecision::Paused { .. } => {
                        self.store.reject_trusted_candidate(
                            dispatch_set_id,
                            job_id,
                            "S206_REVALIDATION_REJECTED",
                        )?;
                        self.jobs.set_status(job_id, "rejected")?;
                        continue 'retry;
                    }
                };
                let certificate = if let Some(envelope) = &record.context_envelope {
                    DependencyCertificate::derive_with_context(
                        &validated,
                        &working_projection,
                        envelope,
                    )?
                } else {
                    DependencyCertificate::derive(&validated, &working_projection)?
                };
                if certificate.global_unknown()
                    || accepted_certificates
                        .iter()
                        .any(|prior: &DependencyCertificate| {
                            matches!(
                                DependencyCertificate::relation(prior, &certificate),
                                crate::DependencyRelation::Conflict
                                    | crate::DependencyRelation::GlobalUnknown
                            )
                        })
                {
                    let response = self.trusted_rejudge_or_reject(
                        &dispatch,
                        job_id,
                        &attempt,
                        raw,
                        &candidate.proposal_digest,
                        if certificate.global_unknown() {
                            "GLOBAL_UNKNOWN"
                        } else {
                            "S206_CONFLICT"
                        },
                    )?;
                    if response.status == OpenSubmissionStatus::Rejected {
                        continue 'retry;
                    }
                    return Ok((job_id == current_job_id).then_some(response));
                }
                let mut binding = binding_from_attempt(&attempt, &self.pack, &self.branch_id);
                binding.job_context_digest = record.binding.job_context_digest.clone();
                let next_projection = self.store.preview_trusted_event(
                    &working_projection,
                    &validated,
                    &binding,
                    &record.request_digest,
                )?;
                accepted_certificates.push(certificate.clone());
                inputs.push(TrustedCommitInput {
                    dispatch_set_id: dispatch_set_id.into(),
                    validated,
                    binding,
                    command_digest: record.request_digest,
                    certificate,
                    context_envelope: record.context_envelope.clone(),
                });
                working_projection = next_projection;
            }
            let ordered_inputs: Vec<String> = inputs
                .iter()
                .map(|input| input.binding.job_id.clone())
                .collect();
            if !ordered_inputs.is_empty() {
                self.store
                    .prepare_trusted_settlement(dispatch_set_id, &ordered_inputs)?;
            }
            let events = self.store.commit_trusted_batch(&inputs)?;
            self.store
                .finalize_trusted_settlement(dispatch_set_id, &ordered_inputs)?;
            let current_candidate = candidates
                .iter()
                .find(|candidate| candidate.job_id == current_job_id);
            if let Some(index) = ordered_inputs
                .iter()
                .position(|job_id| job_id == current_job_id)
            {
                return Ok(Some(OpenSubmission {
                    job_id: current_job_id.into(),
                    status: OpenSubmissionStatus::Accepted,
                    event: events.get(index).cloned(),
                }));
            }
            if current_candidate.is_some_and(|candidate| candidate.status.starts_with("CLARIFIED:"))
            {
                return Ok(Some(OpenSubmission {
                    job_id: current_job_id.into(),
                    status: OpenSubmissionStatus::Clarify,
                    event: None,
                }));
            }
            if current_candidate.is_some_and(|candidate| candidate.status == "REJECTED") {
                return Ok(Some(OpenSubmission {
                    job_id: current_job_id.into(),
                    status: OpenSubmissionStatus::Rejected,
                    event: None,
                }));
            }
            return Ok(None);
        }
    }

    fn require_trusted_admin(&self, auth: &AuthContext) -> Result<()> {
        if !self.trusted_batch_enabled {
            return Err(Error::new("TRUSTED_MODE_REQUIRED"));
        }
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        Ok(())
    }

    fn rehydrate_staged_candidates(&mut self) -> Result<()> {
        self.store.recover_settlements()?;
        for record in self.store.pending_jobs()? {
            self.jobs.sync_from_storage(record);
        }
        self.staged.retain(|job_id, _| {
            self.jobs
                .record(job_id)
                .is_ok_and(|record| record.status == "candidate_staged")
        });
        let records = self.jobs.records();
        for record in records {
            if record.status != "candidate_staged" || self.staged.contains_key(&record.job_id) {
                continue;
            }
            let Some(raw) = record.candidate_raw.as_deref() else {
                return Err(Error::new("CORRUPT_STATE"));
            };
            let attempt = self.jobs.begin_attempt(&record.job_id)?;
            if attempt.run_epoch != self.store.run_epoch()
                || attempt.writer_generation != self.store.writer_generation()
            {
                self.jobs.set_status(&record.job_id, "rejected")?;
                let rejected = self.jobs.record(&record.job_id)?;
                self.store.record_outcome(
                    &record.job_id,
                    &rejected.status,
                    rejected.rejudge_count,
                    &format!("audit-{}-stale-stage", record.job_id),
                    &serde_json::json!({
                        "outcome_code": "STALE_STAGED_CANDIDATE",
                        "job_id": record.job_id,
                        "attempt_id": attempt.attempt_id,
                    }),
                )?;
                continue;
            }
            let validator = OpenValidator::new(
                self.pack.clone(),
                self.store.run_epoch(),
                self.store.writer_generation(),
                self.store.head_seq()?,
                self.read_set_digest.clone(),
            )
            .with_projection(self.store.projection()?);
            let AdmissionDecision::Ready(validated) = validator.validate(&attempt, raw)? else {
                return Err(Error::new("CORRUPT_STATE"));
            };
            self.staged.insert(
                record.job_id.clone(),
                StagedOpenCandidate {
                    validated,
                    binding: binding_from_attempt(&attempt, &self.pack, &self.branch_id),
                    command_digest: record.request_digest,
                },
            );
        }
        Ok(())
    }

    pub fn submit_text(&mut self, auth: AuthContext, text: &str) -> Result<OpenSubmission> {
        self.submit_text_with_role(auth, text, OpenRole::ActorIntent, None)
    }

    pub fn submit_text_with_host_context(
        &mut self,
        auth: AuthContext,
        text: &str,
        plan: HostContextPlan,
    ) -> Result<OpenSubmission> {
        self.submit_text_with_role(auth, text, OpenRole::ActorIntent, Some(plan))
    }

    pub fn submit_npc_speech(&mut self, auth: AuthContext, text: &str) -> Result<OpenSubmission> {
        self.submit_text_with_role(auth, text, OpenRole::NpcSpeech, None)
    }

    pub fn submit_npc_speech_with_host_context(
        &mut self,
        auth: AuthContext,
        text: &str,
        plan: HostContextPlan,
    ) -> Result<OpenSubmission> {
        self.submit_text_with_role(auth, text, OpenRole::NpcSpeech, Some(plan))
    }

    fn submit_text_with_role(
        &mut self,
        auth: AuthContext,
        text: &str,
        role: OpenRole,
        context_plan: Option<HostContextPlan>,
    ) -> Result<OpenSubmission> {
        let job_id = self.store.allocate_job_id()?;
        self.submit_text_with_role_and_job_id(auth, text, role, context_plan, job_id)
    }

    fn submit_text_with_role_and_job_id(
        &mut self,
        auth: AuthContext,
        text: &str,
        role: OpenRole,
        context_plan: Option<HostContextPlan>,
        job_id: String,
    ) -> Result<OpenSubmission> {
        self.submit_owned_text(auth, text, role, context_plan, job_id, None)
    }

    fn submit_owned_text(
        &mut self,
        auth: AuthContext,
        text: &str,
        role: OpenRole,
        context_plan: Option<HostContextPlan>,
        job_id: String,
        origin: Option<&str>,
    ) -> Result<OpenSubmission> {
        self.submit_text_with_sources(auth, text, role, context_plan, job_id, origin, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_text_with_sources(
        &mut self,
        auth: AuthContext,
        text: &str,
        role: OpenRole,
        context_plan: Option<HostContextPlan>,
        job_id: String,
        origin: Option<&str>,
        source_manifest: Option<Vec<String>>,
    ) -> Result<OpenSubmission> {
        if self.paused || self.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if job_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if text.is_empty() || text.len() > 20_000 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let actor = match (&auth, role) {
            (AuthContext::Administrator, OpenRole::WorldProposer)
                if job_id.starts_with("host-local-rule:") && origin == Some(job_id.as_str()) =>
            {
                None
            }
            (AuthContext::Player, OpenRole::ActorIntent) => Some("player".into()),
            (AuthContext::Npc(actor), OpenRole::ActorIntent | OpenRole::NpcSpeech) => {
                Some(actor.clone())
            }
            _ => return Err(Error::new("UNAUTHORIZED")),
        };
        let allowed_source_refs =
            source_manifest.unwrap_or_else(|| self.pack.authorized_source_refs(actor.as_deref()));
        let mut binding = TrustedJobBinding {
            job_id: job_id.clone(),
            attempt_id: format!("{job_id}-attempt-0"),
            world_id: self.pack.world_id.clone(),
            branch_id: self.branch_id.clone(),
            actor_id_or_none: actor,
            role,
            origin_command_id: origin.unwrap_or(&job_id).to_owned(),
            idempotency_key: job_id.clone(),
            writer_generation: self.store.writer_generation(),
            run_epoch: self.store.run_epoch(),
            base_head: self.store.head_seq()?,
            read_set_digest: self.read_set_digest.clone(),
            allowed_source_refs,
            world_pack_digest: self.pack.digest.clone(),
            schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
            job_context_digest: None,
            deadline_sim_time_ms: 0,
            remaining_budget: 2,
        };
        let context_envelope = context_plan
            .map(|plan| {
                HostContextBuilder::build(&binding, &self.pack, &self.store.projection()?, &plan)
            })
            .transpose()?;
        if let Some(envelope) = &context_envelope {
            binding.read_set_digest = envelope.digest().into();
            binding.job_context_digest = Some(envelope.digest().into());
        }
        let request_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(text.as_bytes()))
        );
        let record = self
            .jobs
            .queue_with_context(binding, request_digest, context_envelope)?;
        self.store.persist_pending_job(&record)?;
        Ok(OpenSubmission {
            job_id,
            status: OpenSubmissionStatus::Queued,
            event: None,
        })
    }

    /// A synchronous product command cannot participate in another
    /// caller's arbitration. Only reuse an unstarted job explicitly tagged
    /// by this host, at exactly the same state and with the same request.
    fn resume_or_queue_product_job(
        &mut self,
        auth: AuthContext,
        text: &str,
        origin: &str,
        fixed_id: Option<String>,
    ) -> Result<OpenSubmission> {
        if self.paused || self.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let records = self.store.pending_jobs()?;
        let mut active = records.iter().filter(|r| {
            matches!(
                r.status.as_str(),
                "queued" | "rejudging" | "candidate_staged"
            )
        });
        if let Some(record) = active.next() {
            if active.next().is_some()
                || record.binding.origin_command_id != origin
                || fixed_id.as_ref().is_some_and(|id| id != &record.job_id)
            {
                return Err(Error::new("PRODUCT_JOB_CONFLICT"));
            }
            let actor = match &auth {
                AuthContext::Player => "player",
                AuthContext::Npc(id) => id,
                _ => return Err(Error::new("UNAUTHORIZED")),
            };
            let b = &record.binding;
            if record.status != "queued"
                || record.rejudge_count != 0
                || record.candidate_raw.is_some()
                || record.context_envelope.is_some()
                || b.job_id != record.job_id
                || b.role != OpenRole::ActorIntent
                || b.actor_id_or_none.as_deref() != Some(actor)
                || b.base_head != self.store.head_seq()?
                || b.run_epoch != self.store.run_epoch()
                || b.writer_generation != self.store.writer_generation()
                || b.world_id != self.pack.world_id
                || b.world_pack_digest != self.pack.digest
                || b.branch_id != self.branch_id
                || record.request_digest
                    != format!(
                        "sha256:{:x}",
                        base16ct::HexDisplay(&Sha256::digest(text.as_bytes()))
                    )
            {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            self.jobs.sync_from_storage(record.clone());
            return Ok(OpenSubmission {
                job_id: record.job_id.clone(),
                status: OpenSubmissionStatus::Queued,
                event: None,
            });
        }
        let id = match fixed_id {
            Some(id) => id,
            None => self.store.allocate_job_id()?,
        };
        self.submit_owned_text(auth, text, OpenRole::ActorIntent, None, id, Some(origin))
    }

    pub(crate) fn submit_seed_batch(
        &mut self,
        auth: AuthContext,
        mode: &str,
        actor: &str,
    ) -> Result<OpenSubmission> {
        let origin = format!("product-seed:{}:{actor}:{mode}", self.store.head_seq()?);
        self.resume_or_queue_product_job(auth, mode, &origin, None)
    }

    pub fn mock_return(&mut self, job_id: &str, raw: &[u8]) -> Result<OpenSubmission> {
        self.accept_candidate(job_id, raw)
    }

    fn accept_candidate(&mut self, job_id: &str, raw: &[u8]) -> Result<OpenSubmission> {
        self.accept_candidate_from(job_id, raw, CandidateOrigin::Ordinary)
    }

    fn accept_candidate_from(
        &mut self,
        job_id: &str,
        raw: &[u8],
        origin: CandidateOrigin<'_>,
    ) -> Result<OpenSubmission> {
        if self.paused {
            return Err(Error::new("STALE_EPOCH"));
        }
        if self.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if self.trusted_batch_enabled && self.store.trusted_dispatch_for_job(job_id)?.is_some() {
            return Err(Error::new("TRUSTED_ENTRY_REQUIRED"));
        }
        let proposal_digest = OpenProposal::parse(raw)?.digest()?;
        if let Some((digest, event)) = self.accepted.get(job_id).cloned() {
            if proposal_digest != digest {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            let mut replay = event;
            replay.idempotent_replay = true;
            return Ok(OpenSubmission {
                job_id: job_id.into(),
                status: OpenSubmissionStatus::IdempotentReplay,
                event: Some(replay),
            });
        }
        if let Some(event) = self.store.lookup_idempotent(job_id, &proposal_digest)? {
            return Ok(OpenSubmission {
                job_id: job_id.into(),
                status: OpenSubmissionStatus::IdempotentReplay,
                event: Some(event),
            });
        }
        self.rehydrate_staged_candidates()?;
        let attempt = self.jobs.begin_attempt(job_id)?;
        let validator = OpenValidator::new(
            self.pack.clone(),
            self.store.run_epoch(),
            self.store.writer_generation(),
            self.store.head_seq()?,
            self.read_set_digest.clone(),
        )
        .with_projection(self.store.projection()?);
        let validator = if matches!(origin, CandidateOrigin::OfflineBranchSetup) {
            validator.for_branch_setup()
        } else {
            validator
        };
        let decision = match (
            validator
                .validate(&attempt, raw)
                .and_then(|d| self.store.check_effects(d, &self.store.projection()?)),
            origin,
        ) {
            (Err(error), CandidateOrigin::CapturedProduct(rejected))
                if matches!(error.code(), "UNAUTHORIZED_SOURCE" | "INVALID_REFERENCE")
                    && attempt.world_pack_digest == validator.pack_digest()
                    && attempt.world_id == validator.pack().world_id
                    && attempt.branch_id == self.branch_id
                    && attempt.job_ref == job_id =>
            {
                // This is an actual, normalized provider response and a known
                // no-write admission decision. Retain the code and close this
                // ticket as a negative. Never classify a store/epoch failure
                // or an uncertain write as a semantic result.
                *rejected = Some(error.code());
                AdmissionDecision::Rejected {
                    code: error.code(),
                    reason: None,
                }
            }
            (decision, _) => decision?,
        };
        match decision {
            AdmissionDecision::Ready(validated) => {
                let trusted = binding_from_attempt(&attempt, &self.pack, &self.branch_id);
                let command_digest = self.jobs.record(job_id)?.request_digest.clone();
                if self.jobs.has_unresolved_peer(
                    job_id,
                    attempt.base_head,
                    attempt.run_epoch,
                    attempt.writer_generation,
                ) || self.store.pending_jobs()?.iter().any(|candidate| {
                    candidate.job_id != job_id
                        && candidate.binding.base_head == attempt.base_head
                        && candidate.binding.run_epoch == attempt.run_epoch
                        && candidate.binding.writer_generation == attempt.writer_generation
                        && matches!(
                            candidate.status.as_str(),
                            "queued" | "rejudging" | "candidate_staged"
                        )
                }) || self.staged.values().any(|candidate| {
                    candidate.validated.base_head() == attempt.base_head
                        && candidate.binding.run_epoch == attempt.run_epoch
                        && candidate.binding.writer_generation == attempt.writer_generation
                }) {
                    self.store.ensure_candidate_group(
                        attempt.base_head,
                        attempt.run_epoch,
                        attempt.writer_generation,
                    )?;
                    self.jobs.set_candidate(job_id, raw)?;
                    self.jobs.set_status(job_id, "candidate_staged")?;
                    let record = self.jobs.record(job_id)?;
                    self.store.persist_pending_job(record)?;
                    self.rehydrate_staged_candidates()?;
                    self.staged.insert(
                        job_id.into(),
                        StagedOpenCandidate {
                            validated,
                            binding: trusted,
                            command_digest,
                        },
                    );
                    return self.settle_staged_candidate(
                        job_id,
                        attempt.base_head,
                        attempt.run_epoch,
                        attempt.writer_generation,
                    );
                }
                let event =
                    self.store
                        .commit_with_command_digest(&validated, &trusted, &command_digest)?;
                self.accepted.insert(
                    job_id.into(),
                    (validated.proposal_digest().into(), event.clone()),
                );
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: if event.idempotent_replay {
                        OpenSubmissionStatus::IdempotentReplay
                    } else {
                        OpenSubmissionStatus::Accepted
                    },
                    event: Some(event),
                })
            }
            AdmissionDecision::Rejudge { reason } => {
                let _ = self.jobs.request_rejudge(job_id)?;
                let record = self.jobs.record(job_id)?;
                self.store.record_outcome(
                    job_id,
                    &record.status,
                    record.rejudge_count,
                    &format!("audit-{job_id}-{}", attempt.attempt_id),
                    &serde_json::json!({
                        "outcome_code": "REJUDGE",
                        "job_id": job_id,
                        "attempt_id": attempt.attempt_id,
                        "reason": reason,
                    }),
                )?;
                self.try_settle_group(
                    attempt.base_head,
                    attempt.run_epoch,
                    attempt.writer_generation,
                )?;
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: OpenSubmissionStatus::Rejudge,
                    event: None,
                })
            }
            AdmissionDecision::NeedsClarification { question } => {
                let record = self.jobs.record(job_id)?;
                self.store.record_outcome(
                    job_id,
                    "clarified",
                    record.rejudge_count,
                    &format!("audit-{job_id}-{}", attempt.attempt_id),
                    &serde_json::json!({
                        "outcome_code": "NEEDS_CLARIFICATION",
                        "job_id": job_id,
                        "attempt_id": attempt.attempt_id,
                        "question": question,
                    }),
                )?;
                self.jobs.set_status(job_id, "clarified")?;
                self.try_settle_group(
                    attempt.base_head,
                    attempt.run_epoch,
                    attempt.writer_generation,
                )?;
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: OpenSubmissionStatus::Clarify,
                    event: None,
                })
            }
            AdmissionDecision::Rejected { code, reason } => {
                let record = self.jobs.record(job_id)?;
                self.store.record_outcome(
                    job_id,
                    "rejected",
                    record.rejudge_count,
                    &format!("audit-{job_id}-{}", attempt.attempt_id),
                    &serde_json::json!({
                        "outcome_code": code,
                        "reason_code": reason,
                        "job_id": job_id,
                        "attempt_id": attempt.attempt_id,
                    }),
                )?;
                self.jobs.set_status(job_id, "rejected")?;
                self.try_settle_group(
                    attempt.base_head,
                    attempt.run_epoch,
                    attempt.writer_generation,
                )?;
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: OpenSubmissionStatus::Rejected,
                    event: None,
                })
            }
            AdmissionDecision::Paused { code } => {
                let record = self.jobs.record(job_id)?;
                self.store.record_outcome(
                    job_id,
                    "rejected",
                    record.rejudge_count,
                    &format!("audit-{job_id}-{}", attempt.attempt_id),
                    &serde_json::json!({
                        "outcome_code": code,
                        "job_id": job_id,
                        "attempt_id": attempt.attempt_id,
                    }),
                )?;
                self.jobs.set_status(job_id, "rejected")?;
                self.try_settle_group(
                    attempt.base_head,
                    attempt.run_epoch,
                    attempt.writer_generation,
                )?;
                Ok(OpenSubmission {
                    job_id: job_id.into(),
                    status: OpenSubmissionStatus::Rejected,
                    event: None,
                })
            }
        }
    }

    /// Commit an accepted OpenRuntime outcome and its research projection
    /// through the same SQLite transaction. The request is consumed even when
    /// validation or fault injection rejects the commit.
    pub fn mock_return_with_research(
        &mut self,
        job_id: &str,
        raw: &[u8],
        research: ResearchCommitRequest,
    ) -> Result<OpenSubmission> {
        self.store.set_pending_research_commit(Some(research));
        let result = self.mock_return(job_id, raw);
        self.store.set_pending_research_commit(None);
        result
    }

    pub fn mock_return_with_action_intent(
        &mut self,
        job_id: &str,
        raw: &[u8],
        intent: ActionIntent,
        research: ResearchCommitRequest,
    ) -> Result<OpenSubmission> {
        intent.validate()?;
        self.store.set_pending_action_intent(Some(intent));
        let result = self.mock_return_with_research(job_id, raw, research);
        self.store.set_pending_action_intent(None);
        result
    }

    /// Product-only bridge for a typed player action. The original player
    /// command is the durable job request; the host supplies the candidate
    /// envelope and the existing OpenValidator/reducer/storage path remains
    /// the authority. This is deliberately narrower than a general raw
    /// candidate API and does not expose SQL or model-controlled IDs.
    pub fn product_submit_player_action(
        &mut self,
        command_text: &str,
        intent: ActionIntent,
    ) -> Result<OpenSubmission> {
        self.product_submit_actor_action(AuthContext::Player, command_text, intent, None)
    }

    /// Allocate a new user input occurrence, not a digest of its text. Retries
    /// must carry the token already allocated for that occurrence.
    pub(crate) fn allocate_product_input_occurrence(&mut self) -> Result<String> {
        self.store.allocate_job_id()
    }

    pub(crate) fn product_submit_player_occurrence(
        &mut self,
        command_text: &str,
        intent: ActionIntent,
    ) -> Result<OpenSubmission> {
        self.submit_bound_player_input(command_text, intent, ProductOccurrence::Retryable)
    }

    /// A console input has no retry handle after it returns an error. Retire
    /// only its own conclusively uncommitted job so later commands can proceed.
    pub(crate) fn submit_new_player_input(
        &mut self,
        command_text: &str,
        intent: ActionIntent,
    ) -> Result<OpenSubmission> {
        self.submit_bound_player_input(command_text, intent, ProductOccurrence::OneShot)
    }

    fn submit_bound_player_input(
        &mut self,
        command_text: &str,
        intent: ActionIntent,
        occurrence: ProductOccurrence,
    ) -> Result<OpenSubmission> {
        let research = ResearchCommitRequest {
            record_id: format!("product-player-record:{}", intent.intent_id),
            scheduler_key: intent.intent_id.clone(),
            actor_id: "player".into(),
            mind_update: None,
        };
        self.submit_typed_product_action(
            AuthContext::Player,
            command_text,
            intent,
            Some(research),
            occurrence,
        )
    }

    /// Product bridge for a typed action owned by either the player or an NPC.
    /// The caller supplies only a validated intent; the Open proposal and its
    /// source scope are still created by this trusted host facade.
    pub fn product_submit_actor_action(
        &mut self,
        auth: AuthContext,
        command_text: &str,
        intent: ActionIntent,
        research: Option<ResearchCommitRequest>,
    ) -> Result<OpenSubmission> {
        self.submit_typed_product_action(
            auth,
            command_text,
            intent,
            research,
            ProductOccurrence::Unbound,
        )
    }

    fn submit_typed_product_action(
        &mut self,
        auth: AuthContext,
        command_text: &str,
        intent: ActionIntent,
        research: Option<ResearchCommitRequest>,
        occurrence: ProductOccurrence,
    ) -> Result<OpenSubmission> {
        if command_text.trim().is_empty() || command_text.len() > 20_000 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        intent.validate()?;
        let actor_id = match &auth {
            AuthContext::Player => "player".to_owned(),
            AuthContext::Npc(actor_id) if !actor_id.is_empty() => actor_id.clone(),
            _ => return Err(Error::new("UNAUTHORIZED")),
        };
        let source_ref = self
            .pack
            .authorized_source_refs(Some(&actor_id))
            .into_iter()
            .next()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let (job_id, candidate_id) = if occurrence != ProductOccurrence::Unbound {
            let id = format!(
                "product-input-{:x}",
                base16ct::HexDisplay(&Sha256::digest(intent.intent_id.as_bytes()))
            );
            let material = serde_json::to_vec(&(command_text, &intent))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let candidate = format!(
                "product-occurrence-{:x}",
                base16ct::HexDisplay(&Sha256::digest(material))
            );
            (id, candidate)
        } else {
            let id = self.submit_text(auth.clone(), command_text)?.job_id;
            let candidate = format!(
                "product-{actor_id}-{:x}",
                base16ct::HexDisplay(&Sha256::digest(
                    format!("{actor_id}:{command_text}").as_bytes()
                ))
            );
            (id, candidate)
        };
        let raw = serde_json::to_vec(&serde_json::json!({
            "schema_version": crate::open_wire::OPEN_SCHEMA_VERSION,
            "job_ref": job_id,
            "candidate_id": candidate_id,
            "candidate_kind": "provider_action",
            "disposition": "propose",
            "reasoning_summary": "trusted product player action",
            "evidence_refs": [source_ref],
            "unknowns": [],
            "changes": []
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let proposal = OpenProposal::parse(&raw)?;
        let proposal_digest = proposal.digest()?;
        let origin = if occurrence == ProductOccurrence::OneShot {
            format!(
                "{}{proposal_digest}",
                product_input_recovery::ONE_SHOT_ORIGIN
            )
        } else {
            candidate_id
        };
        if occurrence != ProductOccurrence::Unbound {
            if self
                .store
                .lookup_idempotent(&job_id, &proposal_digest)?
                .is_some()
            {
                return self.accept_candidate(&job_id, &raw);
            }
            self.resume_or_queue_product_job(auth, command_text, &origin, Some(job_id.clone()))?;
        }
        #[cfg(test)]
        if occurrence != ProductOccurrence::Unbound {
            product_occurrence_tests::cut_after_product_enqueue();
        }
        self.store.set_pending_action_intent(Some(intent));
        self.store.set_pending_research_commit(research);
        let result = self.accept_candidate(&job_id, &raw);
        self.store.set_pending_action_intent(None);
        self.store.set_pending_research_commit(None);
        if result.is_err() && occurrence == ProductOccurrence::OneShot {
            if let Some(record) = self.store.pending_jobs()?.iter().find(|r| {
                r.job_id == job_id && r.binding.origin_command_id == origin && r.status == "queued"
            }) {
                self.retire_uncommitted_player_input(record, &proposal_digest)?;
            }
        }
        result
    }

    pub(crate) fn mock_return_with_trusted_action_intent(
        &mut self,
        job_id: &str,
        raw: &[u8],
        intent: ActionIntent,
        research: ResearchCommitRequest,
    ) -> Result<OpenSubmission> {
        intent.validate()?;
        self.store.set_pending_action_intent(Some(intent));
        self.store.set_pending_trusted_mock_scenario(true);
        let result = self.mock_return_with_research(job_id, raw, research);
        self.store.set_pending_trusted_mock_scenario(false);
        self.store.set_pending_action_intent(None);
        result
    }

    /// Commit one provider-emitted generic OpenProposal through the same
    /// OpenValidator/reducer/storage path as every other open candidate.
    ///
    /// The model supplies only the semantic draft. Provider identity, job
    /// binding, candidate identity, and the ActorIntent role are sealed here;
    /// no typed action or experience/mind storage API is involved.
    pub(crate) fn commit_provider_open_proposal(
        &mut self,
        research_host: &mut ResearchHost,
        ticket: &ProviderCommitTicket,
        outcome: &crate::RoleOutcome,
        draft: &OpenProposalDraft,
        research: ResearchCommitRequest,
    ) -> Result<OpenSubmission> {
        research_host.verify_provider_commit_ticket(ticket, outcome)?;
        if ticket.world_id != self.pack.world_id
            || ticket.branch_id != self.branch_id
            || ticket.pack_digest != self.pack.digest
        {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        let proposal_digest = draft.digest()?;
        if outcome.role != ResearchRole::ActorIntent
            || outcome.output.kind != "act"
            || outcome.principal.is_empty()
            || outcome.job_id.is_empty()
            || outcome.call_id.is_empty()
            || !is_sha256_digest(&outcome.request_digest)
            || !is_sha256_digest(&outcome.context_digest)
            || !is_sha256_digest(&outcome.response_digest)
            || outcome.output.digest()? != outcome.output_digest
            || outcome.output.text != format!("open_proposal:{proposal_digest}")
        {
            return Err(Error::new("UNSUPPORTED_ROLE_OUTPUT"));
        }
        outcome
            .output
            .validate(ResearchRole::ActorIntent, &outcome.job_id)?;

        let provider_job_id = format!(
            "provider-open-{:x}",
            base16ct::HexDisplay(&Sha256::digest(outcome.call_id.as_bytes()))
        );
        let candidate_id = format!("provider-open-{}", outcome.response_digest);
        let proposal = draft.to_host_proposal(
            &provider_job_id,
            &candidate_id,
            OpenCandidateKind::ActorOutcome,
        )?;
        let raw = serde_json::to_vec(&proposal).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let parsed_digest = OpenProposal::parse(&raw)?.digest()?;
        let provider_command = serde_json::to_string(&serde_json::json!({
            "provider_role": "actor_open_proposal",
            "provider_call_id": outcome.call_id,
            "provider_job_id": outcome.job_id,
            "provider_request_digest": outcome.request_digest,
            "provider_context_digest": outcome.context_digest,
            "provider_response_digest": outcome.response_digest,
            "provider_output_digest": outcome.output_digest,
            "proposal_digest": parsed_digest,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;

        if self.accepted.contains_key(&provider_job_id)
            || self
                .store
                .lookup_idempotent(&provider_job_id, &parsed_digest)?
                .is_some()
        {
            let result = self.accept_candidate(&provider_job_id, &raw)?;
            let accepted = Self::open_proposal_was_accepted(&result);
            self.abort_after_open_commit_if_requested();
            research_host.finalize_provider_commit_with_authority(
                ticket,
                outcome.clone(),
                accepted,
            )?;
            return Ok(result);
        }

        research_host.verify_product_open_context(outcome, &self.projection()?)?;
        if !self.check_provider_pending_jobs(&provider_job_id)? {
            let auth = if outcome.principal == "player" {
                AuthContext::Player
            } else {
                AuthContext::Npc(outcome.principal.clone())
            };
            let context = research_host.proposal_context(ticket)?;
            let source_refs = self.product_proposal_citations(&context)?;
            self.submit_text_with_sources(
                auth,
                &provider_command,
                OpenRole::ActorIntent,
                None,
                provider_job_id.clone(),
                None,
                Some(source_refs),
            )?;
        }

        let mut rejected = None;
        self.store.set_pending_research_commit(Some(research));
        let result = self.accept_candidate_from(
            &provider_job_id,
            &raw,
            CandidateOrigin::CapturedProduct(&mut rejected),
        );
        self.store.set_pending_research_commit(None);
        let result = result?;
        if result.status == OpenSubmissionStatus::Rejudge {
            // There is no second authorized product response for this slot.
            // Keep the first rejudgment audit but do not strand a writable
            // pending job or send an implicit retry.
            self.cancel_job(
                &provider_job_id,
                "Rejudgment not executed in this product slot",
            )?;
        }
        let accepted = Self::open_proposal_was_accepted(&result);
        self.abort_after_open_commit_if_requested();
        research_host.finalize_provider_commit_with_authority(ticket, outcome.clone(), accepted)?;
        if let Some(code) = rejected {
            return Err(Error::new(code));
        }
        Ok(result)
    }

    /// Commit one accepted provider ActorIntent through the production
    /// OpenRuntime validator/reducer/storage path.  The provider output is
    /// treated as a typed action intent only; it cannot create or activate an
    /// actor and it never uses a mock-return entry point.
    pub fn commit_provider_role_outcome(
        &mut self,
        research_host: &mut ResearchHost,
        ticket: &ProviderCommitTicket,
        outcome: &crate::RoleOutcome,
        research: ResearchCommitRequest,
    ) -> Result<OpenSubmission> {
        research_host.verify_provider_commit_ticket(ticket, outcome)?;
        if ticket.world_id != self.pack.world_id
            || ticket.branch_id != self.branch_id
            || ticket.pack_digest != self.pack.digest
        {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        if outcome.role != crate::ResearchRole::ActorIntent
            || outcome.output.kind != "act"
            || outcome.principal.is_empty()
            || outcome.job_id.is_empty()
            || outcome.call_id.is_empty()
            || research.actor_id != outcome.principal
            || !is_sha256_digest(&outcome.request_digest)
            || !is_sha256_digest(&outcome.context_digest)
            || !is_sha256_digest(&outcome.response_digest)
            || outcome.output.digest()? != outcome.output_digest
        {
            return Err(Error::new("UNSUPPORTED_ROLE_OUTPUT"));
        }
        outcome
            .output
            .validate(crate::ResearchRole::ActorIntent, &outcome.job_id)?;
        let action_intent: ActionIntent =
            serde_json::from_str(&outcome.output.text).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        action_intent.validate()?;
        let source_ref = self
            .pack
            .authorized_source_refs(Some(&outcome.principal))
            .into_iter()
            .next()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let provider_job_id = format!(
            "provider-{:x}",
            base16ct::HexDisplay(&Sha256::digest(outcome.call_id.as_bytes()))
        );
        let provider_command = serde_json::to_string(&serde_json::json!({
            "provider_role": "actor_intent",
            "provider_call_id": outcome.call_id,
            "provider_job_id": outcome.job_id,
            "provider_request_digest": outcome.request_digest,
            "provider_context_digest": outcome.context_digest,
            "provider_response_digest": outcome.response_digest,
            "provider_output_digest": outcome.output_digest,
            "action_intent": action_intent,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let raw = serde_json::to_vec(&serde_json::json!({
            "schema_version": crate::open_wire::OPEN_SCHEMA_VERSION,
            "job_ref": provider_job_id,
            "candidate_id": format!("provider-action-{}", outcome.response_digest),
            "candidate_kind": "provider_action",
            "disposition": "propose",
            "reasoning_summary": "accepted provider ActorIntent through the bounded reducer",
            "evidence_refs": [source_ref],
            "unknowns": [],
            "changes": []
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let proposal_digest = OpenProposal::parse(&raw)?.digest()?;
        if self.accepted.contains_key(&provider_job_id)
            || self
                .store
                .lookup_idempotent(&provider_job_id, &proposal_digest)?
                .is_some()
        {
            let result = self.accept_candidate(&provider_job_id, &raw)?;
            let world_effect_applied = self.provider_world_effect_applied(&result)?;
            self.abort_after_open_commit_if_requested();
            research_host.finalize_provider_commit_with_authority(
                ticket,
                outcome.clone(),
                world_effect_applied,
            )?;
            return Ok(result);
        }
        research_host.verify_product_open_context(outcome, &self.projection()?)?;
        if !self.check_provider_pending_jobs(&provider_job_id)? {
            let auth = if outcome.principal == "player" {
                AuthContext::Player
            } else {
                AuthContext::Npc(outcome.principal.clone())
            };
            self.submit_text_with_role_and_job_id(
                auth,
                &provider_command,
                OpenRole::ActorIntent,
                None,
                provider_job_id.clone(),
            )?;
        }
        self.store.set_pending_action_intent(Some(action_intent));
        self.store.set_pending_research_commit(Some(research));
        let result = self.accept_candidate(&provider_job_id, &raw);
        self.store.set_pending_action_intent(None);
        self.store.set_pending_research_commit(None);
        let result = result?;
        let world_effect_applied = self.provider_world_effect_applied(&result)?;
        self.abort_after_open_commit_if_requested();
        research_host.finalize_provider_commit_with_authority(
            ticket,
            outcome.clone(),
            world_effect_applied,
        )?;
        Ok(result)
    }

    /// Commit one host-validated provider MindInterpreter outcome through the
    /// production OpenRuntime/storage path. The Open event intentionally has
    /// no world changes; its only durable side effect is the receipt-backed
    /// ResearchMindUpdate applied by OpenStorage after the event transaction.
    pub(crate) fn commit_provider_mind_outcome(
        &mut self,
        research_host: &mut ResearchHost,
        ticket: &ProviderCommitTicket,
        outcome: &crate::RoleOutcome,
        research: ResearchCommitRequest,
    ) -> Result<OpenSubmission> {
        research_host.verify_provider_commit_ticket(ticket, outcome)?;
        if ticket.world_id != self.pack.world_id
            || ticket.branch_id != self.branch_id
            || ticket.pack_digest != self.pack.digest
        {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        let Some(mind_update) = research.mind_update.as_ref() else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        if outcome.role != ResearchRole::MindInterpreter
            || outcome.output.kind != "mind_update"
            || outcome.principal.is_empty()
            || outcome.job_id.is_empty()
            || outcome.call_id.is_empty()
            || research.actor_id != outcome.principal
            || mind_update.actor_id != outcome.principal
            || mind_update.receipt_refs.is_empty()
            || !is_sha256_digest(&outcome.request_digest)
            || !is_sha256_digest(&outcome.context_digest)
            || !is_sha256_digest(&outcome.response_digest)
            || outcome.output.digest()? != outcome.output_digest
        {
            return Err(Error::new("UNSUPPORTED_ROLE_OUTPUT"));
        }
        outcome
            .output
            .validate(ResearchRole::MindInterpreter, &outcome.job_id)?;
        let source_ref = self
            .pack
            .authorized_source_refs(Some(&outcome.principal))
            .into_iter()
            .next()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let provider_job_id = format!(
            "provider-mind-{:x}",
            base16ct::HexDisplay(&Sha256::digest(outcome.call_id.as_bytes()))
        );
        let provider_command = serde_json::to_string(&serde_json::json!({
            "provider_role": "mind_interpreter",
            "provider_call_id": outcome.call_id,
            "provider_job_id": outcome.job_id,
            "provider_request_digest": outcome.request_digest,
            "provider_context_digest": outcome.context_digest,
            "provider_response_digest": outcome.response_digest,
            "provider_output_digest": outcome.output_digest,
            "mind_update": mind_update,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let raw = serde_json::to_vec(&serde_json::json!({
            "schema_version": crate::open_wire::OPEN_SCHEMA_VERSION,
            "job_ref": provider_job_id,
            "candidate_id": format!("provider-mind-{}", outcome.response_digest),
            "candidate_kind": "provider_action",
            "disposition": "propose",
            "reasoning_summary": "accepted provider MindInterpreter through the bounded no-world-fact bridge",
            "evidence_refs": [source_ref],
            "unknowns": [],
            "changes": []
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let proposal_digest = OpenProposal::parse(&raw)?.digest()?;
        if self.accepted.contains_key(&provider_job_id)
            || self
                .store
                .lookup_idempotent(&provider_job_id, &proposal_digest)?
                .is_some()
        {
            let result = self.accept_candidate(&provider_job_id, &raw)?;
            research_host.finalize_provider_commit_with_authority(
                ticket,
                outcome.clone(),
                false,
            )?;
            return Ok(result);
        }
        if !self.check_provider_pending_jobs(&provider_job_id)? {
            self.submit_text_with_role_and_job_id(
                AuthContext::Npc(outcome.principal.clone()),
                &provider_command,
                OpenRole::ActorIntent,
                None,
                provider_job_id.clone(),
            )?;
        }
        self.store.set_pending_research_commit(Some(research));
        let result = self.accept_candidate(&provider_job_id, &raw);
        self.store.set_pending_research_commit(None);
        let result = result?;
        research_host.finalize_provider_commit_with_authority(ticket, outcome.clone(), false)?;
        Ok(result)
    }

    /// A resolved foreign job can remain in the pending ledger as evidence,
    /// including an interrupted one-shot product input. It does not compete
    /// with a new provider commit. Unresolved or unknown foreign states still
    /// block, and a matching job keeps its existing binding and retry path.
    fn check_provider_pending_jobs(&self, provider_job_id: &str) -> Result<bool> {
        let mut matching_job_exists = false;
        for record in self.store.pending_jobs()? {
            if record.job_id == provider_job_id {
                matching_job_exists = true;
            } else if !matches!(record.status.as_str(), "rejected" | "clarified") {
                return Err(Error::new("PROVIDER_CONCURRENCY_BLOCKED"));
            }
        }
        Ok(matching_job_exists)
    }

    fn provider_world_effect_applied(&self, submission: &OpenSubmission) -> Result<bool> {
        let Some(event_ref) = submission.event.as_ref() else {
            return Ok(false);
        };
        let event = self
            .events()?
            .into_iter()
            .find(|event| event.event_id == event_ref.event_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        Ok(event.normalized_changes.iter().any(|change| {
            matches!(
                change.op.as_str(),
                "fact_assert" | "utterance_record" | "action_wait"
            )
        }))
    }

    fn open_proposal_was_accepted(submission: &OpenSubmission) -> bool {
        matches!(
            submission.status,
            OpenSubmissionStatus::Accepted | OpenSubmissionStatus::IdempotentReplay
        ) && submission.event.is_some()
    }

    /// Bridge one accepted, actor-bound ResearchHost outcome into the existing
    /// OpenRuntime validator/reducer path.  This is intentionally a narrow
    /// Mock speech bridge: free-text research `act` is not treated as a world
    /// mutation and must still pass the normal OpenProposal admission path.
    pub fn mock_return_research_role_outcome(
        &mut self,
        outcome: &crate::RoleOutcome,
        research: ResearchCommitRequest,
    ) -> Result<OpenSubmission> {
        if outcome.role != crate::ResearchRole::ActorIntent
            || !matches!(outcome.output.kind.as_str(), "act" | "speak")
            || outcome.principal.is_empty()
            || research.actor_id != outcome.principal
        {
            return Err(Error::new("UNSUPPORTED_ROLE_OUTPUT"));
        }
        let source_ref = self
            .pack
            .authorized_source_refs(Some(&outcome.principal))
            .into_iter()
            .next()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let (queued, raw, action_intent) = if outcome.output.kind == "act" {
            let intent: ActionIntent = serde_json::from_str(&outcome.output.text)
                .map_err(|_| Error::new("INVALID_SCHEMA"))?;
            intent.validate()?;
            let queued = self.submit_text(
                AuthContext::Npc(outcome.principal.clone()),
                &outcome.output.text,
            )?;
            let raw = serde_json::to_vec(&serde_json::json!({
                "schema_version": crate::open_wire::OPEN_SCHEMA_VERSION,
                "job_ref": queued.job_id,
                "candidate_id": "research-role-action",
                "candidate_kind": "actor_outcome",
                "disposition": "propose",
                "reasoning_summary": "accepted ResearchHost Mock ActionIntent",
                "evidence_refs": [source_ref],
                "unknowns": [],
                "changes": [
                    {
                        "op_key": "research-role-action-entity",
                        "op": "entity_create",
                        "source_refs": [source_ref],
                        "local_ref": "$actor",
                        "semantic_kind": "actor",
                        "label": outcome.principal,
                        "profile_text": "Mock actor materialized for a typed ActionIntent"
                    },
                    {
                        "op_key": "research-role-action",
                        "op": "actor_activate",
                        "source_refs": [source_ref],
                        "actor_ref": "$actor",
                        "mind_seed_receipt_refs": [],
                        "activation_reason": "validated_action_intent"
                    }
                ]
            }))
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            (queued, raw, Some(intent))
        } else {
            let queued = self.submit_npc_speech(
                AuthContext::Npc(outcome.principal.clone()),
                &outcome.output.text,
            )?;
            let raw = serde_json::to_vec(&serde_json::json!({
                "schema_version": crate::open_wire::OPEN_SCHEMA_VERSION,
                "job_ref": queued.job_id,
                "candidate_id": "research-role-speech",
                "candidate_kind": "npc_utterance",
                "disposition": "propose",
                "reasoning_summary": "accepted ResearchHost Mock speech outcome",
                "evidence_refs": [source_ref],
                "unknowns": [],
                "changes": [{
                    "op_key": "research-role-speech",
                    "op": "utterance_record",
                    "source_refs": [source_ref],
                    "speaker_ref": outcome.principal,
                    "speaker_job_ref": queued.job_id,
                    "listener_refs": ["player"],
                    "channel": "spoken",
                    "exact_text": outcome.output.text
                }]
            }))
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            (queued, raw, None)
        };
        self.store.set_pending_action_intent(action_intent);
        self.mock_return_with_research(&queued.job_id, &raw, research)
    }

    fn settle_staged_candidate(
        &mut self,
        current_job_id: &str,
        base_head: u64,
        run_epoch: u64,
        writer_generation: u64,
    ) -> Result<OpenSubmission> {
        let Some(members) =
            self.store
                .candidate_group_members(base_head, run_epoch, writer_generation)?
        else {
            return Ok(OpenSubmission {
                job_id: current_job_id.into(),
                status: OpenSubmissionStatus::Queued,
                event: None,
            });
        };
        let pending = self.store.pending_jobs()?;
        let all_members_terminal_or_staged = members.iter().all(|member_id| {
            pending
                .iter()
                .find(|record| &record.job_id == member_id)
                .is_none_or(|record| {
                    matches!(
                        record.status.as_str(),
                        "candidate_staged" | "clarified" | "rejected"
                    )
                })
        });
        if !all_members_terminal_or_staged {
            return Ok(OpenSubmission {
                job_id: current_job_id.into(),
                status: OpenSubmissionStatus::Queued,
                event: None,
            });
        }
        let mut group: Vec<(String, StagedOpenCandidate)> = self
            .staged
            .iter()
            .filter(|(_, candidate)| {
                members.contains(&candidate.binding.job_id)
                    && pending.iter().any(|record| {
                        record.job_id == candidate.binding.job_id
                            && record.status == "candidate_staged"
                    })
                    && candidate.validated.base_head() == base_head
                    && candidate.binding.run_epoch == run_epoch
                    && candidate.binding.writer_generation == writer_generation
            })
            .map(|(job_id, candidate)| (job_id.clone(), candidate.clone()))
            .collect();
        if group.is_empty() {
            return Ok(OpenSubmission {
                job_id: current_job_id.into(),
                status: OpenSubmissionStatus::Queued,
                event: None,
            });
        }
        group.sort_by(|left, right| {
            left.1
                .validated
                .proposal_digest()
                .cmp(right.1.validated.proposal_digest())
                .then_with(|| left.0.cmp(&right.0))
        });
        let (winner_id, winner) = group[0].clone();
        let group_id = format!("open-group-{base_head}-{run_epoch}-{writer_generation}");
        let losers: Vec<(String, String)> = group
            .iter()
            .filter(|(job_id, _)| job_id != &winner_id)
            .map(|(job_id, candidate)| {
                (
                    job_id.clone(),
                    candidate.validated.proposal_digest().to_string(),
                )
            })
            .collect();
        self.store
            .prepare_settlement(&group_id, &winner_id, &losers)?;
        let event = self.store.commit_with_command_digest(
            &winner.validated,
            &winner.binding,
            &winner.command_digest,
        )?;
        self.accepted.insert(
            winner_id.clone(),
            (winner.validated.proposal_digest().into(), event.clone()),
        );
        self.jobs.set_status(&winner_id, "accepted")?;
        self.store.finalize_settlement(&group_id)?;
        for record in self.store.pending_jobs()? {
            if record.binding.base_head == base_head
                && record.binding.run_epoch == run_epoch
                && record.binding.writer_generation == writer_generation
                && !members.contains(&record.job_id)
                && matches!(
                    record.status.as_str(),
                    "queued" | "rejudging" | "candidate_staged"
                )
            {
                self.jobs.sync_from_storage(record.clone());
                self.jobs.set_status(&record.job_id, "rejected")?;
                let rejected = self.jobs.record(&record.job_id)?;
                self.store.record_outcome(
                    &record.job_id,
                    "rejected",
                    rejected.rejudge_count,
                    &format!("audit-{}-group-closed", record.job_id),
                    &serde_json::json!({
                        "outcome_code": "GROUP_CLOSED",
                        "job_id": record.job_id,
                        "winner_job_id": winner_id,
                    }),
                )?;
            }
        }
        for (job_id, _candidate) in group {
            if job_id == winner_id {
                continue;
            }
            self.jobs.set_status(&job_id, "rejected")?;
        }
        let remove_ids: Vec<String> = self
            .staged
            .iter()
            .filter(|(_, candidate)| {
                candidate.validated.base_head() == base_head
                    && candidate.binding.run_epoch == run_epoch
                    && candidate.binding.writer_generation == writer_generation
            })
            .map(|(job_id, _)| job_id.clone())
            .collect();
        for job_id in remove_ids {
            self.staged.remove(&job_id);
        }
        if current_job_id == winner_id {
            Ok(OpenSubmission {
                job_id: current_job_id.into(),
                status: OpenSubmissionStatus::Accepted,
                event: Some(event),
            })
        } else {
            Ok(OpenSubmission {
                job_id: current_job_id.into(),
                status: OpenSubmissionStatus::Rejected,
                event: None,
            })
        }
    }

    fn try_settle_group(
        &mut self,
        base_head: u64,
        run_epoch: u64,
        writer_generation: u64,
    ) -> Result<()> {
        if self
            .store
            .candidate_group_members(base_head, run_epoch, writer_generation)?
            .is_some()
        {
            let _ = self.settle_staged_candidate("", base_head, run_epoch, writer_generation)?;
        }
        Ok(())
    }

    pub fn cancel_job(&mut self, job_id: &str, reason: &str) -> Result<OpenSubmission> {
        if self.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        self.rehydrate_staged_candidates()?;
        let attempt = self.jobs.begin_attempt(job_id)?;
        let record = self.jobs.record(job_id)?.clone();
        self.jobs.set_status(job_id, "rejected")?;
        self.store.record_outcome(
            job_id,
            "rejected",
            record.rejudge_count,
            &format!("audit-{job_id}-cancelled"),
            &serde_json::json!({
                "outcome_code": "CANCELLED",
                "job_id": job_id,
                "attempt_id": attempt.attempt_id,
                "reason": reason,
            }),
        )?;
        self.try_settle_group(
            attempt.base_head,
            attempt.run_epoch,
            attempt.writer_generation,
        )?;
        Ok(OpenSubmission {
            job_id: job_id.into(),
            status: OpenSubmissionStatus::Rejected,
            event: None,
        })
    }

    pub fn pause(&mut self) -> Result<()> {
        self.store
            .invalidate_trusted_dispatches("PAUSED_TRUSTED_DISPATCH")?;
        self.invalidate_staged_candidates("PAUSED_STAGED_CANDIDATE")?;
        self.store.set_paused_with_control_audit(true)?;
        self.paused = true;
        Ok(())
    }
    pub fn reopen(&mut self) -> Result<()> {
        self.store.set_paused_with_control_audit(false)?;
        self.paused = false;
        Ok(())
    }

    fn invalidate_staged_candidates(&mut self, outcome_code: &str) -> Result<()> {
        let ids: Vec<String> = self.staged.keys().cloned().collect();
        for job_id in ids {
            self.jobs.set_status(&job_id, "rejected")?;
            let record = self.jobs.record(&job_id)?;
            self.store.record_outcome(
                &job_id,
                &record.status,
                record.rejudge_count,
                &format!("audit-{job_id}-staged-invalidated"),
                &serde_json::json!({
                    "outcome_code": outcome_code,
                    "job_id": job_id,
                }),
            )?;
            self.staged.remove(&job_id);
        }
        Ok(())
    }
    pub fn replay_offline(&self) -> Result<OpenProjection> {
        self.store.replay_offline()
    }
    pub fn replay_state(&self) -> Result<crate::OpenReplayState> {
        self.store.replay_state()
    }
    pub fn read_actor(
        &self,
        auth: &AuthContext,
        actor_id: &str,
    ) -> Result<Vec<AuthorizedObservation>> {
        let authorized = match auth {
            AuthContext::Player => actor_id == "player",
            AuthContext::Npc(actor) => actor == actor_id,
            AuthContext::ResearcherReadOnly | AuthContext::Administrator => true,
        };
        if !authorized {
            return Err(Error::new("UNAUTHORIZED"));
        }
        AuthorizedObservation::from_projection(&self.store.projection()?, actor_id)
    }
    pub fn read_player(&self, auth: &AuthContext) -> Result<Vec<AuthorizedObservation>> {
        self.read_actor(auth, "player")
    }
    pub fn render_player_narration(
        &self,
        auth: &AuthContext,
        observation_id: &str,
        draft: NarrativeDraft,
    ) -> Result<DisplayPayload> {
        let observation = self
            .read_player(auth)?
            .into_iter()
            .find(|observation| observation.observation_id == observation_id)
            .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        let result = SafeNarrationGate::default().render_verified(&observation, draft.clone())?;
        let record_id = format!("narration-{}", self.store.narration_count()? + 1);
        self.store.append_narration(
            &record_id,
            &serde_json::json!({
                "observation_id": observation_id,
                "draft": draft,
                "result": result,
            }),
        )?;
        Ok(result)
    }
    /// Match the expected proposal to the durable witness for this exact event.
    pub(crate) fn committed_proposal_matches(
        &self,
        event: &crate::open_domain::OpenAcceptedEvent,
        proposal_digest: &str,
    ) -> Result<bool> {
        match self
            .store
            .lookup_idempotent(&event.job_ref, proposal_digest)
        {
            Ok(witness) => Ok(witness.is_some_and(|witness| {
                witness.event_id == event.event_id
                    && witness.seq == event.seq
                    && witness.event_digest == event.event_digest
            })),
            Err(error) if error.code() == "IDEMPOTENCY_MISMATCH" => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn events(&self) -> Result<Vec<crate::open_domain::OpenAcceptedEvent>> {
        self.store.events()
    }
    pub fn projection(&self) -> Result<OpenProjection> {
        self.store.projection()
    }

    pub(crate) fn initial_projection(&self) -> OpenProjection {
        self.store.initial_projection()
    }

    /// Reopen orchestration may advance the ResearchStore epoch before the
    /// next cross-store call is prepared.  Expose the already durable Open
    /// epoch so the B03E offline proof can align both authorities without
    /// manufacturing a new call or touching the transport seam.
    pub fn run_epoch(&self) -> u64 {
        self.store.run_epoch()
    }

    /// Persisted pause state used by the product session to keep the Open and
    /// Research writers on the same lifecycle fence.
    pub fn is_paused(&self) -> Result<bool> {
        self.store.is_paused()
    }

    pub fn advance_epoch(&mut self) -> Result<()> {
        self.store.advance_epoch()?;
        self.paused = self.store.is_paused()?;
        Ok(())
    }

    /// Re-read the persisted OpenRuntime event/projection after the provider
    /// outcome has been reduced.  The returned witness is the only credential
    /// accepted by the B03D admission ledger for a committed slot.
    pub fn authority_commit_witness(
        &self,
        submission: &OpenSubmission,
        ticket: &ProviderCommitTicket,
        identity: &AdmissionIdentity,
        response_digest: &str,
    ) -> Result<AuthorityCommitWitness> {
        let stop = || Error::new("G2_ADMISSION_STOP_AUTHORITY_WITNESS_MISMATCH");
        if !is_sha256_digest(response_digest)
            || ticket.call_id != identity.call_id
            || ticket.provider_request_digest != identity.request_digest
            || ticket.response_digest != response_digest
            || ticket.world_id != identity.world_id
            || ticket.branch_id != identity.branch_id
            || ticket.principal != identity.actor
            || ticket.role != ResearchRole::ActorIntent.as_str()
            || ticket.material_digest != identity.material_digest
            || ticket.context_digest != identity.context_digest
            || ticket.run_epoch != identity.run_epoch
            || ticket.pack_digest != self.pack.digest
            || identity.role != ResearchRole::ActorIntent.as_str()
        {
            return Err(stop());
        }
        let event_ref = submission
            .event
            .as_ref()
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_AUTHORITY_EVENT_REQUIRED"))?;
        let event = self
            .events()?
            .into_iter()
            .find(|event| event.event_id == event_ref.event_id)
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_AUTHORITY_EVENT_REQUIRED"))?;
        let projection = self.projection()?;
        let provider_job_id = format!(
            "provider-{:x}",
            base16ct::HexDisplay(&Sha256::digest(ticket.call_id.as_bytes()))
        );
        if event_ref.seq != event.seq
            || event_ref.event_digest != event.event_digest
            || submission.job_id != provider_job_id
            || event.job_ref != submission.job_id
            || event.world_id != identity.world_id
            || event.branch_id != identity.branch_id
            || event.pack_digest != self.pack.digest
            || event.previous_event_digest != identity.head_digest
            || projection.world_id != identity.world_id
            || projection.branch_id != identity.branch_id
            || projection.seq != event.seq
            || projection.head_digest != event.event_digest
        {
            return Err(stop());
        }
        AuthorityCommitWitness::from_runtime_facts(
            &identity.batch_id,
            &identity.slot,
            &ticket.call_id,
            &ticket.provider_request_digest,
            response_digest,
            &event.world_id,
            &event.branch_id,
            &identity.head_digest,
            &projection.head_digest,
            &ticket.run_epoch,
            &event.event_id,
            &event.event_digest,
            event.seq,
            &event.post_state_digest,
        )
    }

    /// C4's MindInterpreter counterpart to the ActorIntent authority
    /// witness. It proves the no-world-fact Open event and the resulting head
    /// before the admission ledger is allowed to mark the proposal committed.
    pub(crate) fn mind_admission_commit_witness(
        &self,
        submission: &OpenSubmission,
        ticket: &ProviderCommitTicket,
        identity: &AdmissionIdentity,
        response_digest: &str,
    ) -> Result<AuthorityCommitWitness> {
        let stop = || Error::new("G2_ADMISSION_STOP_AUTHORITY_WITNESS_MISMATCH");
        if !is_sha256_digest(response_digest)
            || ticket.call_id != identity.call_id
            || ticket.provider_request_digest != identity.request_digest
            || ticket.response_digest != response_digest
            || ticket.world_id != identity.world_id
            || ticket.branch_id != identity.branch_id
            || ticket.principal != identity.actor
            || ticket.role != ResearchRole::MindInterpreter.as_str()
            || ticket.material_digest != identity.material_digest
            || ticket.context_digest != identity.context_digest
            || ticket.run_epoch != identity.run_epoch
            || ticket.pack_digest != self.pack.digest
            || identity.role != ResearchRole::MindInterpreter.as_str()
        {
            return Err(stop());
        }
        let event_ref = submission
            .event
            .as_ref()
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_AUTHORITY_EVENT_REQUIRED"))?;
        let event = self
            .events()?
            .into_iter()
            .find(|event| event.event_id == event_ref.event_id)
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_AUTHORITY_EVENT_REQUIRED"))?;
        let projection = self.projection()?;
        let provider_job_id = format!(
            "provider-mind-{:x}",
            base16ct::HexDisplay(&Sha256::digest(ticket.call_id.as_bytes()))
        );
        if event_ref.seq != event.seq
            || event_ref.event_digest != event.event_digest
            || submission.job_id != provider_job_id
            || event.job_ref != submission.job_id
            || event.world_id != identity.world_id
            || event.branch_id != identity.branch_id
            || event.pack_digest != self.pack.digest
            || event.previous_event_digest != identity.head_digest
            || projection.world_id != identity.world_id
            || projection.branch_id != identity.branch_id
            || projection.seq != event.seq
            || projection.head_digest != event.event_digest
        {
            return Err(stop());
        }
        AuthorityCommitWitness::from_runtime_facts(
            &identity.batch_id,
            &identity.slot,
            &ticket.call_id,
            &ticket.provider_request_digest,
            response_digest,
            &event.world_id,
            &event.branch_id,
            &identity.head_digest,
            &projection.head_digest,
            &ticket.run_epoch,
            &event.event_id,
            &event.event_digest,
            event.seq,
            &event.post_state_digest,
        )
    }

    pub fn host_context_envelope(
        &self,
        job_id: &str,
    ) -> Result<Option<crate::HostContextEnvelopeV1>> {
        Ok(self.jobs.record(job_id)?.context_envelope.clone())
    }
    pub fn receipt_count(&self) -> Result<u64> {
        self.store.receipt_count()
    }
    pub fn outbox_count(&self) -> Result<u64> {
        self.store.outbox_count()
    }
    pub fn research_record_count(&self) -> Result<u64> {
        self.store.research_record_count()
    }
    pub fn mind_update_count(&self) -> Result<u64> {
        self.store.mind_update_count()
    }
    pub fn pending_mind_intent_count(&self) -> Result<u64> {
        self.store.pending_mind_intent_count()
    }
    pub fn recover_mind_updates(&mut self) -> Result<()> {
        self.store.recover_mind_updates()
    }
    pub fn research_action_intent_count(&self) -> Result<u64> {
        self.store.action_intent_count()
    }

    pub fn research_action_intent_execution(
        &self,
        intent_id: &str,
    ) -> Result<Option<serde_json::Value>> {
        self.store.action_intent_execution(intent_id)
    }

    pub fn typed_lock_view(
        &self,
        auth: &AuthContext,
        lock_id: &str,
    ) -> Result<Option<serde_json::Value>> {
        match auth {
            AuthContext::Npc(actor_id) if !actor_id.is_empty() => {}
            AuthContext::ResearcherReadOnly | AuthContext::Administrator => {}
            _ => return Err(Error::new("UNAUTHORIZED")),
        }
        self.store.typed_lock_view(lock_id)
    }

    pub fn typed_lock_public_source(
        &self,
        auth: &AuthContext,
        lock_id: &str,
    ) -> Result<Option<AuthoritativePublicSource>> {
        let Some(view) = self.typed_lock_view(auth, lock_id)? else {
            return Ok(None);
        };
        let projection = self.projection()?;
        let projection_digest = projection.semantic_digest()?;
        let mut payload = view;
        payload["source_provenance"] = serde_json::json!({
            "world_id": projection.world_id,
            "branch_id": projection.branch_id,
            "event_head_seq": projection.seq.to_string(),
            "event_head_digest": projection.head_digest,
            "projection_digest": projection_digest,
        });
        let source = ResearchSource::new_public(
            &self.pack.world_id,
            &self.branch_id,
            &format!("typed-lock-state:{lock_id}"),
            "persisted_typed_lock_state",
            payload,
        )?;
        AuthoritativePublicSource::from_persisted_projection(
            source,
            &projection.world_id,
            &projection.branch_id,
            &projection.seq.to_string(),
            &projection.head_digest,
            &projection_digest,
        )
        .map(Some)
    }

    pub fn validate_authoritative_public_source(
        &self,
        source: &AuthoritativePublicSource,
    ) -> Result<()> {
        let projection = self.projection()?;
        if source
            .matches_projection(&projection)
            .map_err(|_| Error::new("UNAUTHORIZED_SOURCE"))?
        {
            Ok(())
        } else {
            Err(Error::new("UNAUTHORIZED_SOURCE"))
        }
    }

    /// The only public preparation façade for authoritative sources. It binds
    /// source freshness to this OpenRuntime projection before ResearchHost can
    /// construct or persist a PendingCall.
    pub fn prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
        &self,
        research_host: &mut ResearchHost,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        authoritative_sources: &[AuthoritativePublicSource],
    ) -> Result<PendingCall> {
        let projection = self.projection()?;
        for source in authoritative_sources {
            let matches = source
                .matches_projection(&projection)
                .map_err(|_| Error::new("UNAUTHORIZED_SOURCE"))?;
            if !matches {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
        }
        research_host
            .prepare_call_for_actor_with_material_and_authoritative_public_sources_after_guard(
                role,
                job_id,
                principal,
                material_digest,
                authoritative_sources,
            )
    }

    /// Prepare an actor-scoped research call only after each memory, belief,
    /// or retrieval source has been matched to this runtime's current branch
    /// projection.  Raw `ResearchSource` values are not trusted provenance:
    /// this guard checks the persisted receipt/event/mind rows before the
    /// ResearchHost constructs a PendingCall.
    pub fn prepare_research_call_for_actor_with_material_and_scoped_sources(
        &self,
        research_host: &mut ResearchHost,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        scoped_sources: &[ResearchSource],
    ) -> Result<PendingCall> {
        let projection = self.projection()?;
        let projection_digest = projection.semantic_digest()?;
        let events = self.events()?;
        for source in scoped_sources {
            self.validate_scoped_research_source(
                &projection,
                &projection_digest,
                &events,
                role,
                principal,
                source,
            )?;
        }
        research_host.prepare_call_for_actor_with_material_and_scoped_sources(
            role,
            job_id,
            principal,
            material_digest,
            scoped_sources,
        )
    }

    pub fn prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
        &self,
        research_host: &mut ResearchHost,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        authoritative_sources: &[AuthoritativePublicSource],
        scoped_sources: &[ResearchSource],
    ) -> Result<PendingCall> {
        let projection = self.projection()?;
        for source in authoritative_sources {
            if !source
                .matches_projection(&projection)
                .map_err(|_| Error::new("UNAUTHORIZED_SOURCE"))?
            {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
        }
        let projection_digest = projection.semantic_digest()?;
        let events = self.events()?;
        for source in scoped_sources {
            self.validate_scoped_research_source(
                &projection,
                &projection_digest,
                &events,
                role,
                principal,
                source,
            )?;
        }
        research_host
            .prepare_call_for_actor_with_material_and_authoritative_public_and_scoped_sources_after_guard(
                role,
                job_id,
                principal,
                material_digest,
                authoritative_sources,
                scoped_sources,
            )
    }

    /// Verify an inherited receipt against the immutable common-history checkpoint.
    /// The parent event need not be present in the child's local event log.
    pub(crate) fn verified_fork_receipt(
        &self,
        projection: &OpenProjection,
        receipt: &OpenVisibilityReceipt,
    ) -> Result<serde_json::Value> {
        let unauthorized = || Error::new("UNAUTHORIZED_SOURCE");
        let origin = self.branch_origin()?.ok_or_else(unauthorized)?;
        let source_branch_id = origin
            .get("source_branch_id")
            .and_then(serde_json::Value::as_str)
            .filter(|branch| !branch.is_empty())
            .ok_or_else(unauthorized)?;
        let source_seq = origin
            .get("source_seq")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(unauthorized)?;
        let source_head_digest = origin
            .get("source_head_digest")
            .and_then(serde_json::Value::as_str)
            .filter(|digest| !digest.is_empty())
            .ok_or_else(unauthorized)?;
        let source_projection_digest = origin
            .get("source_projection_digest")
            .and_then(serde_json::Value::as_str)
            .filter(|digest| !digest.is_empty())
            .ok_or_else(unauthorized)?;
        let mut anchor = self.store.initial_projection();
        anchor.branch_id = source_branch_id.to_owned();
        if anchor.world_id != projection.world_id
            || anchor.pack_digest != self.pack.digest
            || anchor.seq.to_string() != source_seq
            || anchor.head_digest != source_head_digest
            || anchor.semantic_digest()? != source_projection_digest
        {
            return Err(unauthorized());
        }
        let anchor_receipt = anchor
            .knowledge_receipts
            .get(&receipt.receipt_id)
            .ok_or_else(unauthorized)?;
        if anchor_receipt != receipt {
            return Err(unauthorized());
        }
        Ok(origin)
    }

    fn validate_scoped_research_source(
        &self,
        projection: &OpenProjection,
        projection_digest: &str,
        events: &[crate::open_domain::OpenAcceptedEvent],
        role: ResearchRole,
        principal: &str,
        source: &ResearchSource,
    ) -> Result<()> {
        let unauthorized = || Error::new("UNAUTHORIZED_SOURCE");
        if !matches!(
            role,
            ResearchRole::ActorIntent | ResearchRole::NpcSpeech | ResearchRole::MindInterpreter
        ) {
            return Err(unauthorized());
        }
        let expected_scope = format!("actor:{principal}");
        if source.world_id != projection.world_id
            || source.branch_origin != projection.branch_id
            || source.version != "1"
            || source.read_scope != expected_scope
            || source.content_scope != expected_scope
            || source
                .payload
                .get("owner")
                .and_then(serde_json::Value::as_str)
                != Some(principal)
            || !source
                .local_id
                .starts_with(&format!("open-scoped:{principal}:"))
        {
            return Err(unauthorized());
        }

        let open_head = source
            .payload
            .get("open_head")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(unauthorized)?;
        let open_head_seq = open_head
            .get("seq")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(unauthorized)?;
        let open_head_digest = open_head
            .get("head_digest")
            .and_then(serde_json::Value::as_str)
            .filter(|digest| !digest.is_empty())
            .ok_or_else(unauthorized)?;
        let open_projection_digest = open_head
            .get("projection_digest")
            .and_then(serde_json::Value::as_str)
            .filter(|digest| !digest.is_empty())
            .ok_or_else(unauthorized)?;
        let is_historical_source = source.kind == "scoped_historical_retrieval";
        let is_fork_source = source.kind == "scoped_fork_retrieval";
        let historical_source_event_id = if is_historical_source {
            Some(
                source
                    .payload
                    .get("source_event_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|event_id| !event_id.is_empty())
                    .ok_or_else(unauthorized)?
                    .to_owned(),
            )
        } else {
            None
        };
        let historical_source_proof = if is_historical_source {
            Some(
                source
                    .payload
                    .get("historical_source_proof")
                    .cloned()
                    .ok_or_else(unauthorized)?,
            )
        } else {
            None
        };
        let fork_source_event_id = if is_fork_source {
            Some(
                source
                    .payload
                    .get("source_event_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|event_id| !event_id.is_empty())
                    .ok_or_else(unauthorized)?
                    .to_owned(),
            )
        } else {
            None
        };
        let historical_head_event = events.iter().find(|event| {
            event.seq == open_head_seq
                && event.world_id == projection.world_id
                && event.branch_id == projection.branch_id
        });
        let missing_head_event = historical_head_event.is_none();
        let mismatched_head_event = historical_head_event.is_some_and(|event| {
            event.event_digest != open_head_digest
                || event.post_state_digest != open_projection_digest
                || event.event_digest.is_empty()
                || event.post_state_digest.is_empty()
        });
        if open_head_seq == 0
            || open_head_seq > projection.seq
            || mismatched_head_event
            || (missing_head_event && !is_historical_source && !is_fork_source)
        {
            return Err(unauthorized());
        }

        let receipt_refs = source
            .payload
            .get("source_receipt_refs")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(unauthorized)?
            .iter()
            .map(|value| value.as_str().map(str::to_owned).ok_or_else(unauthorized))
            .collect::<Result<Vec<_>>>()?;
        if receipt_refs.is_empty()
            || receipt_refs.iter().collect::<BTreeSet<_>>().len() != receipt_refs.len()
        {
            return Err(unauthorized());
        }

        for receipt_ref in &receipt_refs {
            let receipt = projection
                .knowledge_receipts
                .get(receipt_ref)
                .ok_or_else(unauthorized)?;
            if receipt.observer_id != principal {
                return Err(unauthorized());
            }
            let event = events
                .iter()
                .find(|event| event.event_id == receipt.source_event_ref);
            if let Some(event) = event {
                if event.world_id != projection.world_id
                    || event.branch_id != projection.branch_id
                    || event.event_digest.is_empty()
                {
                    return Err(unauthorized());
                }
            } else if matches!(source.kind.as_str(), "scoped_memory" | "scoped_belief") {
                self.verified_fork_receipt(projection, receipt)?;
            } else if (!is_historical_source
                || Some(receipt.source_event_ref.as_str()) != historical_source_event_id.as_deref())
                && (!is_fork_source
                    || Some(receipt.source_event_ref.as_str()) != fork_source_event_id.as_deref())
            {
                return Err(unauthorized());
            }
        }

        match source.kind.as_str() {
            "scoped_retrieval" => {
                if receipt_refs.len() != 1 {
                    return Err(unauthorized());
                }
                let receipt = projection
                    .knowledge_receipts
                    .get(&receipt_refs[0])
                    .ok_or_else(unauthorized)?;
                let source_event_id = source
                    .payload
                    .get("source_event_id")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(unauthorized)?;
                let source_event_digest = source
                    .payload
                    .get("source_event_digest")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(unauthorized)?;
                if receipt.source_event_ref != source_event_id {
                    return Err(unauthorized());
                }
                let event = events
                    .iter()
                    .find(|event| event.event_id == source_event_id)
                    .ok_or_else(unauthorized)?;
                if event.event_digest != source_event_digest || event.seq > open_head_seq {
                    return Err(unauthorized());
                }
                let permitted_payload = source
                    .payload
                    .get("permitted_payload")
                    .ok_or_else(unauthorized)?;
                let trusted_payload =
                    crate::wire::parse_json_strict(receipt.permitted_payload.as_bytes())
                        .map_err(|_| unauthorized())?;
                if permitted_payload != &trusted_payload {
                    return Err(unauthorized());
                }
                let canonical_payload = serde_json::json!({
                    "schema": "g2.scoped.retrieval/1",
                    "owner": principal,
                    "source_receipt_refs": [receipt.receipt_id],
                    "source_event_id": event.event_id,
                    "source_event_digest": event.event_digest,
                    "permitted_payload": trusted_payload,
                    "credibility": {
                        "kind": "trusted_visibility_receipt",
                        "observer_id": principal,
                        "source_event_ref": receipt.source_event_ref,
                        "exact_text_claim": true,
                    },
                    "open_head": {
                        "seq": open_head_seq,
                        "head_digest": open_head_digest,
                        "projection_digest": open_projection_digest,
                    },
                });
                let canonical_source = ResearchSource::new_private(
                    &projection.world_id,
                    &projection.branch_id,
                    &format!("open-scoped:{principal}:retrieval:{}", receipt.receipt_id),
                    "scoped_retrieval",
                    principal,
                    canonical_payload,
                )
                .map_err(|_| unauthorized())?;
                if source != &canonical_source {
                    return Err(unauthorized());
                }
            }
            "scoped_fork_retrieval" => {
                if receipt_refs.len() != 1 {
                    return Err(unauthorized());
                }
                let receipt = projection
                    .knowledge_receipts
                    .get(&receipt_refs[0])
                    .ok_or_else(unauthorized)?;
                let origin = self.verified_fork_receipt(projection, receipt)?;
                let source_event_id = fork_source_event_id.as_deref().ok_or_else(unauthorized)?;
                let source_event_digest = source
                    .payload
                    .get("source_event_digest")
                    .and_then(serde_json::Value::as_str)
                    .filter(|digest| !digest.is_empty())
                    .ok_or_else(unauthorized)?;
                let expected_source_digest = format!("fork-origin:{source_event_id}");
                if receipt.source_event_ref != source_event_id
                    || source_event_digest != expected_source_digest
                {
                    return Err(unauthorized());
                }
                let permitted_payload = source
                    .payload
                    .get("permitted_payload")
                    .ok_or_else(unauthorized)?;
                let trusted_payload =
                    crate::wire::parse_json_strict(receipt.permitted_payload.as_bytes())
                        .map_err(|_| unauthorized())?;
                if permitted_payload != &trusted_payload
                    || source.payload.get("fork_origin") != Some(&origin)
                {
                    return Err(unauthorized());
                }
                let canonical_payload = serde_json::json!({
                    "schema": "g2.scoped.fork-retrieval/1",
                    "owner": principal,
                    "source_receipt_refs": [receipt.receipt_id],
                    "source_event_id": source_event_id,
                    "source_event_digest": expected_source_digest,
                    "permitted_payload": trusted_payload,
                    "fork_origin": origin,
                    "credibility": {
                        "kind": "trusted_fork_visibility_receipt",
                        "observer_id": principal,
                        "source_event_ref": receipt.source_event_ref,
                        "exact_text_claim": true,
                    },
                    "open_head": {
                        "seq": open_head_seq,
                        "head_digest": open_head_digest,
                        "projection_digest": open_projection_digest,
                    },
                });
                let canonical_source = ResearchSource::new_private(
                    &projection.world_id,
                    &projection.branch_id,
                    &format!("open-scoped:{principal}:retrieval:{}", receipt.receipt_id),
                    "scoped_fork_retrieval",
                    principal,
                    canonical_payload,
                )
                .map_err(|_| unauthorized())?;
                if source != &canonical_source {
                    return Err(unauthorized());
                }
            }
            "scoped_historical_retrieval" => {
                if receipt_refs.len() != 1 {
                    return Err(unauthorized());
                }
                let receipt = projection
                    .knowledge_receipts
                    .get(&receipt_refs[0])
                    .ok_or_else(unauthorized)?;
                let proof = historical_source_proof.as_ref().ok_or_else(unauthorized)?;
                let origin = self.branch_origin()?.ok_or_else(unauthorized)?;
                let proof_origin_matches = origin.get("historical_source_proof") == Some(proof);
                let proof_world_matches = proof.get("world_id").and_then(serde_json::Value::as_str)
                    == Some(projection.world_id.as_str());
                let proof_pack_matches =
                    proof.get("pack_digest").and_then(serde_json::Value::as_str)
                        == Some(self.pack.digest.as_str());
                let proof_branch_matches =
                    proof.get("branch_id").and_then(serde_json::Value::as_str)
                        == origin
                            .get("source_branch_id")
                            .and_then(serde_json::Value::as_str);
                let proof_head_matches =
                    proof.get("head_digest").and_then(serde_json::Value::as_str)
                        == origin
                            .get("source_head_digest")
                            .and_then(serde_json::Value::as_str);
                let proof_seq_matches = proof
                    .get("source_seq")
                    .and_then(serde_json::Value::as_u64)
                    .map(|seq| seq.to_string())
                    == origin
                        .get("source_seq")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned);
                if !(proof_origin_matches
                    && proof_world_matches
                    && proof_pack_matches
                    && proof_branch_matches
                    && proof_head_matches
                    && proof_seq_matches)
                {
                    return Err(unauthorized());
                }
                let source_event_id = historical_source_event_id
                    .as_deref()
                    .ok_or_else(unauthorized)?;
                let source_event_digest = source
                    .payload
                    .get("source_event_digest")
                    .and_then(serde_json::Value::as_str)
                    .filter(|digest| !digest.is_empty())
                    .ok_or_else(unauthorized)?;
                let source_refs_value = serde_json::Value::Array(
                    receipt
                        .source_refs
                        .iter()
                        .cloned()
                        .map(serde_json::Value::String)
                        .collect(),
                );
                let receipt_event_matches = receipt.source_event_ref == source_event_id;
                let proof_event_matches = proof.get("event_id").and_then(serde_json::Value::as_str)
                    == Some(source_event_id);
                let proof_digest_matches = proof
                    .get("event_digest")
                    .and_then(serde_json::Value::as_str)
                    == Some(source_event_digest);
                let proof_receipt_matches =
                    proof.get("receipt_id").and_then(serde_json::Value::as_str)
                        == Some(receipt.receipt_id.as_str());
                let proof_observer_matches =
                    proof.get("observer_id").and_then(serde_json::Value::as_str) == Some(principal);
                let proof_refs_matches = proof.get("source_refs") == Some(&source_refs_value);
                if !(receipt_event_matches
                    && proof_event_matches
                    && proof_digest_matches
                    && proof_receipt_matches
                    && proof_observer_matches
                    && proof_refs_matches)
                {
                    return Err(unauthorized());
                }
                let permitted_payload = source
                    .payload
                    .get("permitted_payload")
                    .ok_or_else(unauthorized)?;
                let trusted_payload =
                    crate::wire::parse_json_strict(receipt.permitted_payload.as_bytes())
                        .map_err(|_| unauthorized())?;
                if permitted_payload != &trusted_payload {
                    return Err(unauthorized());
                }
                let typed_fact = proof
                    .get("typed_fact")
                    .and_then(serde_json::Value::as_object)
                    .ok_or_else(unauthorized)?;
                let typed_subject_matches = typed_fact
                    .get("subject_ref")
                    .and_then(serde_json::Value::as_str)
                    == Some(principal);
                let typed_predicate_matches = typed_fact
                    .get("predicate")
                    .and_then(serde_json::Value::as_str)
                    == Some("position_changed");
                let typed_retired_matches =
                    typed_fact.get("retired") == Some(&serde_json::Value::Bool(false));
                let typed_refs_matches = typed_fact.get("source_refs") == Some(&source_refs_value);
                if !(typed_subject_matches
                    && typed_predicate_matches
                    && typed_retired_matches
                    && typed_refs_matches)
                {
                    return Err(unauthorized());
                }
                let canonical_payload = serde_json::json!({
                    "schema": "g2.scoped.historical-retrieval/1",
                    "owner": principal,
                    "source_receipt_refs": [receipt.receipt_id],
                    "source_event_id": source_event_id,
                    "source_event_digest": source_event_digest,
                    "permitted_payload": trusted_payload,
                    "historical_source_proof": proof,
                    "credibility": {
                        "kind": "trusted_historical_typed_fact",
                        "observer_id": principal,
                        "source_event_ref": receipt.source_event_ref,
                        "typed_effect": "fact_assert",
                        "exact_text_claim": false,
                    },
                    "open_head": {
                        "seq": open_head_seq,
                        "head_digest": open_head_digest,
                        "projection_digest": open_projection_digest,
                    },
                });
                let canonical_source = ResearchSource::new_private(
                    &projection.world_id,
                    &projection.branch_id,
                    &format!(
                        "open-scoped:{principal}:historical-retrieval:{}",
                        receipt.receipt_id
                    ),
                    "scoped_historical_retrieval",
                    principal,
                    canonical_payload,
                )
                .map_err(|_| unauthorized())?;
                if source != &canonical_source {
                    return Err(unauthorized());
                }
            }
            "scoped_memory" | "scoped_belief" => {
                if open_head_seq != projection.seq
                    || open_head_digest != projection.head_digest
                    || open_projection_digest != projection_digest
                {
                    return Err(unauthorized());
                }
                let mind = self.mind_state(principal)?.ok_or_else(unauthorized)?;
                let after_version = mind
                    .get("after_version")
                    .and_then(serde_json::Value::as_str)
                    .filter(|version| !version.is_empty())
                    .ok_or_else(unauthorized)?;
                let mind_state = mind.get("content").cloned().ok_or_else(unauthorized)?;
                let source_receipt_refs = mind
                    .get("source_receipt_refs")
                    .cloned()
                    .ok_or_else(unauthorized)?;
                let source_event_id = mind
                    .get("source_event_id")
                    .cloned()
                    .ok_or_else(unauthorized)?;
                let source_event_digest = mind
                    .get("source_event_digest")
                    .cloned()
                    .ok_or_else(unauthorized)?;
                let content_digest = mind
                    .get("content_digest")
                    .cloned()
                    .ok_or_else(unauthorized)?;
                let canonical_source = ResearchSource::new_private(
                    &projection.world_id,
                    &projection.branch_id,
                    &format!("open-scoped:{principal}:mind:{after_version}"),
                    &source.kind,
                    principal,
                    serde_json::json!({
                        "schema": "g2.scoped.mind/1",
                        "owner": principal,
                        "layer": source.kind.strip_prefix("scoped_").unwrap_or(&source.kind),
                        "mind_state": mind_state,
                        "source_receipt_refs": source_receipt_refs,
                        "source_event_id": source_event_id,
                        "source_event_digest": source_event_digest,
                        "content_digest": content_digest,
                        "open_head": {
                            "seq": projection.seq,
                            "head_digest": projection.head_digest,
                            "projection_digest": projection_digest,
                        },
                    }),
                )
                .map_err(|_| unauthorized())?;
                if source != &canonical_source {
                    return Err(unauthorized());
                }
            }
            _ => return Err(unauthorized()),
        }
        Ok(())
    }

    pub fn branch_origin(&self) -> Result<Option<serde_json::Value>> {
        self.store.branch_origin()
    }
    pub fn mind_state(&self, actor_id: &str) -> Result<Option<serde_json::Value>> {
        self.store.mind_state(actor_id)
    }

    /// Append product experience separately from the durable structured mind.
    /// Receipt ownership and (when present) the accepted event identity are
    /// checked here before the append-only memory stream is written.
    pub fn append_product_experience(
        &self,
        actor_id: &str,
        memory_id: &str,
        source_receipt_refs: &[String],
        content: &serde_json::Value,
        event_ref: Option<&AcceptedOpenEventRef>,
    ) -> Result<()> {
        if actor_id.is_empty() {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let projection = self.store.projection()?;
        for receipt_id in source_receipt_refs {
            let receipt = projection
                .knowledge_receipts
                .get(receipt_id)
                .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
            if receipt.observer_id != actor_id {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
        }
        let (event_id, event_digest) = if let Some(reference) = event_ref {
            let event = self
                .store
                .events()?
                .into_iter()
                .find(|event| event.event_id == reference.event_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if event.seq != reference.seq
                || event.event_digest != reference.event_digest
                || event.world_id != projection.world_id
                || event.branch_id != projection.branch_id
                || event.actor_ref_or_none.as_deref() != Some(actor_id)
            {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
            (Some(event.event_id), Some(event.event_digest))
        } else {
            (None, None)
        };
        self.store.append_experience_memory(
            memory_id,
            actor_id,
            event_id.as_deref(),
            event_digest.as_deref(),
            source_receipt_refs,
            content,
        )
    }

    pub fn product_experience_memories(
        &self,
        actor_id: &str,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>> {
        self.store.experience_memories(actor_id, limit)
    }
    pub fn audit_count(&self) -> Result<u64> {
        self.store.audit_count()
    }
    pub fn narration_count(&self) -> Result<u64> {
        self.store.narration_count()
    }
    pub fn set_fault(&mut self, fault: Option<OpenFaultPoint>) {
        self.store.set_fault(fault);
    }

    pub fn set_provider_commit_fault(&mut self, fault: Option<ProviderCommitFault>) {
        self.provider_commit_fault = fault;
    }

    fn abort_after_open_commit_if_requested(&mut self) {
        if self.provider_commit_fault.take()
            == Some(ProviderCommitFault::AbortAfterOpenCommitBeforeResearchFinalize)
        {
            std::process::abort();
        }
    }
    pub fn model_call_count(&self) -> u64 {
        self.model_calls
    }
}

fn binding_from_attempt(
    attempt: &crate::AttemptBinding,
    pack: &WorldPackSnapshot,
    branch_id: &str,
) -> TrustedJobBinding {
    TrustedJobBinding {
        job_id: attempt.job_id.clone(),
        attempt_id: attempt.attempt_id.clone(),
        world_id: pack.world_id.clone(),
        branch_id: branch_id.into(),
        actor_id_or_none: attempt.actor_id_or_none.clone(),
        role: attempt.role,
        origin_command_id: attempt.job_id.clone(),
        idempotency_key: attempt.job_id.clone(),
        writer_generation: attempt.writer_generation,
        run_epoch: attempt.run_epoch,
        base_head: attempt.base_head,
        read_set_digest: attempt.read_set_digest.clone(),
        allowed_source_refs: attempt.allowed_source_refs.clone(),
        world_pack_digest: attempt.world_pack_digest.clone(),
        schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
        job_context_digest: None,
        deadline_sim_time_ms: 0,
        remaining_budget: 2,
    }
}

fn trusted_attempt_from_record(
    record: &crate::OpenJobRecord,
    candidate: &crate::open_storage::TrustedCandidateRecord,
) -> AttemptBinding {
    AttemptBinding {
        job_id: record.binding.job_id.clone(),
        attempt_id: candidate.attempt_id.clone(),
        job_ref: record.binding.job_id.clone(),
        world_id: record.binding.world_id.clone(),
        branch_id: record.binding.branch_id.clone(),
        role: record.binding.role,
        actor_id_or_none: record.binding.actor_id_or_none.clone(),
        allowed_source_refs: record.binding.allowed_source_refs.clone(),
        world_pack_digest: record.binding.world_pack_digest.clone(),
        run_epoch: record.binding.run_epoch,
        writer_generation: record.binding.writer_generation,
        base_head: record.binding.base_head,
        read_set_digest: record.binding.read_set_digest.clone(),
        attempt_no: candidate.rejudge_count,
    }
}

fn is_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn trusted_dispatch_id(
    world_id: &str,
    branch_id: &str,
    run_epoch: u64,
    writer_generation: u64,
    base_head: u64,
    sim_tick_ms: u64,
    pack_digest: &str,
) -> Result<String> {
    let key = serde_json::json!({
        "protocol_version": OPEN_TRUSTED_BATCH_VERSION,
        "world_id": world_id,
        "branch_id": branch_id,
        "run_epoch": run_epoch.to_string(),
        "writer_generation": writer_generation.to_string(),
        "base_head": base_head.to_string(),
        "sim_tick_ms": sim_tick_ms.to_string(),
        "pack_digest": pack_digest,
    });
    Ok(format!(
        "trusted-dispatch-sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&key)?))
    ))
}

#[cfg(test)]
mod authority_source_prepare_tests {
    use super::*;
    use crate::open_pack::WorldRule;
    use crate::research_context::ResearchSource;
    use crate::research_domain::ResearchWorldPack;
    use crate::research_host::ResearchHost;

    fn setup() -> (OpenRuntime, ResearchHost, AuthoritativePublicSource) {
        let pack = WorldPackSnapshot::new(
            "test-world",
            "v1",
            vec![WorldRule::public("law:test", "test public rule")],
        )
        .expect("pack");
        let branch_id = "test-branch";
        let research_pack = ResearchWorldPack::from_pack(
            pack.clone(),
            ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
            ["loc-a", "loc-b", "loc-c"],
        );
        let runtime = OpenRuntime::new_in_memory_with_branch(pack, branch_id).expect("runtime");
        let host = ResearchHost::new_mock(research_pack, branch_id, "test-session")
            .expect("research host");
        let projection = runtime.projection().expect("projection");
        let projection_digest = projection.semantic_digest().expect("projection digest");
        let source = ResearchSource::new_public(
            &projection.world_id,
            &projection.branch_id,
            "typed-lock-state:lock-test",
            "persisted_typed_lock_state",
            serde_json::json!({"lock_id":"lock-test","lock_state":"locked"}),
        )
        .expect("source");
        let source = AuthoritativePublicSource::from_persisted_projection(
            source,
            &projection.world_id,
            &projection.branch_id,
            &projection.seq.to_string(),
            &projection.head_digest,
            &projection_digest,
        )
        .expect("authoritative source");
        (runtime, host, source)
    }

    #[test]
    fn guarded_prepare_rejects_same_seq_wrong_head_and_projection_before_persist() {
        let (runtime, mut host, source) = setup();
        let material_digest = format!("sha256:{}", "0".repeat(64));
        let current = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "current-source-job",
                "npc-b",
                &material_digest,
                std::slice::from_ref(&source),
            )
            .expect("current source accepted");
        assert!(!current.request_bytes.is_empty());
        let calls_before = host.run_outcome().calls;
        let projection = runtime.projection().expect("projection");
        let wrong = AuthoritativePublicSource::from_persisted_projection(
            source.source().clone(),
            &projection.world_id,
            &projection.branch_id,
            &projection.seq.to_string(),
            &format!("sha256:{}", "1".repeat(64)),
            &format!("sha256:{}", "2".repeat(64)),
        )
        .expect("test source");
        let error = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "wrong-digest-job",
                "npc-b",
                &material_digest,
                std::slice::from_ref(&wrong),
            )
            .expect_err("wrong digest must fail closed");
        assert_eq!(error.code(), "UNAUTHORIZED_SOURCE");
        assert_eq!(host.run_outcome().calls, calls_before);
    }

    #[test]
    fn guarded_prepare_rejects_wrong_world_and_branch_before_persist() {
        let (runtime, mut host, source) = setup();
        let material_digest = format!("sha256:{}", "0".repeat(64));
        let projection = runtime.projection().expect("projection");
        let wrong_inner = ResearchSource::new_public(
            "other-world",
            "other-branch",
            "typed-lock-state:lock-test",
            "persisted_typed_lock_state",
            source.source().payload.clone(),
        )
        .expect("wrong source");
        let wrong = AuthoritativePublicSource::from_persisted_projection(
            wrong_inner,
            "other-world",
            "other-branch",
            &projection.seq.to_string(),
            &projection.head_digest,
            &projection.semantic_digest().expect("projection digest"),
        )
        .expect("test source");
        let error = runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
                &mut host,
                ResearchRole::ActorIntent,
                "wrong-scope-job",
                "npc-b",
                &material_digest,
                std::slice::from_ref(&wrong),
            )
            .expect_err("wrong world/branch must fail closed");
        assert_eq!(error.code(), "UNAUTHORIZED_SOURCE");
        assert_eq!(host.run_outcome().calls, 0);
    }
}

#[cfg(test)]
mod product_occurrence_tests;

#[cfg(test)]
#[test]
fn trusted_preview_is_read_only_and_matches_a_committed_prefix() {
    let pack = WorldPackSnapshot::new(
        "preview",
        "1",
        vec![crate::WorldRule::public("source", "fixture")],
    )
    .unwrap();
    let mut runtime = OpenRuntime::new_in_memory(pack.clone()).unwrap();
    let admin = AuthContext::Administrator;
    runtime.enable_trusted_batch(&admin).unwrap();
    let dispatch = runtime
        .begin_dispatch_set(&admin, 0)
        .unwrap()
        .dispatch_set_id;
    let job = runtime
        .submit_text_with_host_context(
            AuthContext::Player,
            "observe",
            HostContextPlan::for_read_keys(["source:source"]),
        )
        .unwrap()
        .job_id;
    runtime
        .register_dispatched_job(&admin, &dispatch, &job)
        .unwrap();
    runtime.seal_dispatch_set(&admin, &dispatch).unwrap();
    let raw = serde_json::to_vec(&serde_json::json!({
        "schema_version":"r1.open/1.0","job_ref":job,"candidate_id":"scoped",
        "candidate_kind":"semantic_outcome","disposition":"propose",
        "reasoning_summary":"offline","evidence_refs":["source"],"unknowns":[],
        "changes":[{"op":"precedent_add","op_key":"finding","source_refs":["source"],
            "scope_refs":["player"],"conditions_text":"at noon","result_text":"pause",
            "evidence_refs":["source"],"exclusions_text":"other hours"}]
    }))
    .unwrap();
    let attempt = runtime.jobs.begin_attempt(&job).unwrap();
    let before = runtime.projection().unwrap();
    let validator = OpenValidator::new(
        pack,
        attempt.run_epoch,
        attempt.writer_generation,
        attempt.base_head,
        &attempt.read_set_digest,
    )
    .with_projection(before.clone());
    let AdmissionDecision::Ready(changes) = validator.validate(&attempt, &raw).unwrap() else {
        panic!("scoped proposal must be admissible")
    };
    let record = runtime.jobs.record(&job).unwrap();
    let preview = runtime
        .store
        .preview_trusted_event(&before, &changes, &record.binding, &record.request_digest)
        .unwrap();
    assert_eq!(runtime.projection().unwrap(), before);
    assert!(runtime.events().unwrap().is_empty());
    assert_eq!(runtime.receipt_count().unwrap(), 0);
    assert_eq!(runtime.outbox_count().unwrap(), 0);
    runtime.mock_return_trusted(&job, &raw).unwrap();
    assert_eq!(
        runtime.events().unwrap()[0].reducer_version,
        "open-reducer/3"
    );
    assert_eq!(preview, runtime.projection().unwrap());
    assert_eq!(preview, runtime.replay_offline().unwrap());
}
