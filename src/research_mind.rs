//! Deterministic subjective mind state with per-owner layer versions.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MIND_LAYERS: [&str; 9] = [
    "identity",
    "memory",
    "interpretation",
    "belief",
    "relationship",
    "affect",
    "goal",
    "strategy",
    "personality",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindItem {
    pub item_id: String,
    pub layer: String,
    pub owner: String,
    pub text: String,
    pub version: u64,
    pub receipt_refs: Vec<String>,
    pub mind_parent_refs: Vec<String>,
    pub supersedes: Option<String>,
    pub certainty: String,
    pub active: bool,
}

impl MindItem {
    pub fn new(item_id: &str, layer: &str, owner: &str, text: &str) -> Self {
        Self {
            item_id: item_id.into(),
            layer: layer.into(),
            owner: owner.into(),
            text: text.into(),
            version: 1,
            receipt_refs: Vec::new(),
            mind_parent_refs: Vec::new(),
            supersedes: None,
            certainty: "unknown".into(),
            active: true,
        }
    }
    pub fn with_receipt(mut self, receipt: &str) -> Self {
        self.receipt_refs.push(receipt.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindDelta {
    pub owner: String,
    pub expected_versions: BTreeMap<String, u64>,
    pub items: Vec<MindItem>,
    pub no_change_reason: Option<String>,
}

impl MindDelta {
    pub fn new(owner: &str) -> Self {
        Self {
            owner: owner.into(),
            expected_versions: BTreeMap::new(),
            items: Vec::new(),
            no_change_reason: None,
        }
    }
    pub fn expect_version(mut self, layer: &str, version: u64) -> Self {
        self.expected_versions.insert(layer.into(), version);
        self
    }
    pub fn add_item(mut self, item: MindItem) -> Self {
        self.items.push(item);
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindState {
    pub owner: String,
    pub versions: BTreeMap<String, u64>,
    pub items: BTreeMap<String, MindItem>,
    pub personality_candidates: BTreeSet<String>,
}

impl MindState {
    pub fn new(owner: &str) -> Self {
        Self {
            owner: owner.into(),
            versions: MIND_LAYERS
                .into_iter()
                .map(|layer| (layer.into(), 0))
                .collect(),
            items: BTreeMap::new(),
            personality_candidates: BTreeSet::new(),
        }
    }
    pub fn version(&self, layer: &str) -> u64 {
        self.versions.get(layer).copied().unwrap_or(0)
    }
    pub fn items_for(&self, owner: &str) -> Vec<&MindItem> {
        self.items
            .values()
            .filter(|item| item.owner == owner && item.active)
            .collect()
    }
    pub fn insert(&mut self, item: MindItem) -> Result<()> {
        let delta = MindDelta::new(&self.owner)
            .expect_version(&item.layer, self.version(&item.layer))
            .add_item(item);
        self.apply(delta)
    }
    pub fn apply(&mut self, delta: MindDelta) -> Result<()> {
        if delta.owner != self.owner {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        for item in &delta.items {
            if item.owner != self.owner
                || !MIND_LAYERS.contains(&item.layer.as_str())
                || item.text.len() > 4096
                || item.item_id.is_empty()
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            if item.layer != "identity"
                && item.receipt_refs.is_empty()
                && delta.no_change_reason.is_none()
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            let expected = delta
                .expected_versions
                .get(&item.layer)
                .copied()
                .unwrap_or_else(|| self.version(&item.layer));
            if expected != self.version(&item.layer) {
                return Err(Error::new("STALE_VERSION"));
            }
        }
        for item in delta.items {
            let layer_version = self
                .version(&item.layer)
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            self.versions.insert(item.layer.clone(), layer_version);
            if item.layer == "personality" {
                self.personality_candidates.insert(item.item_id.clone());
            }
            self.items.insert(
                item.item_id.clone(),
                MindItem {
                    version: layer_version,
                    ..item
                },
            );
        }
        Ok(())
    }
}
