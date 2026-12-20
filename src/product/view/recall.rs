//! Rank only observations already joined to this actor and branch. These
//! are retrieval hints, never labels for a promise, belief or correction.
use super::{ProductAuthorizedView, ProductReceiptRef};
use crate::{OpenEntity, OpenProjection};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn linked<'a>(
    view: &'a ProductAuthorizedView,
    rows: &'a [(ProductReceiptRef, Value)],
    listeners: &[String],
    mind: &Value,
    partner_position_seq: Option<u64>,
) -> Vec<&'a String> {
    let messages = &view.received_messages;
    let mut result = Vec::new();
    let just_passed = view
        .recent_actions
        .last()
        .filter(|a| a["kind"] == "TRANSFER")
        .and_then(|a| a["result"]["item_id"].as_str());
    if let Some(last) = view.recent_action_receipts.last() {
        result.push(&last.receipt_id);
    }
    if let Some(d) = view
        .deliveries
        .iter()
        .rev()
        .find(|d| just_passed == Some(d.item_id.as_str()))
    {
        result.push(&d.receipt.receipt_id);
    }
    let limit = result.len() + 4;
    let mut include = |id: &'a String| {
        if result.len() < limit && !result.contains(&id) {
            result.push(id);
        }
    };

    // The previous interpretation can point back to a small group of
    // sources for unfinished business. Intersect both its explicit citations
    // and the host manifest with current, authorized speech. Never search
    // by summary text or let a copied receipt ID grant visibility.
    if let Some(content) = mind["content"].as_str()
        && let Ok(state) = crate::wire::parse_json_persisted(content.as_bytes())
        && state["actor_id"] == view.actor_id
        && state["unresolved_questions"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        && let Some(cited) = state["source_receipt_refs"].as_array()
        && cited.len() <= 4
        && let Some(allowed) = mind["source_receipt_refs"].as_array()
    {
        let accepted =
            |id: &String| cited.iter().any(|r| r == id) && allowed.iter().any(|r| r == id);
        for msg in messages {
            let id = &msg.receipt.receipt_id;
            if accepted(id) {
                include(id);
            }
        }
        // Keep received speech ahead of any own statement. Do not recover
        // older actions from the ledger or infer a commitment from the words.
        for receipt in &view.recent_action_receipts {
            if accepted(&receipt.receipt_id)
                && view.recent_actions.iter().any(|action| {
                    action["kind"] == "COMMUNICATE" && action["event_id"] == receipt.event_id
                })
            {
                include(&receipt.receipt_id);
            }
        }
    }

    // Keep one returning encounter in focus through short exchanges,
    // even when someone else speaks before this actor can respond.
    // Count only this observer's messages, not elapsed time or global turns.
    const ENCOUNTER: usize = 8;
    let returning = messages
        .iter()
        .enumerate()
        .rev()
        .take(ENCOUNTER)
        .find(|(i, msg)| {
            listeners.contains(&msg.speaker_id)
                && messages[..*i]
                    .iter()
                    .rev()
                    .position(|earlier| earlier.speaker_id == msg.speaker_id)
                    .is_some_and(|gap| gap >= ENCOUNTER)
        });
    if let Some((start, speaker)) = returning {
        for id in prior_speech(&messages[..start], &speaker.speaker_id) {
            include(id);
        }
    }

    // A received item is an encounter anchor while held and on the actor's
    // own subsequent handoff. Use distances in the actor's local observations,
    // never global sequence gaps. Keep both sides without inferring who gave
    // the item or whether any statement about it was true.
    let heard: BTreeSet<_> = messages.iter().map(|m| &m.receipt.receipt_id).collect();
    for delivery in view
        .deliveries
        .iter()
        .rev()
        .filter(|d| d.currently_held || just_passed == Some(d.item_id.as_str()))
        .take(2)
    {
        if let Some(i) = rows
            .iter()
            .position(|(r, _)| r.receipt_id == delivery.receipt.receipt_id)
        {
            for (r, _) in &rows[i.saturating_sub(2)..rows.len().min(i + 3)] {
                if heard.contains(&r.receipt_id) {
                    include(&r.receipt_id);
                }
            }
        }
    }
    // Require the sole listener's current position to predate the arrival.
    // A later silent move by the partner need not appear in this actor's rows.
    if let [partner] = listeners
        && let Some((latest, _)) = rows.last()
        && view
            .location_receipt
            .as_ref()
            .is_some_and(|r| r.receipt_id == latest.receipt_id)
        && view.recent_actions.last().is_some_and(|action| {
            action["kind"] == "MOVE"
                && action["event_id"] == latest.event_id
                && partner_position_seq
                    .zip(action["event_seq"].as_u64())
                    .is_some_and(|(partner, arrival)| 0 < partner && partner < arrival)
                && action["result"]["destination_id"]
                    .as_str()
                    .is_some_and(|id| view.location_id.as_deref() == Some(id))
        })
        && !messages
            .iter()
            .rev()
            .take(ENCOUNTER)
            .any(|m| &m.speaker_id == partner)
    {
        for id in prior_speech(messages, partner) {
            include(id);
        }
    }
    result
}

