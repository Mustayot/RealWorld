//! The only trusted control facade for ResearchHost mode.

use crate::provider::{
    CancellationToken, ModelRequest, ModelTransport, ProviderInvocationContext, ProviderPermit,
    ProviderResult, ProviderSendReservation, ProviderUsage, ResponseCaptureSink,
    TransportResponseCapture,
};
use crate::research_context::{
    AuthoritativePublicSource, ResearchContextBuilder, ResearchContextEnvelope, ResearchSource,
    ResearchValidationCapability,
};
use crate::research_domain::{
    BranchRef, CheckpointRef, PendingCall, ProviderCommitTicket, ResearchHead, ResearchRecord,
    ResearchRole, ResearchRunOutcome, ResearchWorldPack, RoleOutcome, RoleOutput,
};
use crate::research_scheduler::{ResearchScheduler, ResearchSchedulerState, ResearchTask};
use crate::research_store::ResearchStore;
use crate::trusted_single_send::{
    S1BoundMaterialIdentity, TrustedSendLedgerEntry, TrustedSendReservation,
    VerifiedOwnerCapability, VerifiedS1PreparedScope,
};
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn research_source_payload(
    role: ResearchRole,
    rule_ref: &str,
    text: &str,
    is_public: bool,
) -> Value {
    let mut payload = serde_json::json!({"text": text});
    if role == ResearchRole::ActorIntent && is_public {
        let parts = rule_ref.split(':').collect::<Vec<_>>();
        if parts.len() == 3
            && parts[0] == "affordance"
            && !parts[1].is_empty()
            && !parts[2].is_empty()
        {
            payload["actor_intent_affordance"] = serde_json::json!({
                "target_id": parts[1],
                "affordance_id": parts[2],
                "description": text,
            });
        }
    }
    payload
}

static RESEARCH_FORK_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn trusted_unix_seconds() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))
}

