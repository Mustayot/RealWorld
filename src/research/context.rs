//! Snapshot-bound, role-filtered research context construction.

use crate::open_domain::OpenProjection;
use crate::research_domain::{CONTEXT_PROTOCOL_VERSION, ResearchHead, ResearchRole};
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchSource {
    pub qualified_id: String,
    pub kind: String,
    pub world_id: String,
    pub branch_origin: String,
    pub local_id: String,
    pub version: String,
    pub value_digest: String,
    pub read_scope: String,
    pub content_scope: String,
    pub payload: Value,
}

impl ResearchSource {
    pub fn new_public(
        world_id: &str,
        branch_id: &str,
        local_id: &str,
        kind: &str,
        payload: Value,
    ) -> Result<Self> {
        Self::new(
            world_id, branch_id, local_id, kind, "public", "public", payload,
        )
    }

    pub fn new_private(
        world_id: &str,
        branch_id: &str,
        local_id: &str,
        kind: &str,
        owner: &str,
        payload: Value,
    ) -> Result<Self> {
        Self::new(
            world_id,
            branch_id,
            local_id,
            kind,
            &format!("actor:{owner}"),
            &format!("actor:{owner}"),
            payload,
        )
    }

    pub fn new(
        world_id: &str,
        branch_id: &str,
        local_id: &str,
        kind: &str,
        read_scope: &str,
        content_scope: &str,
        payload: Value,
    ) -> Result<Self> {
        if world_id.is_empty() || branch_id.is_empty() || local_id.is_empty() || kind.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let value_digest = digest_value(&payload)?;
        Ok(Self {
            qualified_id: format!("{world_id}/{branch_id}/{local_id}"),
            kind: kind.into(),
            world_id: world_id.into(),
            branch_origin: branch_id.into(),
            local_id: local_id.into(),
            version: "1".into(),
            value_digest,
            read_scope: read_scope.into(),
            content_scope: content_scope.into(),
            payload,
        })
    }

    pub fn visible_to(&self, principal: &str) -> bool {
        scope_allows(&self.read_scope, principal) && scope_allows(&self.content_scope, principal)
    }

    fn verify_integrity(&self) -> Result<()> {
        if self.world_id.is_empty()
            || self.branch_origin.is_empty()
            || self.local_id.is_empty()
            || self.kind.is_empty()
            || self.version.is_empty()
            || !valid_scope(&self.read_scope)
            || !valid_scope(&self.content_scope)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.value_digest != digest_value(&self.payload)? {
            return Err(Error::new("CORRUPT_STATE"));
        }
        Ok(())
    }
}

/// A public source whose provenance is bound to one persisted Open projection.
/// The wrapper prevents callers from passing a fresh-looking public source to
/// ResearchHost without first proving the source came from the current head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthoritativePublicSource {
    source: ResearchSource,
    world_id: String,
    branch_id: String,
    event_head_seq: String,
    event_head_digest: String,
    projection_digest: String,
}

impl AuthoritativePublicSource {
    pub fn from_persisted_projection(
        source: ResearchSource,
        world_id: &str,
        branch_id: &str,
        event_head_seq: &str,
        event_head_digest: &str,
        projection_digest: &str,
    ) -> Result<Self> {
        if source.read_scope != "public"
            || source.content_scope != "public"
            || world_id.is_empty()
            || branch_id.is_empty()
            || event_head_seq.parse::<u64>().is_err()
            || event_head_digest.is_empty()
            || projection_digest.is_empty()
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        Ok(Self {
            source,
            world_id: world_id.into(),
            branch_id: branch_id.into(),
            event_head_seq: event_head_seq.into(),
            event_head_digest: event_head_digest.into(),
            projection_digest: projection_digest.into(),
        })
    }

    pub fn source(&self) -> &ResearchSource {
        &self.source
    }

    pub fn provenance(&self) -> Value {
        serde_json::json!({
            "world_id": self.world_id,
            "branch_id": self.branch_id,
            "event_head_seq": self.event_head_seq,
            "event_head_digest": self.event_head_digest,
            "projection_digest": self.projection_digest,
        })
    }

    pub fn matches_world_branch(&self, world_id: &str, branch_id: &str) -> bool {
        self.world_id == world_id
            && self.branch_id == branch_id
            && self.source.world_id == world_id
            && self.source.branch_origin == branch_id
    }

