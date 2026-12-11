//! Host-authored branch material and the sealed citation set for product proposals.
use super::{OpenProposal, OpenRole, OpenRuntime, OpenSubmission};
use crate::research_context::ResearchContextEnvelope;
use crate::{AuthContext, Error, Result};
use std::collections::BTreeSet;

impl OpenRuntime {
    /// Publish an explicitly authored branch treatment, never a model decision.
    /// The caller owns the offline session writer. Only pristine fork history
    /// admits setup: an identical interrupted command may resume its own job.
    pub(crate) fn enact_local_rule(
        &mut self,
        scope: &str,
        source: &str,
        text: &str,
    ) -> Result<OpenSubmission> {
        if self.branch_origin()?.is_none()
            || source != format!("entity:location:{scope}")
            || !self.pack.rules.iter().any(|r| {
                r.rule_ref == source && r.access_scope == "public" && r.formal_constraint.is_none()
            })
            || text.trim().is_empty()
            || text.len() > 4096
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let anchor = self.initial_projection();
        let command = serde_json::to_string(&serde_json::json!({
            "kind":"host_local_rule", "world": self.pack.world_id, "branch": self.branch_id,
            "checkpoint_head":anchor.head_digest, "scope":scope, "source":source, "text":text
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let digest = crate::research_domain::digest_bytes(command.as_bytes());
        let id = format!("host-local-rule:{digest}");
        let raw = serde_json::to_vec(&serde_json::json!({
            "schema_version": crate::open_wire::OPEN_SCHEMA_VERSION, "job_ref": id,
            "candidate_id": id, "candidate_kind":"semantic_outcome", "disposition":"propose",
            "reasoning_summary":"Host-authored public branch material", "evidence_refs":[source], "unknowns":[],
            "changes":[{"op":"local_rule_enact","op_key":digest,"source_refs":[source],"scope_ref":scope,"text":text}]
        })).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let proposal_digest = OpenProposal::parse(&raw)?.digest()?;
        if self.projection()?.seq != anchor.seq {
            if self
                .store
                .lookup_idempotent(&id, &proposal_digest)?
                .is_some()
            {
                return self.accept_candidate_from(
                    &id,
                    &raw,
                    super::CandidateOrigin::OfflineBranchSetup,
                );
            }
            return Err(Error::new("PRODUCT_JOB_CONFLICT"));
        }
        if !self.check_provider_pending_jobs(&id)? {
            self.submit_owned_text(
                AuthContext::Administrator,
                &command,
                OpenRole::WorldProposer,
                None,
                id.clone(),
                Some(&id),
            )?;
        }
        self.accept_candidate_from(&id, &raw, super::CandidateOrigin::OfflineBranchSetup)
    }

    /// Intersect the exact sent source manifest with the current authority.
    /// Receipt identity proves what one actor heard/saw, not that the content
    /// was true. Private retrieval never turns into a public pack rule.
    pub(super) fn product_proposal_citations(
        &self,
        context: &ResearchContextEnvelope,
    ) -> Result<Vec<String>> {
        let state = self.projection()?;
        let pack_refs: BTreeSet<_> = self
            .pack
            .authorized_source_refs(Some(&context.principal))
            .into_iter()
            .collect();
        let mut result = BTreeSet::new();
        for source in &context.visible_sources {
            match source.kind.as_str() {
                "pack_rule" if pack_refs.contains(&source.local_id) => {
                    result.insert(source.local_id.clone());
                }
                "scoped_retrieval" | "scoped_fork_retrieval" => {
                    let refs = source.payload["source_receipt_refs"]
                        .as_array()
                        .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
                    let [id] = refs.as_slice() else {
                        return Err(Error::new("UNAUTHORIZED_SOURCE"));
                    };
                    let id = id
                        .as_str()
                        .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
                    let receipt = state
                        .knowledge_receipts
                        .get(id)
                        .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
                    if receipt.observer_id != context.principal
                        || source.payload["owner"] != context.principal
                        || source.payload["source_event_id"] != receipt.source_event_ref
                        || source.payload["permitted_payload"]
                            != crate::wire::parse_json_persisted(
                                receipt.permitted_payload.as_bytes(),
                            )?
                        || pack_refs.contains(id)
                    {
                        return Err(Error::new("UNAUTHORIZED_SOURCE"));
                    }
                    result.insert(id.into());
                }
                "persisted_open_projection" => {
                    if let Some(facts) = source.payload["world_facts"].as_array() {
                        for item in facts
                            .iter()
                            .filter(|row| row["kind"] == "effective_local_rules")
                        {
                            let rows = item["facts"]
                                .as_array()
                                .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
                            for row in rows {
                                let rule: crate::open_domain::LocalRule =
                                    serde_json::from_value(row.clone())
                                        .map_err(|_| Error::new("UNAUTHORIZED_SOURCE"))?;
                                if state.local_rules.get(&rule.scope_ref) != Some(&rule)
                                    || !state.local_rule_applies_to(&rule, &context.principal)
                                    || pack_refs.contains(&rule.rule_id)
                                {
                                    return Err(Error::new("UNAUTHORIZED_SOURCE"));
                                }
                                result.insert(rule.rule_id);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(result.into_iter().collect())
    }
}
