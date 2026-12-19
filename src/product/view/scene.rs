//! A presentation-independent, player-only account. Never send this to
//! model consumers: it is not their bounded decision or retrieval view.

use super::{
    ProductDelivery, ProductMessage, ProductReceiptRef, ProductWorldFixture, player_history,
};
use crate::{
    Error, OpenAcceptedChange, OpenEntity, OpenFact, OpenProjection, OpenRuntime, OpenUtterance,
    Result,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Scene {
    pub location: Option<String>,
    pub description: Option<String>,
    pub witnessed_description: Option<String>,
    pub routes: Vec<String>,
    pub remembered_places: Vec<String>,
    witnessed_labels: BTreeMap<String, WitnessedLabel>,
    pub held: Vec<(String, String)>,
    pub pending: bool,
    pub location_receipt: Option<ProductReceiptRef>,
    pub observations: Vec<Observation>,
}

struct WitnessedLabel {
    first_seen: u64,
    text: String,
    is_place: bool,
}

pub(crate) struct Observation {
    pub receipt: ProductReceiptRef,
    pub seq: u64,
    pub details: Vec<Detail>,
    pub order_unknown: bool,
}

pub(crate) enum Detail {
    Heard {
        speaker: String,
        channel: String,
        text: String,
    },
    Said {
        audience: Vec<String>,
        channel: String,
        text: String,
    },
    Delivery {
        item: String,
        fact_id: String,
        held: bool,
    },
    Wait(u64),
    Entity {
        label: String,
        description: String,
    },
    Assertion(OpenFact),
    Retraction {
        fact_id: String,
        previous: Option<OpenFact>,
    },
}

fn invalid() -> Error {
    Error::new("UNAUTHORIZED_SOURCE")
}

// Exact entity identity and an existing player receipt are necessary even
// for a historical label. The catalog and live reachability are independent.
fn witnessed_named_entities<'a>(
    projection: &'a OpenProjection,
    receipt: &'a ProductReceiptRef,
    payload: &'a Value,
) -> impl Iterator<Item = OpenEntity> + 'a {
    payload["claims"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|claim| serde_json::from_str::<OpenEntity>(claim.as_str()?).ok())
        .filter(move |entity| {
            matches!(entity.semantic_kind.as_str(), "location" | "artifact")
                && !entity.label.trim().is_empty()
                && projection.entities.get(&entity.entity_id) == Some(entity)
                && projection.witnesses_entity(&receipt.receipt_id, "player", &entity.entity_id)
        })
}

fn witnessed_labels_and_place_cues(
    projection: &OpenProjection,
    rows: &[(ProductReceiptRef, Value)],
    current_location: Option<&str>,
) -> (BTreeMap<String, WitnessedLabel>, Vec<String>) {
    let mut labels = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut names = Vec::new();
    let discoveries = rows.iter().rev().flat_map(|(receipt, payload)| {
        let seq = receipt
            .event_id
            .strip_prefix("open-event-")
            .and_then(|n| n.parse::<u64>().ok());
        witnessed_named_entities(projection, receipt, payload)
            .filter_map(move |entity| Some((seq?, entity)))
    });
    for (seq, entity) in discoveries {
        let is_place = entity.semantic_kind == "location";
        // Remembered names are optional place cues only, never routes or inventory.
        if is_place
            && names.len() < 3
            && Some(entity.entity_id.as_str()) != current_location
            && seen.insert(entity.label.clone())
        {
            names.push(entity.label.clone());
        }
        let entry = labels
            .entry(entity.entity_id)
            .or_insert_with(|| WitnessedLabel {
                first_seen: seq,
                text: entity.label,
                is_place,
            });
        entry.first_seen = entry.first_seen.min(seq);
    }
    (labels, names)
}

impl Scene {
    fn witnessed_by(&self, id: &str, seq: u64) -> Option<&WitnessedLabel> {
        self.witnessed_labels
            .get(id)
            .filter(|name| name.first_seen <= seq)
    }

    pub(crate) fn historical_name(&self, id: &str, seq: u64) -> Option<&str> {
        self.witnessed_by(id, seq).map(|name| name.text.as_str())
    }

    pub(crate) fn historical_place(&self, id: &str, seq: u64) -> Option<&str> {
        self.witnessed_by(id, seq)
            .filter(|name| name.is_place)
            .map(|name| name.text.as_str())
    }

