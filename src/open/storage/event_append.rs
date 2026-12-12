//! Deterministic construction after producer-specific admission. Only append
//! publishes rows, and never accepts a caller-built event or projection pair.

use super::{OpenFaultPoint, apply_writer_event, check_fault, identifiers_for};
use crate::open_context::TrustedJobBinding;
use crate::open_domain::{OpenAcceptedChange, OpenAcceptedEvent, OpenProjection};
use crate::open_reducer::{event_digest, normalized_data, visibility_observers};
use crate::open_semantics::ValidatedOpenChanges;
use crate::open_wire::OpenChange;
use crate::{Error, Result};
use rusqlite::{Connection, Transaction, params};
use std::collections::BTreeMap;

pub(super) enum Origin<'a> {
    Ordinary {
        action_changes: &'a [OpenChange],
        elapsed_ms: u64,
    },
    Trusted,
}

pub(super) struct Admitted<'a> {
    pub(super) product_play: bool,
    pub(super) validated: &'a ValidatedOpenChanges,
    pub(super) binding: &'a TrustedJobBinding,
    pub(super) command_digest: &'a str,
    pub(super) origin: Origin<'a>,
}

pub(super) fn next_seq(current: &OpenProjection) -> Result<u64> {
    current
        .seq
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))
}

pub(super) fn preview(
    conn: &Connection,
    current: &OpenProjection,
    validated: &ValidatedOpenChanges,
    binding: &TrustedJobBinding,
    command_digest: &str,
    product_play: bool,
) -> Result<OpenProjection> {
    // Only first-write v1 proof reads retained history. A later preview can
    // start at an in-memory prefix which has never been published.
    let snapshot = current
        .bound_fact_subjects
        .is_none()
        .then(|| conn.unchecked_transaction())
        .transpose()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let (_, after) = build(
        snapshot.as_deref().unwrap_or(conn),
        current,
        Admitted {
            product_play,
            validated,
            binding,
            command_digest,
            origin: Origin::Trusted,
        },
    )?;
    if let Some(snapshot) = snapshot {
        snapshot.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(after)
}

fn build(
    conn: &Connection,
    current: &OpenProjection,
    admitted: Admitted<'_>,
) -> Result<(OpenAcceptedEvent, OpenProjection)> {
    let Admitted {
        product_play,
        validated,
        binding,
        command_digest,
        origin,
    } = admitted;
    let (origin_kind, action_changes, elapsed_ms) = match origin {
        Origin::Ordinary {
            action_changes,
            elapsed_ms,
        } => ("open_text", action_changes, elapsed_ms),
        Origin::Trusted => ("open_text_trusted", &[][..], 0),
    };
    let seq = next_seq(current)?;
    let sim_time_ms = current
        .sim_time_ms
        .checked_add(elapsed_ms)
        .ok_or_else(|| Error::new("OVERFLOW"))?;

    // Local identifiers resolve only within this ordered proposal. The event
    // retains the last ID of each kind, each operation retains its own IDs.
    let mut refs = BTreeMap::new();
    let mut event_resolved_refs = BTreeMap::new();
    let mut normalized = Vec::new();
    for change in validated.changes().iter().chain(action_changes) {
        let mut stored_refs = identifiers_for(change, seq);
        refs.extend(stored_refs.clone());
        let (op, data) = normalized_data(change, seq, change.op_key(), &refs)?;
        // Keep $bindings for the next operation, never in the accepted log.
        stored_refs.retain(|key, _| !key.starts_with('$'));
        for key in stored_refs.keys() {
            refs.remove(key);
        }
        event_resolved_refs.extend(stored_refs.clone());
        normalized.push(OpenAcceptedChange {
            op_key: change.op_key().into(),
            op,
            data,
            resolved_refs: stored_refs,
        });
    }
    let mut event = OpenAcceptedEvent {
        schema_version: crate::open_wire::OPEN_SCHEMA_VERSION.into(),
        event_id: format!("open-event-{seq}"),
        world_id: current.world_id.clone(),
        branch_id: current.branch_id.clone(),
        seq,
        sim_time_ms,
        origin_kind: origin_kind.into(),
        actor_ref_or_none: binding.actor_id_or_none.clone(),
        parent_refs: if current.seq == 0 && current.head_digest == "genesis" {
            Vec::new()
        } else {
            vec![current.head_digest.clone()]
        },
        job_ref: binding.job_id.clone(),
        attempt_ref: binding.attempt_id.clone(),
        origin_command_digest: command_digest.into(),
        pack_digest: binding.world_pack_digest.clone(),
        semantic_verdict_ref: format!("verdict-{}", binding.attempt_id),
        source_refs: validated.source_refs().to_vec(),
        reducer_version: if product_play
            && normalized
                .iter()
                .any(|c| c.op == "fact_assert" && c.data["predicate"] == "ownership_transferred")
        {
            crate::open_domain::TRANSFER_REDUCER
        } else {
            current.reducer_for_append(&normalized)
        }
        .into(),
        normalized_changes: normalized,
        resolved_refs: event_resolved_refs,
        visibility_receipts: Vec::new(),
        visibility_receipt_observers: BTreeMap::new(),
        expected_pre_state_digest: current.semantic_digest()?,
        post_state_digest: String::new(),
        previous_event_digest: current.head_digest.clone(),
        event_digest: String::new(),
    };
    let observers = visibility_observers(&event)?;
    event.visibility_receipts = observers
        .iter()
        .enumerate()
        .map(|(index, _)| format!("receipt-{}-{}", event.event_id, index))
        .collect();
    event.visibility_receipt_observers = event
        .visibility_receipts
        .iter()
        .cloned()
        .zip(observers)
        .collect();
    let mut after = current.clone();
    apply_writer_event(conn, &mut after, &event)?;
    event.post_state_digest = after.semantic_digest()?;
    event.event_digest = event_digest(&event)?;
    after.head_digest = event.event_digest.clone();
    Ok((event, after))
}

/// No nested commit: audit, job cleanup and any research or settlement
/// records remain in the calling writer's transaction and rollback domain.
pub(super) fn append(
    tx: &Transaction<'_>,
    current: &OpenProjection,
    admitted: Admitted<'_>,
    fault: Option<OpenFaultPoint>,
) -> Result<OpenAcceptedEvent> {
    let (event, after) = build(tx, current, admitted)?;
    let event_json = serde_json::to_string(&event).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    tx.execute(
        "INSERT INTO open_v1_events (seq,event_id,event_digest,previous_event_digest,json) VALUES (?1,?2,?3,?4,?5)",
        params![event.seq.to_string(), event.event_id, event.event_digest, event.previous_event_digest, event_json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    check_fault(fault, OpenFaultPoint::AfterEvent)?;
    let projection_json =
        serde_json::to_string(&after).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    tx.execute(
        "UPDATE open_v1_projections SET json=?1,state_digest=?2 WHERE id=0",
        params![projection_json, event.post_state_digest],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    check_fault(fault, OpenFaultPoint::AfterProjection)?;
    for visibility_id in &event.visibility_receipts {
        let receipt_json = serde_json::to_string(
            after
                .knowledge_receipts
                .get(visibility_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
        )
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO open_v1_visibility (id,event_id,json) VALUES (?1,?2,?3)",
            params![visibility_id, event.event_id, receipt_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    check_fault(fault, OpenFaultPoint::AfterReceipt)?;
    let outbox_json = serde_json::to_string(
        &serde_json::json!({"event_id": event.event_id, "status": "accepted"}),
    )
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    tx.execute(
        "INSERT INTO open_v1_outbox (id,event_id,json) VALUES (?1,?2,?3)",
        params![event.event_id, event.event_id, outbox_json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    check_fault(fault, OpenFaultPoint::AfterOutbox)?;
    Ok(event)
}
