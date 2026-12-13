//! Versioned, digest-bound world material for open semantic jobs.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldRule {
    pub rule_ref: String,
    pub text: String,
    pub access_scope: String,
    #[serde(default)]
    pub formal_constraint: Option<String>,
}

impl WorldRule {
    pub fn public(rule_ref: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            rule_ref: rule_ref.into(),
            text: text.into(),
            access_scope: "public".into(),
            formal_constraint: None,
        }
    }

    pub fn private(rule_ref: impl Into<String>, text: impl Into<String>) -> Self {
        let rule_ref = rule_ref.into();
        let access_scope = rule_ref
            .strip_prefix("private:")
            .map(|owner| format!("private:{owner}"))
            .unwrap_or_else(|| "private".into());
        Self {
            rule_ref,
            text: text.into(),
            access_scope,
            formal_constraint: None,
        }
    }

    pub fn formal_reject(rule_ref: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            rule_ref: rule_ref.into(),
            text: text.into(),
            access_scope: "public".into(),
            formal_constraint: Some("reject".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldPackSnapshot {
    pub pack_id: String,
    pub world_id: String,
    pub revision: String,
    pub digest: String,
    pub rules: Vec<WorldRule>,
}

impl WorldPackSnapshot {
    // The indexed and role-bound loaders emit the same private annotation.
    // Its presence alone never grants a person knowledge of the deadline.
    pub(crate) fn reviewed_custody_window<'a>(
        &self,
        rule: &'a WorldRule,
    ) -> Option<(&'a str, &'a str)> {
        if !(self.revision.starts_with("reviewed-v2-") || self.revision.starts_with("reviewed-v3-"))
            || rule.access_scope != "private:product-seed"
        {
            return None;
        }
        rule.rule_ref
            .strip_prefix("custody-through:")?
            .split_once(':')
    }

    pub fn new(
        world_id: impl Into<String>,
        revision: impl Into<String>,
        rules: Vec<WorldRule>,
    ) -> Result<Self> {
        let world_id = world_id.into();
        let revision = revision.into();
        if world_id.is_empty() || revision.is_empty() || rules.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let mut pack = Self {
            pack_id: format!("pack-{world_id}-{revision}"),
            world_id,
            revision,
            digest: String::new(),
            rules,
        };
        pack.digest = pack.compute_digest()?;
        Ok(pack)
    }

    fn compute_digest(&self) -> Result<String> {
        let mut value = serde_json::to_value(self).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        value
            .as_object_mut()
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
            .remove("digest");
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&value)?))
        ))
    }

    pub fn verify(&self) -> Result<()> {
        if self.digest != self.compute_digest()? {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if self.rules.iter().any(|rule| {
            rule.rule_ref.is_empty()
                || rule.text.is_empty()
                || (rule.access_scope != "public"
                    && rule
                        .access_scope
                        .strip_prefix("private:")
                        .is_none_or(str::is_empty))
        }) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }

    pub fn authorized_source_refs(&self, actor_id: Option<&str>) -> Vec<String> {
        self.rules
            .iter()
            .filter(|rule| {
                rule.access_scope == "public"
                    || rule
                        .access_scope
                        .strip_prefix("private:")
                        .is_some_and(|owner| Some(owner) == actor_id)
            })
            .map(|rule| rule.rule_ref.clone())
            .collect()
    }
}

pub trait WorldPackReader {
    fn load_verified(&self, world_id: &str, pack_digest: &str) -> Result<WorldPackSnapshot>;
}

#[derive(Debug, Clone, Default)]
pub struct InMemoryWorldPackReader {
    packs: BTreeMap<(String, String), WorldPackSnapshot>,
}

impl InMemoryWorldPackReader {
    pub fn from_snapshots<I>(snapshots: I) -> Self
    where
        I: IntoIterator<Item = WorldPackSnapshot>,
    {
        let packs = snapshots
            .into_iter()
            .map(|pack| ((pack.world_id.clone(), pack.digest.clone()), pack))
            .collect();
        Self { packs }
    }
}

impl WorldPackReader for InMemoryWorldPackReader {
    fn load_verified(&self, world_id: &str, pack_digest: &str) -> Result<WorldPackSnapshot> {
        let pack = self
            .packs
            .get(&(world_id.to_string(), pack_digest.to_string()))
            .cloned()
            .ok_or_else(|| Error::new("MISSING_RESOURCE"))?;
        pack.verify()?;
        Ok(pack)
    }
}