    pub(crate) fn read(
        runtime: &OpenRuntime,
        fixture: &ProductWorldFixture,
        aside_receipts: Option<&BTreeSet<String>>,
        include_fork_discoveries: bool,
    ) -> Result<Self> {
        let mut observations = Vec::new();
        let ((view, rows), events, projection) =
            player_history(runtime, fixture, super::History::Scene(&mut observations))?;
        let inherited_rows: BTreeMap<_, _> = if include_fork_discoveries {
            observations
                .iter()
                .enumerate()
                .map(|(idx, row)| (row.receipt.receipt_id.clone(), idx))
                .collect()
        } else {
            BTreeMap::new()
        };
        let mut has_inherited_history = !observations.is_empty();
        let location = view.location_id.as_deref();
        let (witnessed_labels, remembered_places) =
            witnessed_labels_and_place_cues(&projection, &rows, location);
        let description = location.and_then(|id| {
            view.public_material["locations"]
                .as_array()?
                .iter()
                .find(|l| l["id"] == id)?["description"]
                .as_str()
                .map(str::to_owned)
        });
        // The current position does not by itself authorize the place's
        // profile. Join the exact entity to its own player-visible receipt;
        // the entity's activation flag governs actors, not locations.
        let witnessed_description = location.filter(|_| description.is_none()).and_then(|id| {
            let place = projection.entities.get(id)?;
            (place.semantic_kind == "location"
                && !place.profile_text.trim().is_empty()
                && rows.iter().any(|(receipt, _)| {
                    projection.witnesses_entity(&receipt.receipt_id, "player", id)
                }))
            .then(|| place.profile_text.clone())
        });
        let names = fixture.player_vocabulary();
        let mut scene = Self {
            location: view
                .witnessed_location_label
                .clone()
                .or_else(|| names.location_name(location?).map(str::to_owned)),
            description,
            witnessed_description,
            routes: view
                .reachable_location_ids
                .iter()
                .filter_map(|id| names.location_name(id).map(str::to_owned))
                .collect(),
            remembered_places,
            witnessed_labels,
            location_receipt: view.location_receipt.clone(),
            held: Vec::new(),
            pending: false,
            observations,
        };
        let events: BTreeMap<_, _> = events.iter().map(|e| (e.event_id.as_str(), e)).collect();
        let mut messages = BTreeMap::<_, Vec<_>>::new();
        let mut deliveries = BTreeMap::<_, Vec<_>>::new();
        for m in &view.received_messages {
            messages.entry(&m.receipt.receipt_id).or_default().push(m);
        }
        let mut held = BTreeMap::new();
        for d in &view.deliveries {
            deliveries.entry(&d.receipt.receipt_id).or_default().push(d);
            if d.currently_held {
                held.insert(
                    d.fact_id.clone(),
                    (d.item_id.clone(), d.receipt.receipt_id.clone()),
                );
            }
        }
        let mut known = BTreeMap::new();
        for (receipt, payload) in rows {
            // A fork's seed-position marker can be absent after moving.
            // Join custody by the actual current ownership fact instead;
            // the original room is not evidence for or against a grant.
            for claim in payload["claims"].as_array().ok_or_else(invalid)? {
                if let Some(fact) = claim
                    .as_str()
                    .and_then(|s| serde_json::from_str::<OpenFact>(s).ok())
                    && fact.predicate == "ownership_transferred"
                    && fact.qualifiers.get("provenance").map(String::as_str)
                        == Some(crate::product_world::PRODUCT_SEED_MODE)
                    && projection.current_facts.get(&fact.fact_id) == Some(&fact)
                    && projection.witnesses(&receipt.receipt_id, "player", &fact)
                {
                    held.insert(fact.fact_id, (fact.subject_ref, receipt.receipt_id.clone()));
                }
            }
            if receipt.seed_not_live {
                continue;
            }
            let seq = receipt
                .event_id
                .strip_prefix("open-event-")
                .and_then(|id| id.parse::<u64>().ok())
                .ok_or_else(invalid)?;
            let event = events.get(receipt.event_id.as_str());
            let mut details = Vec::new();
            let mut order_unknown = false;
            if let Some(event) = event.filter(|e| e.actor_ref_or_none.as_deref() == Some("player"))
            {
                scene.pending = false;
                let claims: BTreeSet<_> = payload["claims"]
                    .as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                for change in &event.normalized_changes {
                    if let Some(detail) = authored(change, &claims, &mut known)? {
                        details.push(detail);
                    }
                }
            } else {
                // A listener or recipient is not a witness to the rest of
                // the event. Use the existing typed, audience-checked joins.
                let changes = event.map(|e| e.normalized_changes.as_slice());
                incoming(
                    messages.remove(&receipt.receipt_id).unwrap_or_default(),
                    deliveries.remove(&receipt.receipt_id).unwrap_or_default(),
                    changes,
                    &mut details,
                    &mut order_unknown,
                )?;
                // Inherited speech is display evidence, not proof that
                // a pending question was answered. Keep the existing hold.
                scene.pending |= !details.is_empty()
                    && !(details.iter().all(
                        |item| matches!(item, Detail::Heard { channel, .. } if channel == "speech"),
                    ) && aside_receipts.is_some_and(|ids| ids.contains(&receipt.receipt_id)));
            }
            if include_fork_discoveries && event.is_none() {
                // The same exact receipt join supplies the historical name.
                // Neither the discovery nor its description is a new arrival,
                // a route, or something that requires a response.
                let start = details.len();
                details.extend(
                    witnessed_named_entities(&projection, &receipt, &payload)
                        .filter(|entity| entity.semantic_kind == "location")
                        .map(|entity| Detail::Entity {
                            label: entity.label,
                            description: entity.profile_text,
                        }),
                );
                if start != details.len() {
                    has_inherited_history = true;
                    if let Some(idx) = inherited_rows.get(&receipt.receipt_id) {
                        let row = &mut scene.observations[*idx];
                        row.details.extend(details);
                        row.order_unknown = row.details.len() > 1;
                        continue;
                    }
                    order_unknown |= details.len() > 1;
                }
            }
            if !details.is_empty() {
                scene.observations.push(Observation {
                    receipt,
                    seq,
                    details,
                    order_unknown,
                });
            }
        }
        if has_inherited_history {
            scene.observations.sort_by_key(|row| row.seq);
        }
        scene.held = held.into_values().collect();
        Ok(scene)
    }
}

