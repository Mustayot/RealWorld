//! Replayable time for ordinary NPC decisions. This is not a dispatch queue:
//! a notice never authorizes a call, identifies a goal or claims a result.
use super::domain::{OPPORTUNITY_REDUCER, OpenAcceptedEvent, OpenProjection};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub(crate) const TURN: &str = "product_opportunity";
pub(crate) const IDLE: &str = "product_idle";
pub(crate) const MOVE: &str = "product_move";
pub(crate) const YIELD: &str = "product_yield";
pub(crate) const CLOCK: &str = "product_clock";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Availability {
    pub(crate) served: u64,
    pub(crate) at_ms: u64,
    // None means stand down until a notice or an independent deadline.
    pub(crate) due_ms: Option<u64>,
    pub(crate) notice_ms: Option<u64>,
    pub(crate) not_before_ms: u64,
}

impl Availability {
    pub(crate) fn next_time(&self, deadline: Option<u64>) -> Option<u64> {
        [self.due_ms, self.notice_ms, deadline]
            .into_iter()
            .flatten()
            .min()
            .map(|time| time.max(self.not_before_ms))
    }
}

fn add(now: u64, delay: u64) -> Result<u64> {
    now.checked_add(delay).ok_or_else(|| Error::new("OVERFLOW"))
}

pub(crate) fn reduce(state: &mut OpenProjection, event: &OpenAcceptedEvent) -> Result<()> {
    let now = state.sim_time_ms;
    let kind = event.origin_kind.as_str();
    let actor = event.actor_ref_or_none.as_deref();
    if event.reducer_version != OPPORTUNITY_REDUCER {
        if !state.availability.is_empty() || matches!(kind, TURN | MOVE | YIELD | IDLE | CLOCK) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        return Ok(());
    }
    let bad = || Error::new("CORRUPT_STATE");
    if state.availability.is_empty() && !matches!(kind, TURN | MOVE | YIELD | IDLE) {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    if event.sim_time_ms < now {
        return Err(bad());
    }
    match kind {
        CLOCK => {
            if event.sim_time_ms == now
                || state
                    .availability
                    .values()
                    .filter_map(|a| a.next_time(None))
                    .any(|t| t < event.sim_time_ms)
                || actor.is_some()
                || !event.normalized_changes.is_empty()
                || !event.source_refs.is_empty()
                || !event.job_ref.starts_with("product-clock:")
            {
                return Err(bad());
            }
        }
        TURN | MOVE | YIELD | IDLE => {
            let actor = actor.filter(|id| *id != "player").ok_or_else(bad)?;
            if event.sim_time_ms != now {
                return Err(bad());
            }
            if kind == YIELD
                && (!event.normalized_changes.is_empty()
                    || !event.source_refs.is_empty()
                    || !event.job_ref.starts_with("product-clock:"))
            {
                return Err(bad());
            }
            let mut wait = 0;
            let mut travel = 0;
            for change in &event.normalized_changes {
                if change.op == "action_wait" {
                    wait = add(wait, change.data["duration_ms"].as_u64().ok_or_else(bad)?)?;
                } else if kind == MOVE
                    && change.op == "fact_assert"
                    && change.data["predicate"] == "position_changed"
                    && change.data["subject_ref"] == actor
                    && change.data["qualifiers"]["action_step"].is_string()
                {
                    travel = add(travel, 60_000)?;
                }
            }
            if kind == MOVE && (travel != 60_000 || wait != 0) {
                return Err(bad());
            }
            if kind == IDLE && (wait != 30_000 || event.normalized_changes.len() != 1) {
                return Err(bad());
            }
            // A normal effect commits now. A typed move also occupies its
            // actor. WAIT can be interrupted. Bound zero-time chatter.
            let repeated = state
                .availability
                .get(actor)
                .is_some_and(|a| a.at_ms == now);
            let not_before_ms = add(now, travel.max(u64::from(repeated)))?;
            let due_ms = if matches!(kind, IDLE | YIELD) {
                None
            } else {
                let delay = add(wait, travel)?;
                Some(add(now, if delay == 0 { 1_000 } else { delay })?)
            };
            state.availability.insert(
                actor.to_owned(),
                Availability {
                    served: event.seq,
                    at_ms: now,
                    due_ms,
                    notice_ms: None,
                    not_before_ms,
                },
            );
        }
        "open_text" | "open_text_trusted" => {}
        _ => return Err(bad()),
    }
    // Only a receipt issued to someone else can interrupt that person's plan.
    // This includes witnessed local speech, direct messages and deliveries,
    // not another actor's private thought, idle, or unseen movement.
    for other in event.visibility_receipt_observers.values() {
        if Some(other.as_str()) != actor
            && let Some(item) = state.availability.get_mut(other)
        {
            item.notice_ms.get_or_insert(event.sim_time_ms);
        }
    }
    Ok(())
}