fn derived_receipt_is_valid_for_outcome(
    receipt: &Value,
    outcome: &RoleOutcome,
    binding: &crate::research_store::StoredCall,
) -> bool {
    // Structural identity is checked with exact types first: a receipt is only
    // trustworthy when every identity field and the content binding match the
    // stored call and the outcome being committed.
    if receipt.get("kind").and_then(Value::as_str) != Some("MODEL_DECISION_DERIVED")
        || receipt.get("call_id").and_then(Value::as_str) != Some(outcome.call_id.as_str())
        || receipt.get("job_id").and_then(Value::as_str) != Some(outcome.job_id.as_str())
        || receipt
            .get("raw_content_unchanged")
            .and_then(Value::as_bool)
            != Some(true)
        || receipt.get("original_content_sha").and_then(Value::as_str)
            != binding.content_digest.as_deref()
        || receipt.get("normalized_sha").and_then(Value::as_str)
            != Some(outcome.output_digest.as_str())
    {
        return false;
    }
    // `world_commit_permitted` must be a strict JSON boolean.  A missing,
    // null, string or numeric value is rejected, not treated as false.
    let Some(world_commit_permitted) = receipt
        .get("world_commit_permitted")
        .and_then(Value::as_bool)
    else {
        return false;
    };
    match receipt.get("wire_schema").and_then(Value::as_str) {
        Some("G1_MODEL_DECISION_V1" | "G1_MODEL_DECISION_V2") => {
            // The host binds this flag to the output kind at receipt creation:
            // `world_commit_permitted == (output.kind == "act")`.  act must be
            // permitted, every non-act output must not be, and neither side may
            // drift from the stored outcome.
            world_commit_permitted == (outcome.output.kind == "act")
        }
        Some(schema) if schema == crate::research_domain::G2_BELIEF_PROPOSAL_WIRE => {
            outcome.role == ResearchRole::MindInterpreter
                && outcome.output.kind == "mind_update"
                && !world_commit_permitted
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBound {
    pub max_records: u64,
    pub max_calls: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResearchCommitFault {
    AfterRecordBeforeCallConsume,
}

impl Default for RunBound {
    fn default() -> Self {
        Self {
            max_records: 64,
            max_calls: 64,
        }
    }
}

pub struct ResearchHost {
    store: ResearchStore,
    world_pack: ResearchWorldPack,
    session_id: String,
    pending: BTreeMap<String, PendingCall>,
    capabilities: BTreeMap<String, ResearchValidationCapability>,
    scheduler: ResearchScheduler,
    sim_time_ms: u64,
    commit_fault: Option<ResearchCommitFault>,
    calls: u64,
    mock_calls: u64,
}

impl ResearchHost {
    pub fn new_mock(
        world_pack: ResearchWorldPack,
        branch_id: &str,
        session_id: &str,
    ) -> Result<Self> {
        let store = ResearchStore::new_mock(&world_pack, branch_id)?;
        Self::from_store(store, world_pack, session_id, false)
    }

    /// Create a new research ledger. For an initialized database, use `open`
    /// instead; a repeated creation fails without taking writer ownership.
    pub fn create(
        path: impl AsRef<Path>,
        world_pack: ResearchWorldPack,
        branch_id: &str,
        session_id: &str,
    ) -> Result<Self> {
        if session_id.is_empty() || branch_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        world_pack.validate()?;
        Self::create_ledger(path, world_pack, branch_id, session_id)
    }

    pub(crate) fn create_ledger(
        path: impl AsRef<Path>,
        world_pack: ResearchWorldPack,
        branch_id: &str,
        session_id: &str,
    ) -> Result<Self> {
        if session_id.is_empty() || branch_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        world_pack.validate_for_ledger()?;
        // The ledger must not publish a genesis the host cannot load.
        scheduler_from_projection(&ResearchHead::genesis_projection(&world_pack), &world_pack)?;
        let store = ResearchStore::create(path, &world_pack, branch_id)?;
        Self::from_store(store, world_pack, session_id, false)
    }

    pub fn open(path: impl AsRef<Path>, session_id: &str) -> Result<Self> {
        let store = ResearchStore::open(path, session_id)?;
        let pack = store.world_pack().clone();
        Self::from_store(store, pack, session_id, false)
    }

    pub(crate) fn open_for_product_stop(
        path: impl AsRef<Path>,
        session_id: &str,
        reason: &str,
    ) -> Result<Self> {
        let store = ResearchStore::open_for_product_stop(path, session_id, reason)?;
        let pack = store.world_pack().clone();
        Self::from_store(store, pack, session_id, false)
    }

    pub(crate) fn has_pending_reconciliation(&self) -> Result<bool> {
        Ok(self.store.is_reconciliation_required()
            || !self.store.unconsumed_provider_commit_tickets()?.is_empty())
    }

    pub(crate) fn open_for_response_recovery(
        path: impl AsRef<Path>,
        session_id: &str,
        call_id: &str,
    ) -> Result<Self> {
        let store = ResearchStore::open_response_recovery(path, session_id, call_id)?;
        let pack = store.world_pack().clone();
        Self::from_store(store, pack, session_id, true)
    }

    fn from_store(
        mut store: ResearchStore,
        world_pack: ResearchWorldPack,
        session_id: &str,
        preserve_writer_generation: bool,
    ) -> Result<Self> {
        if session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let scheduler = scheduler_from_projection(store.projection(), &world_pack)?;
        let sim_time_ms = store
            .projection()
            .get("sim_time_ms")
            .and_then(Value::as_str)
            .unwrap_or("0")
            .parse::<u64>()
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let calls = store.call_count()?;
        let mock_calls = store.consumed_call_count()?;
        let reconciliation_tickets = store.unconsumed_provider_commit_tickets()?;
        if preserve_writer_generation {
            store.claim_session_for_response_recovery(session_id)?;
        } else {
            store.claim_session(session_id)?;
        }
        store.recover_trusted_single_sends()?;
        let mut pending = BTreeMap::new();
        let mut capabilities = BTreeMap::new();
        if store.is_reconciliation_required() {
            for ticket in &reconciliation_tickets {
                let binding = store
                    .call_binding(&ticket.call_id)?
                    .ok_or_else(|| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?;
                let role: ResearchRole = serde_json::from_value(Value::String(ticket.role.clone()))
                    .map_err(|_| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?;
                if binding.state != "response_stored"
                    || binding.job_id != ticket.job_id
                    || binding.role != ticket.role
                    || binding.request_digest != ticket.request_digest
                    || binding.material_digest.as_deref() != Some(ticket.material_digest.as_str())
                    || binding.provider_request_digest.as_deref()
                        != Some(ticket.provider_request_digest.as_str())
                    || binding.response_digest.as_deref() != Some(ticket.response_digest.as_str())
                    || binding
                        .content_body
                        .as_deref()
                        .or(binding.raw_body.as_deref())
                        .is_none_or(|content| content.is_empty())
                {
                    return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
                }
                let request_value: Value = serde_json::from_slice(&binding.request_bytes)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                let context: ResearchContextEnvelope = request_value
                    .get("context")
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))
                    .and_then(|value| {
                        serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
                    })?;
                context.verify()?;
                if context.role != role
                    || context.principal != ticket.principal
                    || context.context_digest != ticket.context_digest
                    || context.head != *store.head()
                {
                    return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
                }
                let pending_call = PendingCall {
                    call_id: ticket.call_id.clone(),
                    job_id: ticket.job_id.clone(),
                    role,
                    principal: ticket.principal.clone(),
                    material_digest: ticket.material_digest.clone(),
                    request_digest: ticket.request_digest.clone(),
                    request_bytes: binding.request_bytes,
                    context_digest: ticket.context_digest.clone(),
                    attempt: 0,
                    transport_no: 0,
                    run_epoch: ticket.run_epoch.clone(),
                    writer_generation: ticket.writer_generation.clone(),
                };
                let capability = ResearchValidationCapability::issue(&ticket.job_id, &context)?;
                pending.insert(ticket.call_id.clone(), pending_call);
                capabilities.insert(ticket.call_id.clone(), capability);
            }
        }
        Ok(Self {
            store,
            world_pack,
            session_id: session_id.into(),
            pending,
            capabilities,
            scheduler,
            sim_time_ms,
            commit_fault: None,
            calls,
            mock_calls,
        })
    }

    pub fn head(&self) -> &ResearchHead {
        self.store.head()
    }
    pub fn records(&self) -> Result<Vec<ResearchRecord>> {
        Ok(self.store.records().to_vec())
    }
    pub fn projection(&self) -> Value {
        self.store.projection().clone()
    }

    /// Rehydrate one provider call that reached `response_stored` before the
    /// process stopped. This is deliberately explicit: callers must name the
    /// call they are resuming, and the persisted request/context must still
    /// match the current ResearchHost head. No transport is invoked here.
    pub(crate) fn recover_response_stored_call(&mut self, call_id: &str) -> Result<PendingCall> {
        if let Some(pending) = self.pending.get(call_id).cloned() {
            return Ok(pending);
        }
        let binding = self
            .store
            .call_binding(call_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if binding.state != "response_stored"
            || binding.provider_request_digest.is_none()
            || binding.response_digest.is_none()
            || binding
                .content_body
                .as_deref()
                .is_none_or(|body| body.is_empty())
        {
            return Err(Error::new("PROVIDER_CALL_NOT_AVAILABLE"));
        }
        let request_value: Value = serde_json::from_slice(&binding.request_bytes)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let context: ResearchContextEnvelope = request_value
            .get("context")
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))
            .and_then(|value| {
                serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
            })?;
        context.verify()?;
        let role: ResearchRole = serde_json::from_value(Value::String(binding.role.clone()))
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if context.role != role
            || context.head != *self.store.head()
            || binding.job_id.is_empty()
            || binding.request_digest.is_empty()
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let pending = PendingCall {
            call_id: call_id.into(),
            job_id: binding.job_id,
            role,
            principal: context.principal.clone(),
            material_digest: binding
                .material_digest
                .ok_or_else(|| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?,
            request_digest: binding.request_digest,
            request_bytes: binding.request_bytes,
            context_digest: context.context_digest.clone(),
            attempt: 0,
            transport_no: 0,
            run_epoch: self.store.head().run_epoch.clone(),
            writer_generation: self.store.head().writer_generation.clone(),
        };
        let capability = ResearchValidationCapability::issue(&pending.job_id, &context)?;
        self.pending.insert(call_id.into(), pending.clone());
        self.capabilities.insert(call_id.into(), capability);
        Ok(pending)
    }

    /// Persist a Mock measurement artifact in the same ResearchHost authority
    /// that owns the fork. This is deliberately a normal ledger record rather
    /// than an evidence-only annotation, so reopening and replaying the child
    /// SQLite file observes the measurement as well.
    pub fn commit_mock_measurement_record(
        &mut self,
        record_id: &str,
        payload: Value,
        sim_time_ms: &str,
    ) -> Result<ResearchRecord> {
        if record_id.is_empty() || sim_time_ms.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let actor_id = payload
            .get("actor_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        self.store
            .append_mock_measurement(actor_id, payload, sim_time_ms)
    }

    /// Consume a normalized provider decision that is semantically valid but
    /// intentionally has no world effect.  This is a ResearchStore record,
    /// not a mock measurement and not an OpenRuntime event; the call is
    /// consumed exactly once while the world projection remains unchanged.
    pub fn commit_provider_semantic_observation(
        &mut self,
        outcome: &RoleOutcome,
        identity_summary: Value,
        source_summary: Value,
    ) -> Result<ResearchRecord> {
        if !matches!(outcome.output.kind.as_str(), "idle" | "speak" | "clarify")
            || outcome.call_id.is_empty()
            || outcome.job_id.is_empty()
            || outcome.principal.is_empty()
            || !is_sha256_digest(&outcome.request_digest)
            || !is_sha256_digest(&outcome.context_digest)
            || !is_sha256_digest(&outcome.response_digest)
            || !is_sha256_digest(&outcome.output_digest)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let payload = serde_json::json!({
            "schema_version": "g2.b03k.provider-semantic-observation/1",
            "call_id": outcome.call_id,
            "job_id": outcome.job_id,
            "role": outcome.role,
            "principal": outcome.principal,
            "request_digest": outcome.request_digest,
            "context_digest": outcome.context_digest,
            "response_digest": outcome.response_digest,
            "normalized_output_digest": outcome.output_digest,
            "semantic_kind": outcome.output.kind,
            "normalized_output": outcome.output,
            "semantic_text_sha256": digest_bytes(outcome.output.text.as_bytes()),
            "identity_summary": identity_summary,
            "source_summary": source_summary,
            "world_effect_applied": false,
            "c1_review_required": true,
            "retry_permitted": false,
        });
        let record = ResearchRecord::new_at(
            self.store.head(),
            "provider_semantic_observation",
            "provider_model_decision_v2",
            Some(outcome.principal.clone()),
            payload.clone(),
            &self.sim_time_ms.to_string(),
        )?;
        let mut projection = self.store.projection().clone();
        projection["last_record"] = payload.clone();
        projection["record_count"] = Value::from(self.store.records().len() as u64 + 1);
        projection["sim_time_ms"] = Value::String(self.sim_time_ms.to_string());
        let mut observations = projection
            .get("provider_semantic_observations")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        observations.push(payload);
        projection["provider_semantic_observations"] = Value::Array(observations);
        self.store.commit_record_and_consume(
            record.clone(),
            &projection,
            &outcome.call_id,
            false,
        )?;
        self.pending.remove(&outcome.call_id);
        self.capabilities.remove(&outcome.call_id);
        Ok(record)
    }

    pub fn replay_projection(&self) -> Result<Value> {
        self.store.replay_projection()
    }
    pub fn is_paused(&self) -> bool {
        self.store.is_paused()
    }
    pub fn pause_reason(&self) -> Option<&str> {
        self.store.pause_reason()
    }
    pub fn run_outcome(&self) -> ResearchRunOutcome {
        ResearchRunOutcome {
            state: if self.store.is_closed() {
                "closed".into()
            } else if self.is_paused() {
                "paused".into()
            } else {
                "running".into()
            },
            records_written: self.store.records().len() as u64,
            calls: self.calls,
            real_model_calls: 0,
            mock_calls: self.mock_calls,
            conclusion: if self.mock_calls > 0 {
                "MOCK_SCHEDULER_SMOKE_TEST_PASS".into()
            } else {
                "PENDING".into()
            },
        }
    }

    pub fn prepare_call(&mut self, role: ResearchRole, job_id: &str) -> Result<PendingCall> {
        let principal = match role {
            ResearchRole::ActorIntent | ResearchRole::NpcSpeech | ResearchRole::MindInterpreter => {
                self.world_pack
                    .npc_ids
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "npc-a".into())
            }
            ResearchRole::PlayerNarrator => "player".into(),
            ResearchRole::NarrationVerifier => "verifier".into(),
            _ => "author".into(),
        };
        self.prepare_call_for_actor(role, job_id, &principal)
    }

    pub fn prepare_call_for_actor(
        &mut self,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
    ) -> Result<PendingCall> {
        let material_digest = self.world_pack.pack.digest.clone();
        self.prepare_call_for_actor_with_material(role, job_id, principal, &material_digest)
    }

    pub fn prepare_call_for_actor_with_material(
        &mut self,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
    ) -> Result<PendingCall> {
        self.prepare_call_for_actor_with_material_and_public_sources(
            role,
            job_id,
            principal,
            material_digest,
            &[],
        )
    }

    pub fn prepare_call_for_actor_with_material_and_public_sources(
        &mut self,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        public_sources: &[ResearchSource],
    ) -> Result<PendingCall> {
        self.prepare_call_for_actor_with_public_sources_internal(
            role,
            job_id,
            principal,
            material_digest,
            public_sources,
            &[],
            &[],
        )
    }

    /// Add only actor-owned, runtime-derived memory/belief/retrieval sources
    /// to a research call.  These sources are deliberately separate from
    /// public pack sources: callers must carry the actor scope and receipt
    /// lineage in the payload so the host can reject a cross-actor handoff.
    pub(crate) fn prepare_call_for_actor_with_material_and_scoped_sources(
        &mut self,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        scoped_sources: &[ResearchSource],
    ) -> Result<PendingCall> {
        self.prepare_call_for_actor_with_public_sources_internal(
            role,
            job_id,
            principal,
            material_digest,
            &[],
            scoped_sources,
            &[],
        )
    }

    pub(crate) fn prepare_call_for_actor_with_material_and_authoritative_public_and_scoped_sources_after_guard(
        &mut self,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        authoritative_sources: &[AuthoritativePublicSource],
        scoped_sources: &[ResearchSource],
    ) -> Result<PendingCall> {
        if authoritative_sources.iter().any(|source| {
            !source
                .matches_world_branch(&self.world_pack.pack.world_id, &self.store.head().branch_id)
        }) {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        self.prepare_call_for_actor_with_public_sources_internal(
            role,
            job_id,
            principal,
            material_digest,
            &[],
            scoped_sources,
            authoritative_sources,
        )
    }

    pub(crate) fn prepare_call_for_actor_with_material_and_authoritative_public_sources_after_guard(
        &mut self,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        authoritative_sources: &[AuthoritativePublicSource],
    ) -> Result<PendingCall> {
        if authoritative_sources.iter().any(|source| {
            !source
                .matches_world_branch(&self.world_pack.pack.world_id, &self.store.head().branch_id)
        }) {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        self.prepare_call_for_actor_with_public_sources_internal(
            role,
            job_id,
            principal,
            material_digest,
            &[],
            &[],
            authoritative_sources,
        )
    }

    fn prepare_call_for_actor_with_public_sources_internal(
        &mut self,
        role: ResearchRole,
        job_id: &str,
        principal: &str,
        material_digest: &str,
        public_sources: &[ResearchSource],
        scoped_sources: &[ResearchSource],
        authoritative_sources: &[AuthoritativePublicSource],
    ) -> Result<PendingCall> {
        if self.session_id.is_empty() {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        if self.store.is_paused() {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if job_id.is_empty() || !is_sha256_digest(material_digest) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let ordinal = self
            .calls
            .checked_add(self.pending.len() as u64)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let request_id = format!("research-request-{ordinal}");
        if principal.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let actor_bound_role = matches!(
            role,
            ResearchRole::ActorIntent | ResearchRole::NpcSpeech | ResearchRole::MindInterpreter
        );
        let product_player_action = role == ResearchRole::ActorIntent && principal == "player";
        if actor_bound_role
            && !product_player_action
            && !self.world_pack.npc_ids.iter().any(|id| id == principal)
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if actor_bound_role {
            if let Some(task_id) = job_id.strip_prefix("auto-") {
                let expected_actor = self
                    .scheduler
                    .tasks()
                    .into_iter()
                    .find(|task| task.task_id == task_id)
                    .map(|task| task.actor_id)
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                if expected_actor != principal {
                    return Err(Error::new("UNAUTHORIZED_SOURCE"));
                }
            }
        }
        let fixed_principal = match role {
            ResearchRole::WorldProposer | ResearchRole::SemanticAdjudicator => Some("author"),
            ResearchRole::PlayerNarrator => Some("player"),
            ResearchRole::NarrationVerifier => Some("verifier"),
            _ => None,
        };
        if fixed_principal.is_some_and(|expected| principal != expected) {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if !scoped_sources.is_empty()
            && (!actor_bound_role
                || (!product_player_action
                    && !self.world_pack.npc_ids.iter().any(|id| id == principal)))
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let mut context_builder = ResearchContextBuilder::new(&request_id, role, principal)
            .with_head(self.store.head().clone())
            // Product actors accumulate authorized observations and events
            // across many rounds. Keep this bounded, but do not let the
            // compact research fixture bound stop a valid product session.
            .with_source_limit(512);
        for rule in &self.world_pack.pack.rules {
            let (read_scope, content_scope) = if rule.access_scope == "public" {
                ("public".to_string(), "public".to_string())
            } else if let Some(owner) = rule.access_scope.strip_prefix("private:") {
                (format!("actor:{owner}"), format!("actor:{owner}"))
            } else {
                ("private".into(), "private".into())
            };
            context_builder = context_builder.add_source(ResearchSource::new(
                &self.world_pack.pack.world_id,
                &self.store.head().branch_id,
                &rule.rule_ref,
                "pack_rule",
                &read_scope,
                &content_scope,
                research_source_payload(
                    role,
                    &rule.rule_ref,
                    &rule.text,
                    rule.access_scope == "public",
                ),
            )?);
        }
        for source in public_sources {
            if source.read_scope != "public"
                || source.content_scope != "public"
                || source.kind == "persisted_typed_lock_state"
                || source.local_id.starts_with("private:")
            {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
            context_builder = context_builder.add_source(source.clone());
        }
        for source in scoped_sources {
            let expected_scope = format!("actor:{principal}");
            let valid_kind = matches!(
                source.kind.as_str(),
                "scoped_memory"
                    | "scoped_belief"
                    | "scoped_retrieval"
                    | "scoped_fork_retrieval"
                    | "scoped_historical_retrieval"
            );
            let has_lineage = source
                .payload
                .get("source_receipt_refs")
                .and_then(Value::as_array)
                .is_some_and(|refs| {
                    !refs.is_empty()
                        && refs
                            .iter()
                            .all(|value| value.as_str().is_some_and(|receipt| !receipt.is_empty()))
                })
                && source
                    .payload
                    .get("source_event_id")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
                && source
                    .payload
                    .get("source_event_digest")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty());
            if !valid_kind
                || source.world_id != self.world_pack.pack.world_id
                || source.branch_origin != self.store.head().branch_id
                || source.version != "1"
                || source.read_scope != expected_scope
                || source.content_scope != expected_scope
                || source.payload.get("owner").and_then(Value::as_str) != Some(principal)
                || !has_lineage
            {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
            context_builder = context_builder.add_source(source.clone());
        }
        for source in authoritative_sources {
            context_builder = context_builder.add_source(source.source().clone());
        }
        let context = context_builder.build()?;
        let capability = ResearchValidationCapability::issue(job_id, &context)?;
        let context_digest = context.context_digest.clone();
        let body = canonical_json(
            &serde_json::json!({"protocol_version":"r1.research/2.0","role":role,"job_id":job_id,"context":context}),
        )?;
        // Product runs keep the complete authority envelope locally, including
        // source receipts and the canonical witness.  The provider wire is
        // compacted by product_wire; do not let the local audit envelope cap
        // terminate a valid long-running world before that compaction occurs.
        if body.len() > 32 * 1024 * 1024 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let request = ModelRequest::new(&request_id, job_id, role, "mock-model", body.clone())?;
        let call_id = format!("research-call-{ordinal}");
        let pending = PendingCall {
            call_id: call_id.clone(),
            job_id: job_id.into(),
            role,
            principal: principal.into(),
            material_digest: material_digest.into(),
            request_digest: request.request_digest.clone(),
            request_bytes: body,
            context_digest,
            attempt: 0,
            transport_no: 0,
            run_epoch: self.store.head().run_epoch.clone(),
            writer_generation: self.store.head().writer_generation.clone(),
        };
        self.store.persist_call(
            &call_id,
            job_id,
            role.as_str(),
            &format!("{call_id}:attempt-{}", pending.attempt),
            principal,
            material_digest,
            &pending.request_digest,
            &pending.request_bytes,
        )?;
        self.pending.insert(call_id.clone(), pending.clone());
        self.capabilities.insert(call_id, capability);
        self.calls = self.calls.saturating_add(1);
        Ok(pending)
    }

    pub fn reserve_provider_send(
        &mut self,
        call_id: &str,
        provider_request_digest: &str,
    ) -> Result<ProviderSendReservation> {
        if !self.pending.contains_key(call_id) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.store
            .reserve_provider_send(call_id, provider_request_digest)?;
        Ok(ProviderSendReservation::new(
            call_id,
            provider_request_digest,
        ))
    }

    pub fn reserve_provider_send_with_body(
        &mut self,
        call_id: &str,
        provider_request_digest: &str,
        provider_request_bytes: &[u8],
    ) -> Result<ProviderSendReservation> {
        if !self.pending.contains_key(call_id) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.store.reserve_provider_send_with_body(
            call_id,
            provider_request_digest,
            provider_request_bytes,
        )?;
        Ok(ProviderSendReservation::new(
            call_id,
            provider_request_digest,
        ))
    }

    pub(crate) fn reserve_product_provider_send(
        &mut self,
        call_id: &str,
        provider_request_digest: &str,
        provider_request_bytes: &[u8],
        call_limit: Option<u64>,
    ) -> Result<ProviderSendReservation> {
        let Some(limit) = call_limit else {
            return self.reserve_provider_send_with_body(
                call_id,
                provider_request_digest,
                provider_request_bytes,
            );
        };
        if !self.pending.contains_key(call_id) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.store.reserve_product_provider_send(
            call_id,
            provider_request_digest,
            provider_request_bytes,
            limit,
        )?;
        Ok(ProviderSendReservation::new(
            call_id,
            provider_request_digest,
        ))
    }

    pub(crate) fn has_unsettled_provider_send(&self) -> Result<bool> {
        self.store.has_unsettled_provider_send()
    }

    pub(crate) fn reserved_provider_call_count(&self) -> Result<u64> {
        self.store.reserved_provider_call_count()
    }

    pub fn bind_trusted_single_send_scope(
        &self,
        capability: &VerifiedOwnerCapability,
        identity: &S1BoundMaterialIdentity,
        request: &ModelRequest,
    ) -> Result<VerifiedS1PreparedScope> {
        let prepared =
            VerifiedS1PreparedScope::from_loaded_material(capability, identity, request)?;
        if prepared.scope().world_id != self.store.head().world_id
            || prepared.scope().branch_id != self.store.head().branch_id
            || prepared.projection_digest() != self.store.head().projection_digest
        {
            return Err(Error::new("OWNER_CAPABILITY_SCOPE_MISMATCH"));
        }
        Ok(prepared)
    }

    pub fn reserve_trusted_single_send(
        &mut self,
        capability: &VerifiedOwnerCapability,
        prepared: &VerifiedS1PreparedScope,
    ) -> Result<TrustedSendReservation> {
        let now = trusted_unix_seconds()?;
        self.reserve_trusted_single_send_inner(capability, prepared, now)
    }

    #[cfg(feature = "test-authority")]
    pub fn reserve_trusted_single_send_at(
        &mut self,
        capability: &VerifiedOwnerCapability,
        prepared: &VerifiedS1PreparedScope,
        now: u64,
    ) -> Result<TrustedSendReservation> {
        self.reserve_trusted_single_send_inner(capability, prepared, now)
    }

    fn reserve_trusted_single_send_inner(
        &mut self,
        capability: &VerifiedOwnerCapability,
        prepared: &VerifiedS1PreparedScope,
        now: u64,
    ) -> Result<TrustedSendReservation> {
        capability.payload().validate_scope(prepared.scope())?;
        if prepared.scope().world_id != self.store.head().world_id
            || prepared.scope().branch_id != self.store.head().branch_id
            || prepared.projection_digest() != self.store.head().projection_digest
        {
            return Err(Error::new("OWNER_CAPABILITY_SCOPE_MISMATCH"));
        }
        self.store
            .reserve_trusted_single_send(capability.payload(), now)
    }

    pub fn trusted_single_send_entry(
        &self,
        approval_id: &str,
    ) -> Result<Option<TrustedSendLedgerEntry>> {
        self.store.trusted_single_send_entry(approval_id)
    }

    pub fn commit_trusted_single_send(
        &mut self,
        owner_reservation: &TrustedSendReservation,
    ) -> Result<()> {
        self.store
            .mark_trusted_single_send_committed(owner_reservation)
    }

    pub fn invoke_trusted_single_send<T: ModelTransport + ?Sized>(
        &mut self,
        transport: &T,
        owner_reservation: &TrustedSendReservation,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        provider_reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        let now = trusted_unix_seconds()?;
        self.invoke_trusted_single_send_inner(
            transport,
            owner_reservation,
            permit,
            request,
            context,
            provider_reservation,
            cancel,
            now,
        )
    }

    #[cfg(feature = "test-authority")]
    pub fn invoke_trusted_single_send_at<T: ModelTransport + ?Sized>(
        &mut self,
        transport: &T,
        owner_reservation: &TrustedSendReservation,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        provider_reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
        now: u64,
    ) -> Result<ProviderResult> {
        self.invoke_trusted_single_send_inner(
            transport,
            owner_reservation,
            permit,
            request,
            context,
            provider_reservation,
            cancel,
            now,
        )
    }

    fn invoke_trusted_single_send_inner<T: ModelTransport + ?Sized>(
        &mut self,
        transport: &T,
        owner_reservation: &TrustedSendReservation,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        provider_reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
        now: u64,
    ) -> Result<ProviderResult> {
        owner_reservation.validate_at(now)?;
        if request.request_id != provider_reservation.call_id() {
            return Err(Error::new("OWNER_CAPABILITY_CALL_BINDING_MISMATCH"));
        }
        owner_reservation.validate_invocation(request, context)?;
        let pending = self
            .pending
            .get(provider_reservation.call_id())
            .ok_or_else(|| Error::new("PROVIDER_CALL_NOT_AVAILABLE"))?;
        if pending.job_id != request.job_id
            || pending.principal != "npc-a"
            || pending.role != ResearchRole::ActorIntent
        {
            return Err(Error::new("OWNER_CAPABILITY_SCOPE_MISMATCH"));
        }
        let binding = self
            .store
            .call_binding(provider_reservation.call_id())?
            .ok_or_else(|| Error::new("PROVIDER_CALL_NOT_AVAILABLE"))?;
        if binding.attempt_id != owner_reservation.attempt_id()
            || binding.provider_request_digest.as_deref() != Some(request.request_digest.as_str())
            || binding.provider_request_bytes.as_deref() != Some(request.body.as_slice())
            || binding.state != "send_reserved"
        {
            return Err(Error::new("OWNER_CAPABILITY_ATTEMPT_BINDING_MISMATCH"));
        }
        owner_reservation.consume_for_request(&request.request_digest)?;
        match transport.invoke(permit, request, context, provider_reservation, cancel) {
            Ok(result) => {
                if let Err(error) = self.store.mark_trusted_single_send_response(
                    owner_reservation,
                    &result.provider_request_id,
                ) {
                    let _ = self
                        .store
                        .mark_trusted_single_send_unknown(owner_reservation);
                    return Err(error);
                }
                Ok(result)
            }
            Err(error) => {
                self.store
                    .mark_trusted_single_send_unknown(owner_reservation)?;
                Err(error)
            }
        }
    }

    pub fn accept_provider_result(
        &mut self,
        call_id: &str,
        request_digest: &str,
        result: ProviderResult,
    ) -> Result<RoleOutcome> {
        let pending = self
            .pending
            .get(call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if request_digest != pending.request_digest
            || result.content_bytes.is_empty()
            || result.request_digest.is_empty()
            || result.finish_reason != "stop"
            || result.transport_status != 200
            || !result.raw_body_digest.starts_with("sha256:")
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let output: crate::research_domain::RoleOutput =
            serde_json::from_slice(&result.content_bytes)
                .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        output.validate(pending.role, &pending.job_id)?;
        let output_digest = output.digest()?;
        let binding = self
            .store
            .call_binding(call_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if !matches!(
            binding.state.as_str(),
            "send_reserved" | "response_captured"
        ) || binding.provider_request_digest.as_deref() != Some(result.request_digest.as_str())
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        self.store.store_response(
            call_id,
            &result.raw_body_digest,
            &digest_bytes(&result.content_bytes),
            &result.content_bytes,
            result.raw_body_bytes.as_deref(),
        )?;
        Ok(RoleOutcome {
            call_id: call_id.into(),
            job_id: pending.job_id,
            role: pending.role,
            principal: pending.principal,
            request_digest: pending.request_digest,
            context_digest: pending.context_digest,
            output,
            response_digest: result.raw_body_digest,
            output_digest,
            run_epoch: pending.run_epoch,
            writer_generation: pending.writer_generation,
        })
    }

    pub fn accept_derived_role_output(
        &mut self,
        call_id: &str,
        request_digest: &str,
        result: ProviderResult,
        output: RoleOutput,
        decoder_version: &str,
        wire_schema: &str,
        mapping_result: Value,
    ) -> Result<RoleOutcome> {
        let pending = self
            .pending
            .get(call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if request_digest != pending.request_digest
            || result.content_bytes.is_empty()
            || result.request_digest.is_empty()
            || result.finish_reason != "stop"
            || result.transport_status != 200
            || !result.raw_body_digest.starts_with("sha256:")
            || decoder_version.is_empty()
            || wire_schema.is_empty()
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        output.validate(pending.role, &pending.job_id)?;
        let normalized_digest = output.digest()?;
        let binding = self
            .store
            .call_binding(call_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if !matches!(
            binding.state.as_str(),
            "send_reserved" | "response_captured"
        ) || binding.provider_request_digest.as_deref() != Some(result.request_digest.as_str())
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let audit_id = format!("model-decision:{call_id}:{normalized_digest}");
        let derived_receipt = serde_json::json!({
            "schema": "r1.research.model-decision-derived-receipt/1",
            "kind": "MODEL_DECISION_DERIVED",
            "audit_id": audit_id,
            "call_id": call_id,
            "job_id": pending.job_id,
            "request_digest": pending.request_digest,
            "provider_request_digest": result.request_digest,
            "provider_request_id": result.provider_request_id,
            "original_content_sha": digest_bytes(&result.content_bytes),
            "original_raw_body_sha": result.raw_body_digest,
            "normalized_sha": normalized_digest,
            "decoder_version": decoder_version,
            "wire_schema": wire_schema,
            "mapping_result": mapping_result,
            "normalized_output": output,
            "raw_content_unchanged": true,
            "world_effect_class": if output.kind == "act" { "WORLD_MUTATION_CANDIDATE" } else { "NO_WORLD_EFFECT" },
            "world_commit_permitted": output.kind == "act",
        });
        self.store.store_derived_response(
            call_id,
            &result.raw_body_digest,
            &digest_bytes(&result.content_bytes),
            &result.content_bytes,
            result.raw_body_bytes.as_deref(),
            &audit_id,
            &derived_receipt,
        )?;
        Ok(RoleOutcome {
            call_id: call_id.into(),
            job_id: pending.job_id,
            role: pending.role,
            principal: pending.principal,
            request_digest: pending.request_digest,
            context_digest: pending.context_digest,
            output,
            response_digest: result.raw_body_digest,
            output_digest: normalized_digest,
            run_epoch: pending.run_epoch,
            writer_generation: pending.writer_generation,
        })
    }

    pub(crate) fn http_response_count(&self) -> Result<u64> {
        self.store.http_response_count()
    }

    pub fn capture_transport_response_body(
        &mut self,
        capture: &TransportResponseCapture,
    ) -> Result<()> {
        let pending = self
            .pending
            .get(&capture.call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        self.store.capture_transport_response_body(
            &capture.call_id,
            &pending.request_digest,
            &capture.provider_request_digest,
            &capture.raw_body_digest,
            capture.http_status,
            &capture.content_type,
            &capture.raw_body,
        )
    }

    pub fn classify_transport_response(
        &mut self,
        capture: &TransportResponseCapture,
        classification: &'static str,
    ) -> Result<()> {
        let pending = self
            .pending
            .get(&capture.call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        self.store.classify_transport_response(
            &capture.call_id,
            &pending.request_digest,
            &capture.provider_request_digest,
            &capture.raw_body_digest,
            classification,
        )
    }

    pub fn capture_provider_response(
        &mut self,
        call_id: &str,
        request_digest: &str,
        result: &ProviderResult,
    ) -> Result<()> {
        let raw_body = result
            .raw_body_bytes
            .as_deref()
            .ok_or_else(|| Error::new("RAW_RESPONSE_UNAVAILABLE"))?;
        self.store.capture_response(
            call_id,
            request_digest,
            &result.provider_request_id,
            &result.request_digest,
            &result.raw_body_digest,
            &result.reported_model,
            result.transport_status,
            &result.finish_reason,
            result.latency_ms,
            raw_body,
            &result.content_bytes,
        )
    }

    pub fn record_protocol_invalid_response(
        &mut self,
        call_id: &str,
        request_digest: &str,
        result: &ProviderResult,
        protocol_error: &str,
    ) -> Result<()> {
        self.store.store_protocol_invalid_response(
            call_id,
            request_digest,
            &result.provider_request_id,
            &result.request_digest,
            &result.raw_body_digest,
            &result.reported_model,
            result.transport_status,
            &result.finish_reason,
            result.latency_ms,
            protocol_error,
            result.raw_body_bytes.as_deref(),
            &result.content_bytes,
        )?;
        // A protocol-invalid response is a known, durably recorded failure.
        // It cannot be resumed into a world effect, so retaining its pending
        // capability would only make later ordinal allocation and scheduling
        // depend on a call that is already terminal.  Unknown transport
        // outcomes intentionally use a separate path and remain recoverable.
        self.pending.remove(call_id);
        self.capabilities.remove(call_id);
        Ok(())
    }

    fn validate_provider_role_outcome(
        &self,
        outcome: &RoleOutcome,
    ) -> Result<(PendingCall, crate::research_store::StoredCall)> {
        let pending = self
            .pending
            .get(&outcome.call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        self.store.verify_authority_for_provider_commit()?;
        if pending.job_id != outcome.job_id
            || pending.role != outcome.role
            || pending.principal != outcome.principal
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if outcome.run_epoch != pending.run_epoch
            || outcome.writer_generation != pending.writer_generation
            || outcome.run_epoch != self.store.head().run_epoch
            || outcome.writer_generation != self.store.head().writer_generation
            || outcome.request_digest != pending.request_digest
            || outcome.output.digest()? != outcome.output_digest
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        let request_value: Value = serde_json::from_slice(&pending.request_bytes)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let context: ResearchContextEnvelope = request_value
            .get("context")
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))
            .and_then(|value| {
                serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
            })?;
        context.verify()?;
        let capability = self
            .capabilities
            .get(&outcome.call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        capability.verify(
            &outcome.job_id,
            &context,
            self.store.head(),
            outcome.role,
            &outcome.principal,
        )?;
        if context.role != outcome.role
            || context.principal != outcome.principal
            || context.head != *self.store.head()
            || context.context_digest != pending.context_digest
            || context.context_digest != outcome.context_digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.validate_context_sources(&context, outcome.role)?;
        outcome.output.validate(outcome.role, &outcome.job_id)?;
        let binding = self
            .store
            .call_binding(&outcome.call_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if binding.state != "response_stored"
            || binding.job_id != outcome.job_id
            || binding.role != outcome.role.as_str()
            || binding.request_digest != outcome.request_digest
            || binding.response_digest.as_deref() != Some(outcome.response_digest.as_str())
            || binding
                .content_body
                .as_deref()
                .or(binding.raw_body.as_deref())
                .is_none_or(|content| content.is_empty())
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let persisted_content = binding
            .content_body
            .as_deref()
            .or(binding.raw_body.as_deref())
            .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))?;
        let legacy_output =
            serde_json::from_slice::<crate::research_domain::RoleOutput>(persisted_content)
                .ok()
                .filter(|output| output.validate(pending.role, &pending.job_id).is_ok());
        let persisted_output = match legacy_output {
            Some(output) => {
                if output != outcome.output || output.digest()? != outcome.output_digest {
                    return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
                }
                output
            }
            None => {
                let audit_id = format!(
                    "model-decision:{}:{}",
                    outcome.call_id, outcome.output_digest
                );
                let receipt = self
                    .store
                    .audit_json(&audit_id)?
                    .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))?;
                if !derived_receipt_is_valid_for_outcome(&receipt, outcome, &binding) {
                    return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
                }
                let normalized: crate::research_domain::RoleOutput =
                    serde_json::from_value(receipt["normalized_output"].clone())
                        .map_err(|_| Error::new("INVALID_PROVIDER_RESPONSE"))?;
                normalized
                    .validate(pending.role, &pending.job_id)
                    .map_err(|_| Error::new("INVALID_PROVIDER_RESPONSE"))?;
                if normalized != outcome.output || normalized.digest()? != outcome.output_digest {
                    return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
                }
                normalized
            }
        };
        if persisted_output != outcome.output || persisted_output.digest()? != outcome.output_digest
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        Ok((pending, binding))
    }

    fn validate_context_sources(
        &self,
        context: &ResearchContextEnvelope,
        role: ResearchRole,
    ) -> Result<()> {
        for source in &context.visible_sources {
            if source.kind == "persisted_open_projection" {
                if !matches!(
                    role,
                    ResearchRole::ActorIntent | ResearchRole::MindInterpreter
                ) || source.read_scope != "public"
                    || source.content_scope != "public"
                    || source.world_id != self.store.head().world_id
                    || source.branch_origin != self.store.head().branch_id
                    || !source
                        .local_id
                        .starts_with(&format!("open-actor-view:{}:", context.principal))
                {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
                let provenance = source
                    .payload
                    .get("source_provenance")
                    .and_then(Value::as_object)
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                if provenance.get("world_id").and_then(Value::as_str)
                    != Some(self.store.head().world_id.as_str())
                    || provenance.get("branch_id").and_then(Value::as_str)
                        != Some(self.store.head().branch_id.as_str())
                    || provenance
                        .get("event_head_seq")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || provenance
                        .get("event_head_digest")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || provenance
                        .get("projection_digest")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || source.payload.get("actor").and_then(Value::as_str)
                        != Some(context.principal.as_str())
                {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
                let open_head = source
                    .payload
                    .get("open_head")
                    .and_then(Value::as_object)
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                if open_head
                    .get("seq")
                    .and_then(Value::as_u64)
                    .map(|seq| seq.to_string())
                    .as_deref()
                    != provenance.get("event_head_seq").and_then(Value::as_str)
                    || open_head.get("head_digest").and_then(Value::as_str)
                        != provenance.get("event_head_digest").and_then(Value::as_str)
                    || open_head.get("projection_digest").and_then(Value::as_str)
                        != provenance.get("projection_digest").and_then(Value::as_str)
                    || source
                        .payload
                        .get("world_facts")
                        .and_then(Value::as_array)
                        .is_none()
                {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
                continue;
            }
            if matches!(
                source.kind.as_str(),
                "scoped_memory" | "scoped_belief" | "scoped_retrieval" | "scoped_fork_retrieval"
            ) {
                if !matches!(
                    role,
                    ResearchRole::ActorIntent
                        | ResearchRole::NpcSpeech
                        | ResearchRole::MindInterpreter
                ) {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
                let expected_scope = format!("actor:{}", context.principal);
                let has_lineage = source
                    .payload
                    .get("source_receipt_refs")
                    .and_then(Value::as_array)
                    .is_some_and(|refs| {
                        !refs.is_empty()
                            && refs.iter().all(|value| {
                                value.as_str().is_some_and(|receipt| !receipt.is_empty())
                            })
                    })
                    && source
                        .payload
                        .get("source_event_id")
                        .and_then(Value::as_str)
                        .is_some_and(|value| !value.is_empty())
                    && source
                        .payload
                        .get("source_event_digest")
                        .and_then(Value::as_str)
                        .is_some_and(|value| !value.is_empty());
                if source.world_id != self.store.head().world_id
                    || source.branch_origin != self.store.head().branch_id
                    || source.version != "1"
                    || source.read_scope != expected_scope
                    || source.content_scope != expected_scope
                    || source.payload.get("owner").and_then(Value::as_str)
                        != Some(context.principal.as_str())
                    || !has_lineage
                {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
                continue;
            }
            let Some(rule) = self
                .world_pack
                .pack
                .rules
                .iter()
                .find(|rule| rule.rule_ref == source.local_id)
            else {
                return Err(Error::new("INVALID_REFERENCE"));
            };
            let (read_scope, content_scope) = if rule.access_scope == "public" {
                ("public".to_string(), "public".to_string())
            } else if let Some(owner) = rule.access_scope.strip_prefix("private:") {
                (format!("actor:{owner}"), format!("actor:{owner}"))
            } else {
                return Err(Error::new("INVALID_REFERENCE"));
            };
            let expected = ResearchSource::new(
                &self.world_pack.pack.world_id,
                &self.store.head().branch_id,
                &rule.rule_ref,
                "pack_rule",
                &read_scope,
                &content_scope,
                research_source_payload(
                    role,
                    &rule.rule_ref,
                    &rule.text,
                    rule.access_scope == "public",
                ),
            )?;
            if source != &expected {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        Ok(())
    }

    /// Recheck the persisted product snapshot before a fresh Open admission.
    /// The research head alone cannot detect an intervening Open-only event.
    pub(crate) fn verify_product_open_context(
        &self,
        outcome: &RoleOutcome,
        projection: &crate::open_domain::OpenProjection,
    ) -> Result<()> {
        let pending = self
            .pending
            .get(&outcome.call_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let request: Value = serde_json::from_slice(&pending.request_bytes)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let context: ResearchContextEnvelope = serde_json::from_value(request["context"].clone())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        context.verify()?;
        if context.context_digest != outcome.context_digest {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        for source in &context.visible_sources {
            if source.kind != "persisted_open_projection"
                || source.payload["schema"] != "realworld-demo.authoritative-public/1"
            {
                continue;
            }
            let head = &source.payload["open_head"];
            if source.world_id != projection.world_id
                || source.branch_origin != projection.branch_id
                || head["seq"].as_u64() != Some(projection.seq)
                || head["head_digest"].as_str() != Some(projection.head_digest.as_str())
                || head["projection_digest"].as_str()
                    != Some(projection.semantic_digest()?.as_str())
            {
                return Err(Error::new("STALE_READ_SET"));
            }
        }
        Ok(())
    }

    /// Issue a durable one-use handoff only after the reserved response has
    /// passed the full ResearchHost authority and persisted-output checks.
    pub fn prepare_provider_commit(
        &mut self,
        outcome: &RoleOutcome,
    ) -> Result<ProviderCommitTicket> {
        let (pending, binding) = self.validate_provider_role_outcome(outcome)?;
        let provider_request_digest = binding
            .provider_request_digest
            .clone()
            .ok_or_else(|| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?;
        let response_digest = binding
            .response_digest
            .clone()
            .ok_or_else(|| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?;
        let material_digest = pending.material_digest.clone();
        let operation_id = format!("provider-commit:{}:{}", outcome.call_id, response_digest);
        let mut ticket = ProviderCommitTicket {
            ticket_id: String::new(),
            operation_id,
            call_id: outcome.call_id.clone(),
            job_id: outcome.job_id.clone(),
            role: outcome.role.as_str().into(),
            principal: outcome.principal.clone(),
            material_digest,
            request_digest: outcome.request_digest.clone(),
            provider_request_digest,
            context_digest: outcome.context_digest.clone(),
            response_digest,
            output_digest: outcome.output_digest.clone(),
            run_epoch: outcome.run_epoch.clone(),
            writer_generation: outcome.writer_generation.clone(),
            world_id: self.store.head().world_id.clone(),
            branch_id: self.store.head().branch_id.clone(),
            pack_digest: self.store.head().pack_digest.clone(),
            session_id: self.session_id.clone(),
        };
        let bytes = canonical_json(
            &serde_json::to_value(&ticket).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        )?;
        ticket.ticket_id = format!(
            "provider-ticket-{:x}",
            base16ct::HexDisplay(&Sha256::digest(bytes))
        );
        self.store.issue_provider_commit_ticket(&ticket)?;
        Ok(ticket)
    }

    /// Obtain the persisted source manifest for a verified commit ticket. The
    /// product may cite an observation only if this call actually received it.
    pub(crate) fn proposal_context(
        &self,
        ticket: &ProviderCommitTicket,
    ) -> Result<ResearchContextEnvelope> {
        let record = self
            .store
            .call_binding(&ticket.call_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let request: Value = serde_json::from_slice(&record.request_bytes)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let context: ResearchContextEnvelope = serde_json::from_value(request["context"].clone())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        context.verify()?;
        if context.principal != ticket.principal
            || context.context_digest != ticket.context_digest
            || context.head.world_id != ticket.world_id
            || context.head.branch_id != ticket.branch_id
            || context.role != ResearchRole::ActorIntent
            || record.request_digest != ticket.request_digest
        {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        Ok(context)
    }

    pub fn verify_provider_commit_ticket(
        &self,
        ticket: &ProviderCommitTicket,
        outcome: &RoleOutcome,
    ) -> Result<()> {
        let state = self
            .store
            .provider_commit_ticket_state(ticket)?
            .ok_or_else(|| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?;
        if state == "1" {
            let binding = self
                .store
                .call_binding(&ticket.call_id)?
                .ok_or_else(|| Error::new("PROVIDER_AUTHORITY_MISMATCH"))?;
            if binding.state != "consumed"
                || ticket.call_id != outcome.call_id
                || ticket.request_digest != outcome.request_digest
                || ticket.response_digest != outcome.response_digest
                || ticket.output_digest != outcome.output_digest
                || ticket.principal != outcome.principal
                || ticket.job_id != outcome.job_id
            {
                return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
            }
            return Ok(());
        }
        let (pending, binding) = self.validate_provider_role_outcome(outcome)?;
        if ticket.call_id != outcome.call_id
            || ticket.job_id != outcome.job_id
            || ticket.role != outcome.role.as_str()
            || ticket.principal != outcome.principal
            || ticket.material_digest != pending.material_digest
            || ticket.request_digest != outcome.request_digest
            || ticket.provider_request_digest
                != binding
                    .provider_request_digest
                    .as_deref()
                    .unwrap_or_default()
            || ticket.context_digest != outcome.context_digest
            || ticket.response_digest != outcome.response_digest
            || ticket.output_digest != outcome.output_digest
            || ticket.run_epoch != outcome.run_epoch
            || ticket.writer_generation != outcome.writer_generation
            || ticket.world_id != self.store.head().world_id
            || ticket.branch_id != self.store.head().branch_id
            || ticket.pack_digest != self.store.head().pack_digest
            || (!self.store.is_reconciliation_required() && ticket.session_id != self.session_id)
        {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        Ok(())
    }

    pub fn finalize_provider_commit(
        &mut self,
        ticket: &ProviderCommitTicket,
        outcome: RoleOutcome,
    ) -> Result<()> {
        if self.store.provider_commit_ticket_state(ticket)?.as_deref() == Some("1") {
            self.verify_provider_commit_ticket(ticket, &outcome)?;
            return Ok(());
        }
        self.commit_role_outcome_inner(outcome, Some(ticket), None)
    }

    pub(crate) fn finalize_provider_commit_with_authority(
        &mut self,
        ticket: &ProviderCommitTicket,
        outcome: RoleOutcome,
        world_effect_applied: bool,
    ) -> Result<()> {
        if self.store.provider_commit_ticket_state(ticket)?.as_deref() == Some("1") {
            self.verify_provider_commit_ticket(ticket, &outcome)?;
            return Ok(());
        }
        self.commit_role_outcome_inner(outcome, Some(ticket), Some(world_effect_applied))
    }

    pub fn commit_role_outcome(&mut self, outcome: RoleOutcome) -> Result<()> {
        self.commit_role_outcome_inner(outcome, None, None)
    }

    fn commit_role_outcome_inner(
        &mut self,
        outcome: RoleOutcome,
        ticket: Option<&ProviderCommitTicket>,
        authority_effect: Option<bool>,
    ) -> Result<()> {
        if let Some(ticket) = ticket {
            self.verify_provider_commit_ticket(ticket, &outcome)?;
        }
        let pending = self
            .pending
            .get(&outcome.call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        self.store.verify_authority_for_provider_commit()?;
        if pending.job_id != outcome.job_id || pending.principal != outcome.principal {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if outcome.run_epoch != pending.run_epoch
            || outcome.writer_generation != pending.writer_generation
            || outcome.run_epoch != self.store.head().run_epoch
            || outcome.writer_generation != self.store.head().writer_generation
            || outcome.request_digest != pending.request_digest
            || outcome.output.digest()? != outcome.output_digest
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        let request_value: Value = serde_json::from_slice(&pending.request_bytes)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let context: ResearchContextEnvelope = request_value
            .get("context")
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))
            .and_then(|value| {
                serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))
            })?;
        context.verify()?;
        let capability = self
            .capabilities
            .get(&outcome.call_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        capability.verify(
            &outcome.job_id,
            &context,
            self.store.head(),
            outcome.role,
            &outcome.principal,
        )?;
        if context.role != outcome.role
            || context.principal != outcome.principal
            || context.head != *self.store.head()
            || context.context_digest != pending.context_digest
            || context.context_digest != outcome.context_digest
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.validate_context_sources(&context, outcome.role)?;
        outcome.output.validate(outcome.role, &outcome.job_id)?;
        let binding = self
            .store
            .call_binding(&outcome.call_id)?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if binding.state != "response_stored"
            || binding.job_id != outcome.job_id
            || binding.role != outcome.role.as_str()
            || binding.request_digest != outcome.request_digest
            || binding.response_digest.as_deref() != Some(outcome.response_digest.as_str())
            || binding
                .content_body
                .as_deref()
                .or(binding.raw_body.as_deref())
                .is_none_or(|content| content.is_empty())
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let persisted_content = binding
            .content_body
            .as_deref()
            .or(binding.raw_body.as_deref())
            .ok_or_else(|| Error::new("INVALID_PROVIDER_RESPONSE"))?;
        let legacy_output =
            serde_json::from_slice::<crate::research_domain::RoleOutput>(persisted_content)
                .ok()
                .filter(|output| output.validate(pending.role, &pending.job_id).is_ok());
        let persisted_output = match legacy_output {
            Some(output) => {
                if output != outcome.output || output.digest()? != outcome.output_digest {
                    return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
                }
                output
            }
            None => {
                let audit_id = format!(
                    "model-decision:{}:{}",
                    outcome.call_id, outcome.output_digest
                );
                let receipt = match self.store.audit_json(&audit_id)? {
                    Some(receipt) => receipt,
                    None => return Err(Error::new("INVALID_PROVIDER_RESPONSE")),
                };
                let receipt_valid =
                    derived_receipt_is_valid_for_outcome(&receipt, &outcome, &binding);
                if !receipt_valid {
                    return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
                }
                let normalized: crate::research_domain::RoleOutput =
                    match serde_json::from_value(receipt["normalized_output"].clone()) {
                        Ok(normalized) => normalized,
                        Err(_) => return Err(Error::new("INVALID_PROVIDER_RESPONSE")),
                    };
                if normalized.validate(pending.role, &pending.job_id).is_err() {
                    return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
                }
                let normalized_digest = normalized.digest()?;
                if normalized != outcome.output || normalized_digest != outcome.output_digest {
                    return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
                }
                normalized
            }
        };
        if persisted_output != outcome.output || persisted_output.digest()? != outcome.output_digest
        {
            return Err(Error::new("INVALID_PROVIDER_RESPONSE"));
        }
        let mind_effect_applied =
            outcome.output.kind == "mind_update" && authority_effect.is_some();
        let kind = match outcome.output.kind.as_str() {
            "idle" => "idle_decision",
            "speak" => "utterance",
            "mind_update" if mind_effect_applied => "mind_update_committed",
            "mind_update" => "mind_update_proposal",
            // ResearchHost's RoleOutput is not an OpenRuntime ActionIntent.  A
            // free-text `act` therefore remains a proposal until a validated
            // OpenRuntime/reducer commit ticket exists.
            "act" => "action_proposal",
            "clarify" => "clarification",
            _ => return Err(Error::new("INVALID_SCHEMA")),
        };
        let scheduler_state = serde_json::to_value(self.scheduler.state())
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let payload = if kind == "action_proposal" {
            let (authority, world_effect_applied) = match authority_effect {
                Some(true) => ("open_reducer_accepted", true),
                Some(false) => ("open_reducer_rejected", false),
                None => ("proposal_only", false),
            };
            serde_json::json!({
                "job_id": outcome.job_id,
                "role": outcome.role,
                "kind": outcome.output.kind,
                "actor_id": outcome.principal,
                "effect": {"action_text": outcome.output.text, "actor_id": outcome.principal, "sim_time_ms": self.sim_time_ms.to_string(), "authority": authority, "world_effect_applied": world_effect_applied},
                "response_digest": outcome.response_digest,
                "tasks": serde_json::to_value(self.scheduler.tasks()).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
                "scheduler": scheduler_state.clone()
            })
        } else if matches!(kind, "mind_update_proposal" | "mind_update_committed") {
            serde_json::json!({
                "job_id": outcome.job_id,
                "role": outcome.role,
                "kind": outcome.output.kind,
                "actor_id": outcome.principal,
                "text": outcome.output.text,
                "authority": if mind_effect_applied { "open_runtime_mind_persisted" } else { "proposal_only" },
                "mind_effect_applied": mind_effect_applied,
                "world_fact_write": false,
                "response_digest": outcome.response_digest,
                "tasks": serde_json::to_value(self.scheduler.tasks()).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
                "scheduler": scheduler_state.clone()
            })
        } else {
            serde_json::json!({"job_id":outcome.job_id,"role":outcome.role,"kind":outcome.output.kind,"actor_id":outcome.principal,"text":outcome.output.text,"response_digest":outcome.response_digest,"tasks": serde_json::to_value(self.scheduler.tasks()).map_err(|_| Error::new("SERIALIZE_ERROR"))?,"scheduler": scheduler_state})
        };
        let mut record = ResearchRecord::new_at(
            self.store.head(),
            kind,
            "mock",
            Some(outcome.principal.clone()),
            payload.clone(),
            &self.sim_time_ms.to_string(),
        )?;
        let mut projection = self.projection_after_record(payload.clone(), &record.kind)?;
        if kind == "action_proposal" {
            let before_state_digest = self.store.head().projection_digest.clone();
            let after_state_digest = digest_bytes(&canonical_json(&projection)?);
            if let Some(effect) = payload.get("effect").and_then(Value::as_object) {
                let mut effect = effect.clone();
                effect.insert(
                    "before_state_digest".into(),
                    Value::String(before_state_digest),
                );
                effect.insert(
                    "after_state_digest".into(),
                    Value::String(after_state_digest.clone()),
                );
                let mut updated_payload = payload.clone();
                updated_payload["effect"] = Value::Object(effect);
                record =
                    record.with_accepted_payload(updated_payload.clone(), after_state_digest)?;
                projection = self.projection_after_record(updated_payload, &record.kind)?;
            }
        }
        let fault = self.commit_fault.take().is_some();
        if let Some(ticket) = ticket {
            self.store.commit_record_and_consume_with_ticket(
                record,
                &projection,
                &outcome.call_id,
                ticket,
                fault,
            )?;
        } else {
            self.store
                .commit_record_and_consume(record, &projection, &outcome.call_id, fault)?;
        }
        self.pending.remove(&outcome.call_id);
        self.capabilities.remove(&outcome.call_id);
        self.mock_calls = self.mock_calls.saturating_add(1);
        Ok(())
    }

    pub fn pause(&mut self, reason: &str) -> Result<crate::research_domain::ResearchPauseAck> {
        let ack = self.store.pause(reason)?;
        self.pending.clear();
        self.capabilities.clear();
        Ok(ack)
    }
    pub fn close(&mut self) -> Result<crate::research_domain::ResearchPauseAck> {
        let ack = self.store.close()?;
        self.pending.clear();
        self.capabilities.clear();
        Ok(ack)
    }
    pub fn resume(&mut self, session_id: &str) -> Result<crate::research_domain::ResearchPauseAck> {
        let ack = self.store.resume(session_id)?;
        self.session_id = session_id.into();
        Ok(ack)
    }
    pub fn run_until(&mut self, bound: RunBound) -> Result<ResearchRunOutcome> {
        self.store.verify_current_authority()?;
        if self.calls >= bound.max_calls || self.store.records().len() as u64 >= bound.max_records {
            return Err(Error::new("LIMIT_REACHED"));
        }
        while self.calls < bound.max_calls
            && (self.store.records().len() as u64) < bound.max_records
        {
            let Some(next_due) = self.scheduler.next_due_time(self.sim_time_ms) else {
                break;
            };
            if next_due > self.sim_time_ms {
                self.advance_sim_time(next_due)?;
            }
            let actors = self.world_pack.npc_ids.clone();
            let scheduler_before_frontier = self.scheduler.clone();
            let tasks = match self.scheduler.fair_frontier(self.sim_time_ms, &actors) {
                Ok(tasks) => tasks,
                Err(error) => {
                    self.scheduler = scheduler_before_frontier;
                    return Err(error);
                }
            };
            if tasks.is_empty() {
                break;
            }
            for task in tasks {
                if self.calls >= bound.max_calls
                    || self.store.records().len() as u64 >= bound.max_records
                {
                    break;
                }
                let prior = self.scheduler.clone();
                let step = (|| -> Result<()> {
                    self.scheduler.mark(&task.task_id, "completed")?;
                    let pending = self.prepare_call_for_actor(
                        ResearchRole::ActorIntent,
                        &format!("auto-{}", task.task_id),
                        &task.actor_id,
                    )?;
                    let output = crate::research_domain::RoleOutput {
                        version: crate::research_domain::RESEARCH_PROTOCOL_VERSION.into(),
                        job_id: pending.job_id.clone(),
                        kind: "act".into(),
                        text: format!("mock autonomous proposal for {}", task.actor_id),
                        requested_listener_ids: Vec::new(),
                    };
                    let result = ProviderResult::mock(
                        &pending.call_id,
                        &pending.request_digest,
                        "mock-model",
                        serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
                        ProviderUsage::default(),
                    )?;
                    self.reserve_provider_send(&pending.call_id, &pending.request_digest)?;
                    let outcome = self.accept_provider_result(
                        &pending.call_id,
                        &pending.request_digest,
                        result,
                    )?;
                    self.commit_role_outcome(outcome)
                })();
                if let Err(error) = step {
                    self.scheduler = prior;
                    let failure_code = error.code();
                    if let Err(persist_error) = self.persist_scheduler_failure(failure_code) {
                        return Err(persist_error);
                    }
                    return Err(error);
                }
            }
        }
        Ok(self.run_outcome())
    }
    pub fn checkpoint(&mut self) -> Result<CheckpointRef> {
        self.store.checkpoint()
    }
    pub fn fork_at(
        &self,
        checkpoint: &CheckpointRef,
        new_branch_id: &str,
        purpose: &str,
    ) -> Result<BranchRef> {
        if new_branch_id.is_empty() || new_branch_id == self.head().branch_id {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))?
            .as_nanos();
        let sequence = RESEARCH_FORK_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let target_path = std::env::temp_dir().join(format!(
            "realworld-wp4ab-research-fork-{new_branch_id}-{nonce}-{}-{sequence}.sqlite",
            std::process::id()
        ));
        let (head, origin_digest) =
            self.store
                .fork_from_checkpoint(checkpoint, &target_path, new_branch_id, purpose)?;
        Ok(BranchRef {
            branch_id: new_branch_id.into(),
            source_checkpoint_id: checkpoint.checkpoint_id.clone(),
            head,
            target_path: target_path.to_string_lossy().into_owned(),
            origin_digest,
        })
    }

    pub fn set_commit_fault(&mut self, fault: Option<ResearchCommitFault>) {
        self.commit_fault = fault;
    }

    pub fn call_state(&self, call_id: &str) -> Result<Option<String>> {
        self.store.call_state(call_id)
    }

    fn advance_sim_time(&mut self, to: u64) -> Result<()> {
        let from = self.sim_time_ms;
        if to < from {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        let payload = serde_json::json!({"from_ms":from.to_string(),"to_ms":to.to_string(),"reason":"next_due_task","tasks":serde_json::to_value(self.scheduler.tasks()).map_err(|_| Error::new("SERIALIZE_ERROR"))?,"scheduler":serde_json::to_value(self.scheduler.state()).map_err(|_| Error::new("SERIALIZE_ERROR"))?});
        let record = ResearchRecord::new_at(
            self.store.head(),
            "time_advance",
            "mock",
            None,
            payload.clone(),
            &to.to_string(),
        )?;
        let mut projection = self.store.projection().clone();
        projection["last_record"] = payload.clone();
        projection["record_count"] = Value::from(self.store.records().len() as u64 + 1);
        projection["sim_time_ms"] = Value::String(to.to_string());
        projection["tasks"] = serde_json::to_value(self.scheduler.tasks())
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        projection["scheduler"] = serde_json::to_value(self.scheduler.state())
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        projection["last_time_advance"] = payload;
        self.store.append_record(record, &projection)?;
        self.sim_time_ms = to;
        Ok(())
    }

    fn persist_scheduler_failure(&mut self, failure_code: &str) -> Result<()> {
        let payload = serde_json::json!({
            "failure_code": failure_code,
            "tasks": serde_json::to_value(self.scheduler.tasks())
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            "scheduler": serde_json::to_value(self.scheduler.state())
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            "technical_only": true,
        });
        let record = ResearchRecord::new_at(
            self.store.head(),
            "control_fence",
            "mock.scheduler.failure",
            None,
            payload.clone(),
            &self.sim_time_ms.to_string(),
        )?;
        let projection = self.projection_after_record(payload, "control_fence")?;
        self.store.append_record(record, &projection)
    }

    fn projection_after_record(&self, payload: Value, kind: &str) -> Result<Value> {
        let mut projection = self.store.projection().clone();
        projection["last_record"] = payload.clone();
        projection["record_count"] = Value::from(self.store.records().len() as u64 + 1);
        projection["sim_time_ms"] = Value::String(self.sim_time_ms.to_string());
        projection["tasks"] = serde_json::to_value(self.scheduler.tasks())
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        projection["scheduler"] = serde_json::to_value(self.scheduler.state())
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        if kind == "action_proposal" {
            let actions = projection
                .get("accepted_actions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut actions = actions;
            actions.push(payload);
            projection["accepted_actions"] = Value::Array(actions);
        }
        Ok(projection)
    }
}

impl ResponseCaptureSink for ResearchHost {
    fn capture_response_body(&mut self, capture: &TransportResponseCapture) -> Result<()> {
        self.capture_transport_response_body(capture)
    }

    fn classify_response(
        &mut self,
        capture: &TransportResponseCapture,
        classification: &'static str,
    ) -> Result<()> {
        self.classify_transport_response(capture, classification)
    }
}

fn scheduler_from_projection(
    projection: &Value,
    world_pack: &ResearchWorldPack,
) -> Result<ResearchScheduler> {
    let tasks = match projection.get("tasks") {
        Some(value) => serde_json::from_value::<Vec<ResearchTask>>(value.clone())
            .map_err(|_| Error::new("CORRUPT_STATE"))?,
        None => Vec::new(),
    };
    let tasks = if tasks.is_empty() {
        initial_tasks(world_pack)
    } else {
        tasks
    };
    match projection.get("scheduler") {
        Some(value) => {
            let state: ResearchSchedulerState =
                serde_json::from_value(value.clone()).map_err(|_| Error::new("CORRUPT_STATE"))?;
            ResearchScheduler::from_tasks_with_state(tasks, state)
        }
        None => ResearchScheduler::from_tasks(tasks),
    }
}

fn initial_tasks(pack: &ResearchWorldPack) -> Vec<ResearchTask> {
    pack.npc_ids
        .iter()
        .enumerate()
        .map(|(index, actor_id)| ResearchTask {
            task_id: format!("autonomous-{actor_id}"),
            actor_id: actor_id.clone(),
            due_sim_time_ms: (index as u64 + 1) * 1_000,
            earliest_effect_ms: (index as u64 + 1) * 1_000,
            decision_barrier_ms: None,
            dependency_ids: Vec::new(),
            impact: "minor".into(),
            interruptible: true,
            status: "pending".into(),
        })
        .collect()
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn is_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod derived_receipt_tests {
    use super::*;
    use serde_json::json;

    fn outcome(kind: &str, role: ResearchRole) -> RoleOutcome {
        RoleOutcome {
            call_id: "call-1".into(),
            job_id: "job-1".into(),
            role,
            principal: "npc-a".into(),
            request_digest: "sha256:req".into(),
            context_digest: "sha256:ctx".into(),
            output: crate::research_domain::RoleOutput {
                version: crate::research_domain::RESEARCH_PROTOCOL_VERSION.into(),
                job_id: "job-1".into(),
                kind: kind.into(),
                text: "text".into(),
                requested_listener_ids: Vec::new(),
            },
            response_digest: "sha256:resp".into(),
            output_digest: "sha256:out".into(),
            run_epoch: "0".into(),
            writer_generation: "0".into(),
        }
    }

    fn binding() -> crate::research_store::StoredCall {
        crate::research_store::StoredCall {
            job_id: "job-1".into(),
            role: "ActorIntent".into(),
            attempt_id: "attempt-1".into(),
            request_digest: "sha256:req".into(),
            request_bytes: Vec::new(),
            state: "response_stored".into(),
            provider_request_digest: None,
            provider_request_bytes: None,
            material_digest: None,
            response_digest: None,
            raw_body: None,
            content_digest: Some("sha256:content".into()),
            content_body: None,
        }
    }

    fn receipt(world_commit_permitted: Value, wire_schema: &str) -> Value {
        json!({
            "kind": "MODEL_DECISION_DERIVED",
            "call_id": "call-1",
            "job_id": "job-1",
            "request_digest": "sha256:req",
            "provider_request_digest": "sha256:preq",
            "provider_request_id": "pid",
            "original_content_sha": "sha256:content",
            "original_raw_body_sha": "sha256:raw",
            "normalized_sha": "sha256:out",
            "decoder_version": "research-model-decision-wire-v2/1",
            "wire_schema": wire_schema,
            "mapping_result": json!({}),
            "normalized_output": json!({}),
            "raw_content_unchanged": true,
            "world_effect_class": "NO_WORLD_EFFECT",
            "world_commit_permitted": world_commit_permitted,
        })
    }

    #[test]
    fn standard_wire_accepts_act_true_and_non_act_false() {
        for kind in ["act", "idle", "speak", "clarify"] {
            let expected = kind == "act";
            assert_eq!(
                derived_receipt_is_valid_for_outcome(
                    &receipt(Value::Bool(expected), "G1_MODEL_DECISION_V2"),
                    &outcome(kind, ResearchRole::ActorIntent),
                    &binding(),
                ),
                true,
                "kind={kind} with world_commit_permitted={expected}"
            );
        }
    }

    #[test]
    fn standard_wire_rejects_missing_null_and_non_boolean_flag() {
        let bad_flags = [
            Value::Null,
            Value::String("false".into()),
            Value::String("true".into()),
            json!(1),
            json!(0),
            json!([]),
            json!({}),
        ];
        for kind in ["act", "idle"] {
            for flag in &bad_flags {
                assert_eq!(
                    derived_receipt_is_valid_for_outcome(
                        &receipt(flag.clone(), "G1_MODEL_DECISION_V2"),
                        &outcome(kind, ResearchRole::ActorIntent),
                        &binding(),
                    ),
                    false,
                    "kind={kind} flag={flag}"
                );
            }
        }
        // Missing field entirely.
        let mut no_flag = receipt(Value::Bool(false), "G1_MODEL_DECISION_V2");
        no_flag
            .as_object_mut()
            .unwrap()
            .remove("world_commit_permitted");
        assert!(!derived_receipt_is_valid_for_outcome(
            &no_flag,
            &outcome("idle", ResearchRole::ActorIntent),
            &binding(),
        ));
    }

    #[test]
    fn standard_wire_rejects_flag_drifting_from_output_kind() {
        assert!(!derived_receipt_is_valid_for_outcome(
            &receipt(Value::Bool(false), "G1_MODEL_DECISION_V2"),
            &outcome("act", ResearchRole::ActorIntent),
            &binding(),
        ));
        assert!(!derived_receipt_is_valid_for_outcome(
            &receipt(Value::Bool(true), "G1_MODEL_DECISION_V2"),
            &outcome("idle", ResearchRole::ActorIntent),
            &binding(),
        ));
        assert!(!derived_receipt_is_valid_for_outcome(
            &receipt(Value::Bool(true), "G1_MODEL_DECISION_V2"),
            &outcome("speak", ResearchRole::ActorIntent),
            &binding(),
        ));
    }

    #[test]
    fn belief_wire_requires_mind_interpreter_mind_update_and_false() {
        assert!(derived_receipt_is_valid_for_outcome(
            &receipt(
                Value::Bool(false),
                crate::research_domain::G2_BELIEF_PROPOSAL_WIRE
            ),
            &outcome("mind_update", ResearchRole::MindInterpreter),
            &binding(),
        ));
        assert!(!derived_receipt_is_valid_for_outcome(
            &receipt(
                Value::Bool(false),
                crate::research_domain::G2_BELIEF_PROPOSAL_WIRE
            ),
            &outcome("act", ResearchRole::MindInterpreter),
            &binding(),
        ));
        assert!(!derived_receipt_is_valid_for_outcome(
            &receipt(
                Value::Bool(true),
                crate::research_domain::G2_BELIEF_PROPOSAL_WIRE
            ),
            &outcome("mind_update", ResearchRole::MindInterpreter),
            &binding(),
        ));
        assert!(!derived_receipt_is_valid_for_outcome(
            &receipt(
                Value::Bool(false),
                crate::research_domain::G2_BELIEF_PROPOSAL_WIRE
            ),
            &outcome("mind_update", ResearchRole::ActorIntent),
            &binding(),
        ));
    }

    #[test]
    fn identity_and_binding_tamper_is_rejected() {
        let base = receipt(Value::Bool(true), "G1_MODEL_DECISION_V2");
        let act = outcome("act", ResearchRole::ActorIntent);
        let mut tampered = base.clone();
        tampered["kind"] = json!("NOT_A_RECEIPT");
        assert!(!derived_receipt_is_valid_for_outcome(
            &tampered,
            &act,
            &binding()
        ));

        let mut tampered = base.clone();
        tampered["call_id"] = json!("call-OTHER");
        assert!(!derived_receipt_is_valid_for_outcome(
            &tampered,
            &act,
            &binding()
        ));

        let mut tampered = base.clone();
        tampered["job_id"] = json!("job-OTHER");
        assert!(!derived_receipt_is_valid_for_outcome(
            &tampered,
            &act,
            &binding()
        ));

        let mut tampered = base.clone();
        tampered["normalized_sha"] = json!("sha256:OTHER");
        assert!(!derived_receipt_is_valid_for_outcome(
            &tampered,
            &act,
            &binding()
        ));

        let mut tampered = base.clone();
        tampered["raw_content_unchanged"] = json!(false);
        assert!(!derived_receipt_is_valid_for_outcome(
            &tampered,
            &act,
            &binding()
        ));

        let mut tampered = base.clone();
        tampered["original_content_sha"] = json!("sha256:OTHER");
        assert!(!derived_receipt_is_valid_for_outcome(
            &tampered,
            &act,
            &binding()
        ));

        let mut tampered = base.clone();
        tampered["wire_schema"] = json!("UNKNOWN_SCHEMA");
        assert!(!derived_receipt_is_valid_for_outcome(
            &tampered,
            &act,
            &binding()
        ));
    }

    #[test]
    fn content_digest_mismatch_is_rejected() {
        let mut other = binding();
        other.content_digest = Some("sha256:OTHER".into());
        assert!(!derived_receipt_is_valid_for_outcome(
            &receipt(Value::Bool(true), "G1_MODEL_DECISION_V2"),
            &outcome("act", ResearchRole::ActorIntent),
            &other,
        ));
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::ResearchHost;
    use crate::product_world::ProductWorldFixture;
    use serde_json::json;
    use std::path::PathBuf;

    fn database_path(case: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "research-{case}-{}-{nonce}.sqlite",
            std::process::id()
        ))
    }

    #[test]
    fn invalid_session_does_not_publish_genesis_before_a_corrected_retry() {
        let path = database_path("invalid-session");
        let pack = ProductWorldFixture::new().unwrap().research_pack().clone();

        let invalid = ResearchHost::create(&path, pack.clone(), "branch", "");
        assert_eq!(invalid.err().map(|e| e.code()), Some("INVALID_SCHEMA"));
        let mut host = ResearchHost::create(&path, pack, "branch", "writer").unwrap();
        let accepted = host
            .commit_mock_measurement_record("first", json!({"observation":"rain"}), "10")
            .unwrap();
        let expected = host.projection();
        drop(host);

        let reopened = ResearchHost::open(&path, "reader").unwrap();
        assert_eq!(reopened.records().unwrap(), vec![accepted]);
        assert_eq!(reopened.replay_projection().unwrap(), expected);
        drop(reopened);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_initial_scheduler_does_not_publish_genesis_before_a_corrected_retry() {
        let path = database_path("duplicate-initial-actor");
        let pack = ProductWorldFixture::new().unwrap().research_pack().clone();
        let mut invalid_pack = pack.clone();
        invalid_pack.npc_ids[1] = invalid_pack.npc_ids[0].clone();

        let invalid = ResearchHost::create(&path, invalid_pack, "branch", "writer");
        assert_eq!(invalid.err().map(|e| e.code()), Some("INVALID_SCHEMA"));
        let host = ResearchHost::create(&path, pack, "branch", "writer").unwrap();
        assert_eq!(host.head().record_seq, "0");
        assert_eq!(host.replay_projection().unwrap(), host.projection());
        drop(host);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn repeated_create_preserves_history_and_writer() {
        let path = database_path("repeated-create");
        let pack = ProductWorldFixture::new().unwrap().research_pack().clone();
        let mut writer = ResearchHost::create(&path, pack.clone(), "original", "writer").unwrap();
        let first = writer
            .commit_mock_measurement_record(
                "first",
                json!({"completion_state":"done", "value":1}),
                "10",
            )
            .unwrap();
        let saved = std::fs::read(&path).unwrap();
        for (branch, session) in [("original", "writer"), ("other", "other-writer")] {
            let duplicate = ResearchHost::create(&path, pack.clone(), branch, session);
            assert_eq!(duplicate.err().map(|e| e.code()), Some("ALREADY_EXISTS"));
            assert_eq!(std::fs::read(&path).unwrap(), saved);
        }
        let second = writer
            .commit_mock_measurement_record(
                "second",
                json!({"completion_state":"done", "value":2}),
                "20",
            )
            .unwrap();
        let expected_records = vec![first, second];
        let expected_projection = writer.projection();
        assert_eq!(writer.records().unwrap(), expected_records);
        drop(writer);
        for session in ["reopened", "reopened-again"] {
            let reopened = ResearchHost::open(&path, session).unwrap();
            assert_eq!(reopened.head().branch_id, "original");
            assert_eq!(reopened.records().unwrap(), expected_records);
            assert_eq!(reopened.replay_projection().unwrap(), expected_projection);
            assert_eq!(reopened.projection(), expected_projection);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn mock_measurements_replay_from_their_origin_not_optional_payload_fields() {
        let path = database_path("mock-measurements");
        let pack = ProductWorldFixture::new().unwrap().research_pack().clone();
        let mut host = ResearchHost::create(&path, pack, "branch", "writer").unwrap();
        let initial = host.projection();
        let payloads = [
            json!({"observation":"rain","completion_state":"completed"}),
            json!({"observation":"snow","world_facts_after":{"weather":"snow"}}),
            json!({"observation":"queue","tasks":["annotation"],"scheduler":"annotation"}),
        ];
        for (index, payload) in payloads.iter().enumerate() {
            host.commit_mock_measurement_record(
                &format!("measurement-{index}"),
                payload.clone(),
                &(index + 1).to_string(),
            )
            .unwrap();
            assert_eq!(host.replay_projection().unwrap(), host.projection());
        }
        let expected = host.projection();
        assert_eq!(expected["measurement_records"], json!(payloads));
        assert_eq!(expected["accepted_actions"], json!(payloads));
        assert_eq!(expected["world_facts"], json!({"weather":"snow"}));
        assert_eq!(expected["tasks"], initial["tasks"]);
        assert_eq!(expected["scheduler"], initial["scheduler"]);
        let records = host.records().unwrap();
        drop(host);
        for session in ["first-reopen", "second-reopen"] {
            let reopened = ResearchHost::open(&path, session).unwrap();
            assert_eq!(reopened.records().unwrap(), records);
            assert_eq!(reopened.replay_projection().unwrap(), expected);
            assert_eq!(reopened.projection(), expected);
        }
        std::fs::remove_file(path).unwrap();
    }
}