pub(super) fn inherited_authored<'a>(
    receipt: &ProductReceiptRef,
    seq: u64,
    utterances: impl Iterator<Item = &'a OpenUtterance>,
    assertions: impl Iterator<Item = OpenFact>,
) -> Option<Observation> {
    let details: Vec<_> = utterances
        .filter(|u| u.speaker_ref == "player")
        .map(|u| said(u.clone()))
        .chain(assertions.map(Detail::Assertion))
        .collect();
    (!details.is_empty()).then(|| Observation {
        receipt: receipt.clone(),
        seq,
        // The checkpoint retains the occurrences, not the parent's operation order.
        order_unknown: details.len() > 1,
        details,
    })
}

fn said(u: OpenUtterance) -> Detail {
    Detail::Said {
        audience: u.listener_refs,
        channel: u.channel,
        text: u.exact_text,
    }
}

fn incoming(
    messages: Vec<&ProductMessage>,
    gifts: Vec<&ProductDelivery>,
    changes: Option<&[OpenAcceptedChange]>,
    details: &mut Vec<Detail>,
    order_unknown: &mut bool,
) -> Result<()> {
    let mut speech = messages.into_iter();
    let mut ordered = Vec::new();
    if let Some(changes) = changes {
        for (index, c) in changes.iter().enumerate() {
            if c.op == "utterance_record"
                && c.data["listener_refs"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == "player"))
            {
                ordered.push((index, speech.next().ok_or_else(invalid)?));
            }
        }
        if speech.next().is_some() {
            return Err(invalid());
        }
    } else {
        // Legacy checkpoints do not retain the parent's operation order.
        ordered.extend(speech.enumerate());
    }
    let mut rows = Vec::new();
    for (index, m) in ordered {
        *order_unknown |= m.intra_event_order_unknown;
        rows.push((
            index,
            Detail::Heard {
                speaker: m.speaker_id.clone(),
                channel: m.channel.clone(),
                text: m.text.clone(),
            },
        ));
    }
    let heard = !rows.is_empty();
    for d in gifts {
        let index = if let Some(changes) = changes {
            changes
                .iter()
                .position(|c| c.op == "fact_assert" && c.data["fact_id"] == d.fact_id)
                .ok_or_else(invalid)?
        } else {
            *order_unknown |= heard;
            usize::MAX
        };
        rows.push((
            index,
            Detail::Delivery {
                item: d.item_id.clone(),
                fact_id: d.fact_id.clone(),
                held: d.currently_held,
            },
        ));
    }
    rows.sort_by_key(|(index, _)| *index);
    details.extend(rows.into_iter().map(|(_, row)| row));
    Ok(())
}

// As in recent_authorized_actions, the player's own speech is backed
// by the authored event and receipt; only listeners get the text claim.
// Never parse an utterance as an assertion, even when it resembles one.
fn authored(
    change: &OpenAcceptedChange,
    claims: &BTreeSet<&str>,
    known: &mut BTreeMap<String, OpenFact>,
) -> Result<Option<Detail>> {
    let data = &change.data;
    if change.op == "utterance_record" {
        let u: OpenUtterance = serde_json::from_value(data.clone()).map_err(|_| invalid())?;
        return Ok((u.speaker_ref == "player").then(|| said(u)));
    }
    let encoded = crate::canonical_json(data)?;
    if !claims.contains(std::str::from_utf8(&encoded).map_err(|_| invalid())?) {
        return Ok(None);
    }
    let detail = match change.op.as_str() {
        "action_wait" => Detail::Wait(data["duration_ms"].as_u64().ok_or_else(invalid)?),
        "entity_create" => Detail::Entity {
            label: data["label"].as_str().ok_or_else(invalid)?.to_owned(),
            description: data["profile_text"]
                .as_str()
                .ok_or_else(invalid)?
                .to_owned(),
        },
        "fact_assert" => {
            let fact: OpenFact = serde_json::from_value(data.clone()).map_err(|_| invalid())?;
            known.insert(fact.fact_id.clone(), fact.clone());
            Detail::Assertion(fact)
        }
        "fact_retire" => {
            let id = data["fact_id"].as_str().ok_or_else(invalid)?;
            Detail::Retraction {
                fact_id: id.to_owned(),
                previous: known.remove(id),
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(detail))
}