    pub fn matches_projection(&self, projection: &OpenProjection) -> Result<bool> {
        let projection_digest = projection.semantic_digest()?;
        Ok(
            self.matches_world_branch(&projection.world_id, &projection.branch_id)
                && self.event_head_seq == projection.seq.to_string()
                && self.event_head_digest == projection.head_digest
                && self.projection_digest == projection_digest,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchContextEnvelope {
    pub version: String,
    pub request_id: String,
    pub role: ResearchRole,
    pub principal: String,
    pub head: ResearchHead,
    pub visible_sources: Vec<ResearchSource>,
    pub context_digest: String,
    pub final_input: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResearchSourceIndex {
    entries: BTreeMap<String, ResearchSource>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResearchValidationCapability {
    role: ResearchRole,
    principal: String,
    job_id: String,
    head: ResearchHead,
    context_digest: String,
    source_index: ResearchSourceIndex,
    digest: String,
}

impl ResearchSourceIndex {
    fn from_context(context: &ResearchContextEnvelope) -> Result<Self> {
        let mut entries = BTreeMap::new();
        for source in &context.visible_sources {
            if entries
                .insert(source.qualified_id.clone(), source.clone())
                .is_some()
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        Ok(Self { entries })
    }

    fn verify_context(&self, context: &ResearchContextEnvelope) -> Result<()> {
        if self.entries.len() != context.visible_sources.len()
            || context
                .visible_sources
                .iter()
                .any(|source| self.entries.get(&source.qualified_id) != Some(source))
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        Ok(())
    }
}

impl ResearchValidationCapability {
    pub(crate) fn issue(job_id: &str, context: &ResearchContextEnvelope) -> Result<Self> {
        context.verify()?;
        let source_index = ResearchSourceIndex::from_context(context)?;
        let binding = serde_json::json!({
            "role": context.role,
            "principal": context.principal,
            "job_id": job_id,
            "head": context.head,
            "context_digest": context.context_digest,
            "sources": source_index
                .entries
                .values()
                .map(|source| {
                    serde_json::json!({
                        "qualified_id": source.qualified_id,
                        "version": source.version,
                        "value_digest": source.value_digest,
                    })
                })
                .collect::<Vec<_>>(),
        });
        let digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(canonical_json(&binding)?))
        );
        Ok(Self {
            role: context.role,
            principal: context.principal.clone(),
            job_id: job_id.into(),
            head: context.head.clone(),
            context_digest: context.context_digest.clone(),
            source_index,
            digest,
        })
    }

    pub(crate) fn verify(
        &self,
        job_id: &str,
        context: &ResearchContextEnvelope,
        current_head: &ResearchHead,
        role: ResearchRole,
        principal: &str,
    ) -> Result<()> {
        if self.job_id != job_id
            || self.role != role
            || self.principal != principal
            || self.head != *current_head
            || self.context_digest != context.context_digest
        {
            return Err(Error::new("STALE_HEAD"));
        }
        context.verify()?;
        self.source_index.verify_context(context)?;
        let rebuilt = Self::issue(job_id, context)?;
        if rebuilt.digest != self.digest {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        Ok(())
    }
}

pub struct ResearchContextBuilder {
    request_id: String,
    role: ResearchRole,
    principal: String,
    head: ResearchHead,
    head_bound: bool,
    sources: Vec<ResearchSource>,
    source_limit: usize,
}

impl ResearchContextBuilder {
    pub fn new(request_id: &str, role: ResearchRole, principal: &str) -> Self {
        Self {
            request_id: request_id.into(),
            role,
            principal: principal.into(),
            head: ResearchHead {
                world_id: "world".into(),
                branch_id: "branch".into(),
                record_seq: "0".into(),
                record_digest: "sha256:genesis".into(),
                world_seq: "0".into(),
                world_digest: "sha256:world".into(),
                run_epoch: "1".into(),
                writer_generation: "1".into(),
                pack_digest: "sha256:pack".into(),
                projection_digest: "sha256:projection".into(),
            },
            head_bound: false,
            sources: Vec::new(),
            source_limit: 64,
        }
    }

    pub fn with_head(mut self, head: ResearchHead) -> Self {
        self.head = head;
        self.head_bound = true;
        self
    }
    pub fn add_source(mut self, source: ResearchSource) -> Self {
        self.sources.push(source);
        self
    }

    /// Increase the bounded source budget only for callers that own a longer
    /// running product context. The default remains the compact research
    /// context bound used by fixture and study paths.
    pub fn with_source_limit(mut self, source_limit: usize) -> Self {
        self.source_limit = source_limit;
        self
    }

    pub fn build(self) -> Result<ResearchContextEnvelope> {
        if self.request_id.is_empty() || self.principal.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let actor_bound_role = matches!(
            self.role,
            ResearchRole::ActorIntent | ResearchRole::NpcSpeech | ResearchRole::MindInterpreter
        );
        let fixed_principal = match self.role {
            ResearchRole::WorldProposer | ResearchRole::SemanticAdjudicator => Some("author"),
            ResearchRole::PlayerNarrator => Some("player"),
            ResearchRole::NarrationVerifier => Some("verifier"),
            _ => None,
        };
        let product_player_action =
            self.role == ResearchRole::ActorIntent && self.principal == "player";
        if (actor_bound_role
            && matches!(self.principal.as_str(), "author" | "player" | "verifier")
            && !product_player_action)
            || fixed_principal.is_some_and(|expected| self.principal != expected)
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        for source in &self.sources {
            source.verify_integrity()?;
            if self.head_bound
                && (source.world_id != self.head.world_id
                    || source.branch_origin != self.head.branch_id
                    || source.qualified_id
                        != format!(
                            "{}/{}/{}",
                            source.world_id, source.branch_origin, source.local_id
                        )
                    || source.version != "1")
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        let mut visible: Vec<_> = self
            .sources
            .into_iter()
            .filter(|source| source.visible_to(&self.principal))
            .collect();
        visible.sort_by(|a, b| a.qualified_id.cmp(&b.qualified_id));
        // WP4A's trusted mock world pack carries the entity/owner registry,
        // source registry, and the domain affordance registry in one sealed
        // context.  Keep the bounded context contract while allowing the
        // domain affordances to remain visible instead of silently dropping
        // them or weakening the actor's verification context.
        if visible.len() > self.source_limit {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let context_value = serde_json::json!({"version": CONTEXT_PROTOCOL_VERSION, "request_id": self.request_id, "role": self.role, "principal": self.principal, "head": self.head, "visible_sources": visible});
        let context_bytes = canonical_json(&context_value)?;
        let context_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&context_bytes))
        );
        Ok(ResearchContextEnvelope {
            version: CONTEXT_PROTOCOL_VERSION.into(),
            request_id: context_value["request_id"]
                .as_str()
                .unwrap_or_default()
                .into(),
            role: self.role,
            principal: context_value["principal"]
                .as_str()
                .unwrap_or_default()
                .into(),
            head: serde_json::from_value(context_value["head"].clone())
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            visible_sources: serde_json::from_value(context_value["visible_sources"].clone())
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            context_digest,
            final_input: context_bytes,
        })
    }
}

impl ResearchContextEnvelope {
    pub fn verify(&self) -> Result<()> {
        if self.version != CONTEXT_PROTOCOL_VERSION
            || self.request_id.is_empty()
            || self.principal.is_empty()
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        for source in &self.visible_sources {
            source.verify_integrity()?;
            if source.world_id != self.head.world_id
                || source.branch_origin != self.head.branch_id
                || source.qualified_id
                    != format!(
                        "{}/{}/{}",
                        source.world_id, source.branch_origin, source.local_id
                    )
                || source.version != "1"
                || !source.visible_to(&self.principal)
            {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
        }
        let context_value = serde_json::json!({
            "version": self.version,
            "request_id": self.request_id,
            "role": self.role,
            "principal": self.principal,
            "head": self.head,
            "visible_sources": self.visible_sources,
        });
        let bytes = canonical_json(&context_value)?;
        if bytes != self.final_input
            || format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes)))
                != self.context_digest
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        Ok(())
    }
}

fn digest_value(value: &Value) -> Result<String> {
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(canonical_json(value)?))
    ))
}

fn valid_scope(scope: &str) -> bool {
    scope == "public"
        || (!scope.is_empty()
            && scope.split(',').all(|item| {
                item.strip_prefix("actor:")
                    .is_some_and(|owner| !owner.is_empty() && !owner.contains(','))
            }))
}

fn scope_allows(scope: &str, principal: &str) -> bool {
    scope == "public"
        || scope
            .split(',')
            .any(|item| item == format!("actor:{principal}"))
}
