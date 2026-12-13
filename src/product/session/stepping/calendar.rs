//! Derive one grant from the current branch, never from a host tick count.
use super::ProductSession;
use crate::{Error, OpenProjection, Result};
use std::collections::BTreeMap;

const QUIET_MS: u64 = 30_000;

/// The existing reviewed custody constraint has a last inclusive instant.
/// Only the current holder gets a chance there. No private rule text, goals
/// or global deadline list appear in the actor or player frame.
fn deadlines(s: &ProductSession, state: &OpenProjection) -> Result<BTreeMap<String, u64>> {
    let mut due = BTreeMap::new();
    let pack = s.fixture.open_pack();
    if !pack.revision.starts_with("reviewed-v2-") {
        return Ok(due);
    }
    for rule in &pack.rules {
        if rule.access_scope != "private:product-seed" {
            continue;
        }
        let Some((item, through)) = rule
            .rule_ref
            .strip_prefix("custody-through:")
            .and_then(|v| v.split_once(':'))
        else {
            continue;
        };
        let time = crate::parse_counter(through)?;
        if time < state.sim_time_ms {
            continue;
        }
        for fact in state.current_facts.values().filter(|f| {
            !f.retired && f.predicate == "ownership_transferred" && f.subject_ref == item
        }) {
            let owner = &fact.object.value;
            let law = format!("reviewed:law:{}:effective-ms:", rule.text);
            let known = pack.rules.iter().any(|r| {
                r.rule_ref.starts_with(&law)
                    && (r.access_scope == "public" || r.access_scope == format!("private:{owner}"))
            });
            if known
                && state
                    .availability
                    .get(owner)
                    .is_some_and(|a| a.at_ms < time && a.not_before_ms <= time)
            {
                let entry = due.entry(owner.clone()).or_insert(time);
                *entry = (*entry).min(time);
            }
        }
    }
    Ok(due)
}

fn earliest<'a>(
    state: &OpenProjection,
    roster: impl IntoIterator<Item = &'a str>,
    deadlines: &BTreeMap<String, u64>,
) -> Option<(u64, u64, &'a str)> {
    roster
        .into_iter()
        .filter_map(|actor| {
            let Some(availability) = state.availability.get(actor) else {
                return Some((state.sim_time_ms, 0, actor));
            };
            let time = availability.next_time(deadlines.get(actor).copied())?;
            Some((time, availability.served, actor))
        })
        .min()
}

impl ProductSession {
    pub(super) fn next_opportunity(&mut self) -> Result<Option<String>> {
        if self.remaining_slots()? == 0 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        if self.host.has_unsettled_provider_send()? || self.host.has_pending_reconciliation()? {
            return Err(Error::new("OPEN_BLOCKED"));
        }
        let state = self.runtime.projection()?;
        let next = earliest(&state, self.fixture.npc_ids(), &deadlines(self, &state)?);
        let (to, actor) = match next {
            Some((time, _, id)) => (time, Some(id.to_owned())),
            None => (
                state
                    .sim_time_ms
                    .checked_add(QUIET_MS)
                    .ok_or_else(|| Error::new("OVERFLOW"))?,
                None,
            ),
        };
        if to > state.sim_time_ms && !self.pause_signal.requested() {
            self.runtime.advance_product_clock(&state, to)?;
        }
        Ok(actor)
    }
}

#[cfg(test)]
mod tests;
