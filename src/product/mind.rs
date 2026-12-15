//! Trusted product-host adapter for one receipt-backed NPC mind interpretation.

pub(crate) mod continuity;

use crate::canonical_json;
use crate::product_wire::build_ordered_product_messages;
use crate::research_context::ResearchSource;
use crate::wire::{parse_json_persisted, parse_json_strict};
use crate::{
    AcceptedOpenEventRef, AuthContext, Error, ModelRequest, OpenAcceptedEvent, OpenProjection,
    OpenRuntime, OpenSubmissionStatus, PendingCall, ProviderCommitTicket, ResearchCommitRequest,
    ResearchHost, ResearchMindUpdate, ResearchRole, Result, RoleOutcome, RoleOutput,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const PRODUCT_MIND_UPDATE_SCHEMA: &str = "realworld-demo.mind-update/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductMindOrigin {
    SeedNotLive,
    Replay,
    /// Provider outcome validated by ResearchHost. Transport provenance must
    /// be established separately by the product's send/capture ledger.
    ProviderOutcome,
}

impl ProductMindOrigin {
    pub fn label(self) -> &'static str {
        match self {
            Self::SeedNotLive => "SEED/NOT_LIVE",
            Self::Replay => "REPLAY",
            Self::ProviderOutcome => "PROVIDER_OUTCOME",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductMindReceiptRef {
    pub receipt_id: String,
    pub event_id: String,
}

/// Build the product's MindInterpreter request from the same receipt-bound
/// research envelope used by ActorIntent.  The host still owns identity,
/// source scope, versions, and the eventual commit; this function only adds
/// the product mind contract and the actor-private progress view.
pub fn mind_interpreter_request_with_contract(
    pending: &PendingCall,
    model: &str,
    actor_state: &Value,
    receipt_refs: &[String],
) -> Result<ModelRequest> {
    mind_request(pending, model, actor_state, receipt_refs, false)
}

pub(crate) fn mind_request(
    pending: &PendingCall,
    model: &str,
    actor_state: &Value,
    receipt_refs: &[String],
    receipted_changes: bool,
) -> Result<ModelRequest> {
    if pending.role != ResearchRole::MindInterpreter
        || pending.principal.is_empty()
        || receipt_refs.is_empty()
    {
        return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
    }
    let base = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::MindInterpreter,
        model,
        &pending.request_bytes,
    )?;
    let mut body = parse_json_persisted(&base.body)?;
    let base_messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let user_content = base_messages
        .iter()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    let mut envelope = parse_json_persisted(user_content.as_bytes())?;
    let context = envelope
        .get_mut("context")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    context.insert("product_actor_state".into(), actor_state.clone());
    context.insert(
        "product_mind_task".into(),
        json!({
            "schema": PRODUCT_MIND_UPDATE_SCHEMA,
            "actor_id": pending.principal,
            "before_version": actor_state["mind_state_version"].clone(),
            "source_receipt_refs": receipt_refs,
            "instruction": "Interpret the actor's latest authorized experience. Preserve known facts, update only what the receipts support, and make the next goal and strategy actionable. Do not repeat an already completed action unless new evidence changes its meaning. Return exactly one JSON object with the product mind-update schema."
        }),
    );
    let contract = if receipted_changes {
        if actor_state["personal_context"]["schema"] != "personal-context/1" {
            return Err(Error::new("PROVIDER_AUTHORITY_MISMATCH"));
        }
        context["product_mind_task"]["schema"] = json!(continuity::delta::SCHEMA);
        context["product_mind_task"]["instruction"] = json!(
            "Interpret this actor's authorized experience as receipted changes, not a snapshot."
        );
        continuity::delta::contract()
    } else if actor_state["personal_context"]["schema"] == "personal-context/1" {
        context["product_mind_task"]["instruction"] = json!(
            "Interpret this actor's authorized experience, including inaction. Return the flat snapshot with reflection/1. No fields wrapper. Copy unchanged values. For each supported changed facet, cite distinct IDs from this task in reflection.basis and in source_receipt_refs."
        );
        continuity::contract()
    } else {
        product_mind_contract()
    };
    let (messages, prompt_cache_key) = build_ordered_product_messages(
        &envelope,
        model,
        ResearchRole::MindInterpreter,
        &contract,
        Some(actor_state),
    )?;
    body.as_object_mut()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?
        .insert("messages".into(), Value::Array(messages));
    body.as_object_mut()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?
        .insert("prompt_cache_key".into(), Value::String(prompt_cache_key));
    ModelRequest::new(
        &base.request_id,
        &pending.job_id,
        ResearchRole::MindInterpreter,
        model,
        canonical_json(&body)?,
    )
}

/// Select exactly the schema used for the captured request. There is no
/// fallback between formats after a protocol rejection.
pub(crate) fn normalize_product_mind(
    content: &[u8],
    job_id: &str,
    actor: &str,
    receipt_refs: &[String],
    state: &Value,
    receipted_changes: bool,
) -> Result<RoleOutput> {
    if receipted_changes {
        continuity::delta::normalize(content, job_id, actor, receipt_refs, state)
    } else {
        normalize_mind_update_content(content, job_id, actor, receipt_refs)
            .and_then(|output| continuity::check_update(output, state))
    }
}

/// Normalize a provider's structured mind interpretation into the existing
/// RoleOutput seam.  Receipt ownership is checked here before the durable
/// ProductMindMaterial commit, so a model cannot smuggle foreign evidence or
/// private state into a later NPC decision.
pub fn normalize_mind_update_content(
    content: &[u8],
    job_id: &str,
    actor_id: &str,
    allowed_receipt_refs: &[String],
) -> Result<RoleOutput> {
    let value = parse_json_strict(content).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    // A few providers return the exact object under a single `fields`
    // envelope despite the contract.  This is a deliberately narrow format
    // repair: no field is invented, the wrapper must be the only root key,
    // and the normal schema/source checks below still run unchanged.
    let value = if value
        .as_object()
        .is_some_and(|object| object.len() == 1 && object.contains_key("fields"))
    {
        value
            .get("fields")
            .filter(|value| value.is_object())
            .cloned()
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
    } else {
        value
    };
    let object = value
        .as_object()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
    if object.get("schema").and_then(Value::as_str) != Some(PRODUCT_MIND_UPDATE_SCHEMA)
        || object.get("actor_id").and_then(Value::as_str) != Some(actor_id)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    for key in ["interpretation", "current_goal", "strategy", "personality"] {
        if object
            .get(key)
            .and_then(Value::as_str)
            .is_none_or(|text| text.is_empty() || text.len() > 4096)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    let refs = object
        .get("source_receipt_refs")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    if refs.is_empty() || refs.len() > 32 {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let allowed: BTreeSet<&str> = allowed_receipt_refs.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    for reference in refs {
        let reference = reference
            .as_str()
            .filter(|reference| !reference.is_empty())
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if !allowed.contains(reference) || !seen.insert(reference) {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
    }
    for key in [
        "completed_items",
        "unresolved_questions",
        "beliefs",
        "relationships",
    ] {
        if !valid_mind_list(&value[key]) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    let canonical = canonical_json(&value)?;
    let output = RoleOutput {
        version: crate::research_domain::RESEARCH_PROTOCOL_VERSION.into(),
        job_id: job_id.into(),
        kind: "mind_update".into(),
        text: String::from_utf8(canonical).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    output.validate(ResearchRole::MindInterpreter, job_id)?;
    Ok(output)
}

fn valid_mind_list(value: &Value) -> bool {
    value.as_array().is_some_and(|values| {
        values.len() <= 32
            && values.iter().all(|v| {
                v.as_str()
                    .is_some_and(|text| !text.is_empty() && text.len() <= 1024)
            })
    })
}

fn product_mind_contract() -> String {
    json!({
        "type": "RealWorldProductMindUpdate",
        "schema": PRODUCT_MIND_UPDATE_SCHEMA,
        "instruction": "Return exactly one JSON object and no markdown or prose.",
        "fields": {
            "schema": PRODUCT_MIND_UPDATE_SCHEMA,
            "actor_id": "the principal in the research envelope",
            "interpretation": "what the authorized experience means",
            "beliefs": "array of concise sourced beliefs",
            "relationships": "array of concise relationship changes",
            "current_goal": "the actor's next actionable goal",
            "completed_items": "array of completed milestones, never invent them",
            "unresolved_questions": "array of questions still open",
            "strategy": "the next decision strategy",
            "personality": "the durable personality tendency affected by this experience",
            "source_receipt_refs": "one or more receipt IDs visible in the actor context"
        },
        "exact_json_example": {
            "schema": PRODUCT_MIND_UPDATE_SCHEMA,
            "actor_id": "actor-id-from-context",
            "interpretation": "The accepted experience changes what this actor believes.",
            "beliefs": ["A concise belief backed by the supplied receipt."],
            "relationships": ["The relationship with another visible actor is now more trusting."],
            "current_goal": "Take the next concrete step supported by the accepted event.",
            "completed_items": ["Only a milestone that the authority actually accepted."],
            "unresolved_questions": ["A question that remains unanswered."],
            "strategy": "Use the new evidence and do not repeat completed work.",
            "personality": "A durable tendency expressed after this experience.",
            "source_receipt_refs": ["receipt-id-from-context"]
        },
        "rules": [
            "Use only the actor's visible sources and product_actor_state.",
            "Do not include another actor's private state.",
            "A rejected action is an experience, not a completed milestone.",
            "Keep arrays short and strings concrete.",
            "Do not repeat an already completed question or investigation without new evidence.",
            "Do not omit any field and do not wrap the object; if a wrapper is returned, only a single fields object is accepted by a narrow host repair."
        ]
    })
    .to_string()
}

/// Private actor material sealed to an Open head, writer epoch and mind version.
pub struct ProductMindMaterial {
    actor_id: String,
    origin: ProductMindOrigin,
    world_id: String,
    branch_id: String,
    pack_digest: String,
    epoch: u64,
    head_seq: u64,
    head_digest: String,
    projection_digest: String,
    before: Option<Value>,
    before_version: u64,
    refs: Vec<ProductMindReceiptRef>,
    sources: Vec<ResearchSource>,
    digest: String,
}

impl ProductMindMaterial {
    /// Supply exact receipt/event pairs from the NPC's authorized observations.
    /// Current-branch events and receipt-backed common-history observations
    /// qualify.  Fork-inherited references are accepted only with the
    /// OpenRuntime branch-origin proof; no receipt is reinterpreted locally.
    pub fn from_receipts(
        runtime: &OpenRuntime,
        auth: &AuthContext,
        origin: ProductMindOrigin,
        refs: &[ProductMindReceiptRef],
    ) -> Result<Self> {
        let actor_id = npc_id(auth)?;
        if refs.is_empty() || refs.len() > 32 {
            return Err(Error::from_code("INVALID_REFERENCE"));
        }
        let mut seen = BTreeSet::new();
        if refs.iter().any(|reference| {
            reference.receipt_id.is_empty()
                || reference.event_id.is_empty()
                || !seen.insert(&reference.receipt_id)
        }) {
            return Err(Error::from_code("INVALID_REFERENCE"));
        }

        let projection = runtime.projection()?;
        let projection_digest = projection.semantic_digest()?;
        let events = runtime.events()?;
        let events_by_id: BTreeMap<_, _> =
            events.iter().map(|e| (e.event_id.as_str(), e)).collect();
        let initial_projection = runtime.initial_projection();
        let fork_origin = runtime.branch_origin()?;
        let mut sources = Vec::with_capacity(refs.len());
        for reference in refs {
            let receipt = projection
                .knowledge_receipts
                .get(&reference.receipt_id)
                .filter(|receipt| {
                    receipt.observer_id == actor_id
                        && receipt.source_event_ref == reference.event_id
                })
                .ok_or_else(|| Error::from_code("UNAUTHORIZED_SOURCE"))?;
            let (source_kind, _source_event_digest, source_payload) = if let Some(event) =
                events_by_id
                    .get(reference.event_id.as_str())
                    .filter(|event| {
                        is_branch_event(&projection, event)
                            && event
                                .visibility_receipt_observers
                                .get(&reference.receipt_id)
                                == Some(&receipt.observer_id)
                    }) {
                (
                    "scoped_retrieval",
                    event.event_digest.clone(),
                    json!({
                        "schema": "g2.scoped.retrieval/1",
                        "owner": actor_id,
                        "source_receipt_refs": [receipt.receipt_id],
                        "source_event_id": event.event_id,
                        "source_event_digest": event.event_digest,
                        "permitted_payload": crate::parse_json_strict(receipt.permitted_payload.as_bytes())
                            .map_err(|_| Error::from_code("OPEN_BLOCKED"))?,
                        "credibility": {
                            "kind": "trusted_visibility_receipt",
                            "observer_id": actor_id,
                            "source_event_ref": receipt.source_event_ref,
                            "exact_text_claim": true,
                        },
                        "open_head": open_head(&projection, &projection_digest),
                    }),
                )
            } else {
                let Some(_origin) = fork_origin.as_ref() else {
                    return Err(Error::from_code("OPEN_BLOCKED"));
                };
                let Some(anchor_receipt) = initial_projection
                    .knowledge_receipts
                    .get(&reference.receipt_id)
                else {
                    return Err(Error::from_code("UNAUTHORIZED_SOURCE"));
                };
                if anchor_receipt != receipt {
                    return Err(Error::from_code("UNAUTHORIZED_SOURCE"));
                }
                let source_event_digest = format!("fork-origin:{}", reference.event_id);
                (
                    "scoped_fork_retrieval",
                    source_event_digest.clone(),
                    json!({
                        "schema": "g2.scoped.fork-retrieval/1",
                        "owner": actor_id,
                        "source_receipt_refs": [receipt.receipt_id],
                        "source_event_id": reference.event_id,
                        "source_event_digest": source_event_digest,
                        "permitted_payload": crate::parse_json_strict(receipt.permitted_payload.as_bytes())
                            .map_err(|_| Error::from_code("OPEN_BLOCKED"))?,
                        "fork_origin": fork_origin.clone().ok_or_else(|| Error::from_code("UNAUTHORIZED_SOURCE"))?,
                        "credibility": {
                            "kind": "trusted_fork_visibility_receipt",
                            "observer_id": actor_id,
                            "source_event_ref": receipt.source_event_ref,
                            "exact_text_claim": true,
                        },
                        "open_head": open_head(&projection, &projection_digest),
                    }),
                )
            };
            sources.push(ResearchSource::new_private(
                &projection.world_id,
                &projection.branch_id,
                &format!("open-scoped:{actor_id}:retrieval:{}", receipt.receipt_id),
                source_kind,
                actor_id,
                source_payload,
            )?);
        }
        let before = runtime.mind_state(actor_id)?;
        let before_version = mind_version(before.as_ref())?;
        let epoch = runtime.run_epoch();
        let digest = digest(&crate::canonical_json(&json!({
            "schema": "realworld-demo.mind-material/1",
            "origin": origin.label(),
            "actor_id": actor_id,
            "run_epoch": epoch,
            "open_head": open_head(&projection, &projection_digest),
            "before_version": before_version,
            "sources": sources,
        }))?);
        Ok(Self {
            actor_id: actor_id.into(),
            origin,
            world_id: projection.world_id,
            branch_id: projection.branch_id,
            pack_digest: projection.pack_digest,
            epoch,
            head_seq: projection.seq,
            head_digest: projection.head_digest,
            projection_digest,
            before,
            before_version,
            refs: refs.to_vec(),
            sources,
            digest,
        })
    }

    pub fn validate(&self, runtime: &OpenRuntime) -> Result<()> {
        let projection = self.check_runtime(runtime)?;
        if !self.at_original_head(&projection)? {
            return Err(Error::from_code("STALE_MIND_MATERIAL"));
        }
        if runtime.mind_state(&self.actor_id)? != self.before {
            return Err(Error::from_code("STALE_MIND_VERSION"));
        }
        Ok(())
    }

    pub fn origin(&self) -> ProductMindOrigin {
        self.origin
    }

    pub fn prepare(
        self,
        runtime: &OpenRuntime,
        host: &mut ResearchHost,
        job_id: &str,
    ) -> Result<PreparedProductMind> {
        if self.origin == ProductMindOrigin::Replay {
            return Err(Error::from_code("OPEN_BLOCKED"));
        }
        self.validate(runtime)?;
        let head = host.head();
        if head.world_id != self.world_id
            || head.branch_id != self.branch_id
            || head.pack_digest != self.pack_digest
        {
            return Err(Error::from_code("PROVIDER_AUTHORITY_MISMATCH"));
        }
        let pending = runtime.prepare_research_call_for_actor_with_material_and_scoped_sources(
            host,
            ResearchRole::MindInterpreter,
            job_id,
            &self.actor_id,
            // The live approval is for the same world-pack material already
            // authorized for ActorIntent.  Keep `self.digest` as the sealed
            // receipt-material identity, but bind the provider permit to the
            // approved pack digest so MindInterpreter does not create a new
            // authorization class.
            &self.pack_digest,
            &self.sources,
        )?;
        Ok(PreparedProductMind {
            material: self,
            pending,
        })
    }

    fn check_runtime(&self, runtime: &OpenRuntime) -> Result<OpenProjection> {
        let projection = runtime.projection()?;
        if projection.world_id != self.world_id
            || projection.branch_id != self.branch_id
            || projection.pack_digest != self.pack_digest
        {
            return Err(Error::from_code("UNAUTHORIZED_SOURCE"));
        }
        if runtime.run_epoch() != self.epoch {
            return Err(Error::from_code("STALE_MIND_MATERIAL"));
        }
        if runtime.pending_mind_intent_count()? != 0 {
            return Err(Error::from_code("OPEN_BLOCKED"));
        }
        Ok(projection)
    }

    fn at_original_head(&self, projection: &OpenProjection) -> Result<bool> {
        Ok(projection.seq == self.head_seq
            && projection.head_digest == self.head_digest
            && projection.semantic_digest()? == self.projection_digest)
    }
}

pub struct PreparedProductMind {
    material: ProductMindMaterial,
    pending: PendingCall,
}

impl PreparedProductMind {
    /// Actor-private request. Pass through the existing product provider path.
    pub fn pending(&self) -> &PendingCall {
        &self.pending
    }

    /// Pass the ResearchHost-accepted outcome and its durable provider ticket.
    /// `mind_update` text is bounded actor state. The product must keep raw
    /// responses and any separate reasoning in the host evidence path.
    pub fn commit(
        &self,
        runtime: &mut OpenRuntime,
        host: &mut ResearchHost,
        ticket: &ProviderCommitTicket,
        outcome: &RoleOutcome,
    ) -> Result<ProductMindCommit> {
        let material = &self.material;
        let pending = &self.pending;
        if outcome.role != ResearchRole::MindInterpreter
            || outcome.principal != material.actor_id
            || outcome.call_id != pending.call_id
            || outcome.job_id != pending.job_id
            || outcome.request_digest != pending.request_digest
            || outcome.context_digest != pending.context_digest
            || outcome.run_epoch != pending.run_epoch
            || outcome.writer_generation != pending.writer_generation
            || ticket.material_digest != material.pack_digest
        {
            return Err(Error::from_code("PROVIDER_AUTHORITY_MISMATCH"));
        }
        host.verify_provider_commit_ticket(ticket, outcome)?;

        if outcome.output.kind == "idle" {
            material.validate(runtime)?;
            host.finalize_provider_commit(ticket, outcome.clone())?;
            return Ok(self.report(material.before.clone(), None, ProductMindAuthority::Idle));
        }
        if outcome.output.kind != "mind_update" || outcome.output.text.trim().is_empty() {
            return Err(Error::from_code("UNSUPPORTED_ROLE_OUTPUT"));
        }

        let projection = material.check_runtime(runtime)?;
        let before_version = material.before_version.to_string();
        let after_version = material
            .before_version
            .checked_add(1)
            .ok_or_else(|| Error::from_code("OVERFLOW"))?
            .to_string();
        let receipt_refs: Vec<_> = material.refs.iter().map(|r| r.receipt_id.clone()).collect();
        let record_id = format!(
            "product-mind:{}:{}:{}",
            material.origin.label(),
            material.digest,
            digest(ticket.operation_id.as_bytes()),
        );
        let content_digest = digest(outcome.output.text.as_bytes());
        let matches_update = |state: &Value| {
            state["record_id"] == record_id
                && state["actor_id"] == material.actor_id
                && state["before_version"] == before_version
                && state["after_version"] == after_version
                && state["content_digest"] == content_digest
                && state["source_receipt_refs"] == json!(receipt_refs)
        };
        let current = runtime.mind_state(&material.actor_id)?;
        if material.at_original_head(&projection)? {
            if current != material.before {
                return Err(Error::from_code("STALE_MIND_VERSION"));
            }
        } else if material.head_seq.checked_add(1) != Some(projection.seq)
            || !current.as_ref().is_some_and(|state| {
                matches_update(state) && state["source_event_digest"] == projection.head_digest
            })
        {
            // A retry is allowed only for the same already-applied update at the head.
            return Err(Error::from_code("STALE_MIND_MATERIAL"));
        }

        let submission = runtime.commit_provider_mind_outcome(
            host,
            ticket,
            outcome,
            ResearchCommitRequest {
                record_id: record_id.clone(),
                scheduler_key: record_id.clone(),
                actor_id: material.actor_id.clone(),
                mind_update: Some(ResearchMindUpdate {
                    actor_id: material.actor_id.clone(),
                    before_version: before_version.clone(),
                    after_version: after_version.clone(),
                    content: outcome.output.text.clone(),
                    receipt_refs: receipt_refs.clone(),
                }),
            },
        )?;
        let authority = match submission.status {
            OpenSubmissionStatus::Accepted => ProductMindAuthority::Accepted,
            OpenSubmissionStatus::IdempotentReplay => ProductMindAuthority::IdempotentReplay,
            _ => return Err(Error::from_code("OPEN_BLOCKED")),
        };
        let event = submission
            .event
            .ok_or_else(|| Error::from_code("OPEN_BLOCKED"))?;
        let after = runtime
            .mind_state(&material.actor_id)?
            .filter(|state| {
                matches_update(state)
                    && state["source_event_id"] == event.event_id
                    && state["source_event_digest"] == event.event_digest
            })
            .ok_or_else(|| Error::from_code("OPEN_BLOCKED"))?;
        Ok(self.report(Some(after), Some(event), authority))
    }

    fn report(
        &self,
        after: Option<Value>,
        event: Option<AcceptedOpenEventRef>,
        authority: ProductMindAuthority,
    ) -> ProductMindCommit {
        ProductMindCommit {
            actor_id: self.material.actor_id.clone(),
            origin: self.material.origin,
            before: self.material.before.clone(),
            after,
            receipt_refs: self.material.refs.clone(),
            event,
            authority,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductMindAuthority {
    Accepted,
    IdempotentReplay,
    Idle,
}

/// Host evidence. Player rendering must use OpenRuntime::read_player.
pub struct ProductMindCommit {
    pub actor_id: String,
    pub origin: ProductMindOrigin,
    pub receipt_refs: Vec<ProductMindReceiptRef>,
    pub event: Option<AcceptedOpenEventRef>,
    pub authority: ProductMindAuthority,
    before: Option<Value>,
    after: Option<Value>,
}

impl ProductMindCommit {
    /// Actor-private persisted state, excluding raw model response artifacts.
    pub fn states(&self, auth: &AuthContext) -> Result<(Option<&Value>, Option<&Value>)> {
        if npc_id(auth)? != self.actor_id {
            return Err(Error::from_code("UNAUTHORIZED_SOURCE"));
        }
        Ok((self.before.as_ref(), self.after.as_ref()))
    }
}

/// Build the current actor's canonical mind source for the next ActorIntent.
/// Pass it through OpenRuntime's scoped-source guard when preparing that call.
pub fn actor_mind_source(
    runtime: &OpenRuntime,
    auth: &AuthContext,
) -> Result<Option<ResearchSource>> {
    let actor_id = npc_id(auth)?;
    if runtime.pending_mind_intent_count()? != 0 {
        return Err(Error::from_code("OPEN_BLOCKED"));
    }
    let Some(state) = runtime.mind_state(actor_id)? else {
        return Ok(None);
    };
    let projection = runtime.projection()?;
    let events = runtime.events()?;
    let refs = state["source_receipt_refs"]
        .as_array()
        .filter(|refs| !refs.is_empty())
        .ok_or_else(|| Error::from_code("OPEN_BLOCKED"))?;
    if state["actor_id"] != actor_id
        || state["world_id"] != projection.world_id
        || state["branch_id"] != projection.branch_id
        || !events.iter().any(|event| {
            is_branch_event(&projection, event)
                && state["source_event_id"] == event.event_id
                && state["source_event_digest"] == event.event_digest
        })
    {
        return Err(Error::from_code("OPEN_BLOCKED"));
    }
    for reference in refs {
        let receipt = reference
            .as_str()
            .and_then(|id| projection.knowledge_receipts.get(id))
            .filter(|receipt| receipt.observer_id == actor_id)
            .ok_or_else(|| Error::from_code("UNAUTHORIZED_SOURCE"))?;
        if let Some(event) = events
            .iter()
            .find(|event| event.event_id == receipt.source_event_ref)
        {
            if !is_branch_event(&projection, event)
                || event.visibility_receipt_observers.get(&receipt.receipt_id)
                    != Some(&receipt.observer_id)
            {
                return Err(Error::from_code("OPEN_BLOCKED"));
            }
        } else {
            runtime.verified_fork_receipt(&projection, receipt)?;
        }
    }
    let version = mind_version(Some(&state))?;
    let content = state["content"]
        .as_str()
        .filter(|content| !content.trim().is_empty())
        .ok_or_else(|| Error::from_code("CORRUPT_STATE"))?;
    if state["content_digest"] != digest(content.as_bytes()) {
        return Err(Error::from_code("CORRUPT_STATE"));
    }
    ResearchSource::new_private(
        &projection.world_id,
        &projection.branch_id,
        &format!("open-scoped:{actor_id}:mind:{version}"),
        "scoped_memory",
        actor_id,
        json!({
            "schema": "g2.scoped.mind/1",
            "owner": actor_id,
            "layer": "memory",
            "mind_state": content,
            "source_receipt_refs": refs,
            "source_event_id": state["source_event_id"],
            "source_event_digest": state["source_event_digest"],
            "content_digest": state["content_digest"],
            "open_head": open_head(&projection, &projection.semantic_digest()?),
        }),
    )
    .map(Some)
}

fn npc_id(auth: &AuthContext) -> Result<&str> {
    match auth {
        AuthContext::Npc(actor_id) if !actor_id.is_empty() && actor_id != "player" => Ok(actor_id),
        _ => Err(Error::from_code("UNAUTHORIZED_SOURCE")),
    }
}

fn is_branch_event(projection: &OpenProjection, event: &OpenAcceptedEvent) -> bool {
    event.world_id == projection.world_id
        && event.branch_id == projection.branch_id
        && event.seq <= projection.seq
        && !event.event_digest.is_empty()
}

fn open_head(projection: &OpenProjection, projection_digest: &str) -> Value {
    json!({
        "seq": projection.seq,
        "head_digest": projection.head_digest,
        "projection_digest": projection_digest,
    })
}

fn mind_version(state: Option<&Value>) -> Result<u64> {
    match state {
        None => Ok(0),
        Some(state) => state["after_version"]
            .as_str()
            .and_then(|version| version.parse().ok())
            .ok_or_else(|| Error::from_code("CORRUPT_STATE")),
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}