// Prefer the newest occurrence of each (channel, text) pair, so a repeated
// revision does not crowd out the original. Neither account is promoted to fact.
fn prior_speech<'a>(messages: &'a [super::ProductMessage], speaker: &str) -> Vec<&'a String> {
    let mut distinct = BTreeSet::new();
    messages
        .iter()
        .rev()
        .filter(|m| m.speaker_id == speaker)
        .filter(|m| distinct.insert((&m.channel, &m.text)))
        .take(2)
        .map(|m| &m.receipt.receipt_id)
        .collect()
}

// Only a just-heard observation can cue a resident's own discovery. Keep
// the established tool priority; a remembered place is not a route.
pub(super) fn prefer_conversation_entities(
    projection: &OpenProjection,
    view: &ProductAuthorizedView,
    rows: &[(ProductReceiptRef, Value)],
    selected: &mut BTreeSet<String>,
    window: usize,
) {
    let Some((latest, _)) = rows.last() else {
        return;
    };
    let mut heard = view
        .received_messages
        .iter()
        .rev()
        .take_while(|message| message.receipt.receipt_id == latest.receipt_id)
        .peekable();
    if heard.peek().is_none() {
        return;
    }
    for kind in ["artifact", "location"] {
        if selected.len() == window {
            break;
        }
        let fits = prefer_kind(
            projection,
            rows,
            selected,
            window,
            &view.actor_id,
            kind,
            |label| heard.clone().any(|message| message.text.contains(label)),
        );
        if !fits {
            break;
        }
    }
}

// Preserve the place policy before considering artifacts. These are only
// ranking cues among eligible observations, never a route or resolved target.
pub(super) fn prefer_named_entities(
    projection: &OpenProjection,
    rows: &[(ProductReceiptRef, Value)],
    input: &str,
    selected: &mut BTreeSet<String>,
    window: usize,
) {
    let mentioned = |label: &str| input.contains(label);
    if prefer_kind(
        projection, rows, selected, window, "player", "location", mentioned,
    ) && selected.len() < window
    {
        prefer_kind(
            projection, rows, selected, window, "player", "artifact", mentioned,
        );
    }
}

fn prefer_kind(
    projection: &OpenProjection,
    rows: &[(ProductReceiptRef, Value)],
    selected: &mut BTreeSet<String>,
    window: usize,
    actor: &str,
    kind: &str,
    mentioned: impl Fn(&str) -> bool,
) -> bool {
    let mut candidates = selected.clone();
    if let Some((latest, _)) = rows.last() {
        candidates.insert(latest.receipt_id.clone());
    }
    for (receipt, payload) in rows {
        if candidates.contains(&receipt.receipt_id) {
            continue;
        }
        let matches = payload["claims"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|claim| serde_json::from_str::<OpenEntity>(claim.as_str()?).ok())
            .any(|entity| {
                entity.semantic_kind == kind
                    && !entity.label.trim().is_empty()
                    && mentioned(&entity.label)
                    && projection.entities.get(&entity.entity_id) == Some(&entity)
                    && projection.witnesses_entity(&receipt.receipt_id, actor, &entity.entity_id)
            });
        if matches {
            candidates.insert(receipt.receipt_id.clone());
            // Never break a tie by promoting the first matching label.
            // On overflow leave the existing recency policy untouched.
            if candidates.len() > window {
                return false;
            }
        }
    }
    *selected = candidates;
    true
}
