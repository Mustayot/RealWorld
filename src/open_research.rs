//! The narrow, trusted-host bridge from an accepted OpenRuntime event to
//! research evidence.  It is deliberately data-only; callers cannot submit
//! SQL or bypass the OpenRuntime validator.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchMindUpdate {
    pub actor_id: String,
    pub before_version: String,
    pub after_version: String,
    pub content: String,
    pub receipt_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchCommitRequest {
    pub record_id: String,
    pub scheduler_key: String,
    pub actor_id: String,
    pub mind_update: Option<ResearchMindUpdate>,
}

impl ResearchCommitRequest {
    pub(crate) fn validate(&self, binding: &crate::TrustedJobBinding) -> Result<()> {
        if self.record_id.is_empty()
            || self.scheduler_key.is_empty()
            || self.actor_id.is_empty()
            || binding.actor_id_or_none.as_deref() != Some(self.actor_id.as_str())
            || self
                .mind_update
                .as_ref()
                .is_some_and(|mind| mind.actor_id != self.actor_id)
            || self
                .mind_update
                .as_ref()
                .is_some_and(|mind| mind.content.is_empty() || mind.content.len() > 20_000)
            || self.mind_update.as_ref().is_some_and(|mind| {
                mind.before_version.parse::<u64>().is_err()
                    || mind.after_version.parse::<u64>().is_err()
                    || mind.receipt_refs.len() > 32
            })
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        Ok(())
    }
}
