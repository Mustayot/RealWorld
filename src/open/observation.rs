//! Authorized observation seams for the open projection.

use crate::open_domain::OpenProjection;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub const OPEN_OBSERVATION_SCHEMA_VERSION: &str = "r1.open-observation/1.0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedObservation {
    pub schema_version: String,
    pub observation_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub observer_id: String,
    pub permitted_payload: String,
    pub source_receipt_refs: Vec<String>,
    pub source_event_refs: Vec<String>,
    pub response_required: bool,
}

impl AuthorizedObservation {
    /// Build observations only from receipts whose observer is the requested witness.
    /// The open projection is not mutated and private receipt payloads are never joined in.
    pub fn from_projection(projection: &OpenProjection, observer_id: &str) -> Result<Vec<Self>> {
        if observer_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let mut observations = Vec::new();
        for receipt in projection
            .knowledge_receipts
            .values()
            .filter(|receipt| receipt.observer_id == observer_id)
        {
            let payload = if receipt.permitted_payload.is_empty() {
                let fallback = serde_json::json!({
                    "receipt_id": receipt.receipt_id,
                    "source_event_ref": receipt.source_event_ref,
                    "source_refs": receipt.source_refs,
                    "claims": [],
                });
                crate::canonical_json(&fallback)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .map_err(|_| Error::new("INVALID_SCHEMA"))?
            } else {
                receipt.permitted_payload.clone()
            };
            observations.push(Self {
                schema_version: OPEN_OBSERVATION_SCHEMA_VERSION.into(),
                observation_id: format!("open-observation-{}", receipt.receipt_id),
                world_id: projection.world_id.clone(),
                branch_id: projection.branch_id.clone(),
                observer_id: observer_id.into(),
                permitted_payload: payload,
                source_receipt_refs: vec![receipt.receipt_id.clone()],
                source_event_refs: vec![receipt.source_event_ref.clone()],
                response_required: false,
            });
        }
        Ok(observations)
    }
}
