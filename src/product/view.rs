//! Product views grounded in the requested principal's persisted receipts.

mod recall;
pub(crate) mod scene;

use crate::open_storage::OpenReplaySnapshot;
use crate::product_world::ProductWorldFixture;
use crate::research_context::{AuthoritativePublicSource, ResearchSource};
use crate::{
    AuthContext, AuthorizedObservation, Error, OpenAcceptedEvent, OpenFact, OpenObjectKind,
    OpenProjection, OpenRuntime, OpenUtterance, Result,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize)]
pub struct ProductReceiptRef {
    pub observation_id: String,
    pub receipt_id: String,
    pub event_id: String,
    pub event_digest: String,
    pub source_refs: Vec<String>,
    pub seed_not_live: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProductMessage {
    /// True only when a historical fork preserves the occurrences and event
    /// sequence but lacks evidence of channel order for equal words in that event.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub intra_event_order_unknown: bool,
    pub speaker_id: String,
    pub channel: String,
    pub text: String,
    pub receipt: ProductReceiptRef,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProductDelivery {
    pub item_id: String,
    pub fact_id: String,
    pub currently_held: bool,
    pub receipt: ProductReceiptRef,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProductAuthorizedView {
    /// Chronological selection, only on bounded decision material. Claims are
    /// historical observations, not assertions about current world state.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub historical_receipt_ids: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deliveries: Vec<ProductDelivery>,
    pub actor_id: String,
    pub location_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub witnessed_location_label: Option<String>,
    pub location_receipt: Option<ProductReceiptRef>,
    pub reachable_location_ids: Vec<String>,
    /// Recent actions authored by this principal, derived only from its
    /// receipt-backed events.  This is deliberately not a projection-wide
    /// action log: another actor's private action history never enters the
    /// product decision context.
    pub recent_actions: Vec<Value>,
    /// Receipt refs for this principal's own recent events.  These are useful
    /// to the private mind interpreter and never contain another actor's
    /// action history.
    pub recent_action_receipts: Vec<ProductReceiptRef>,
    pub received_messages: Vec<ProductMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effective_local_rules: Vec<crate::open_domain::LocalRule>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scoped_precedents: Vec<crate::OpenPrecedent>,
    pub public_material: Value,
    pub blocked: Vec<&'static str>,
}

pub struct ProductActorSources {
    pub(crate) listeners: Vec<String>,
    pub view: ProductAuthorizedView,
    pub authoritative_public_sources: Vec<AuthoritativePublicSource>,
    pub scoped_sources: Vec<ResearchSource>,
}

fn product_scoped_source_payload(
    runtime: &OpenRuntime,
    actor_id: &str,
    receipt: &ProductReceiptRef,
    payload: Value,
    open_seq: u64,
    open_head_digest: &str,
    projection_digest: &str,
) -> Result<(String, Value)> {
    let open_head = json!({
        "seq": open_seq,
        "head_digest": open_head_digest,
        "projection_digest": projection_digest,
    });
    if receipt.event_digest.starts_with("fork-origin:") {
        let fork_origin = runtime
            .branch_origin()?
            .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        Ok((
            "scoped_fork_retrieval".into(),
            json!({
                "schema": "g2.scoped.fork-retrieval/1",
                "owner": actor_id,
                "source_receipt_refs": [receipt.receipt_id],
                "source_event_id": receipt.event_id,
                "source_event_digest": receipt.event_digest,
                "permitted_payload": payload,
                "fork_origin": fork_origin,
                "credibility": {
                    "kind": "trusted_fork_visibility_receipt",
                    "observer_id": actor_id,
                    "source_event_ref": receipt.event_id,
                    "exact_text_claim": true,
                },
                "open_head": open_head,
            }),
        ))
    } else {
        Ok((
            "scoped_retrieval".into(),
            json!({
                "schema": "g2.scoped.retrieval/1",
                "owner": actor_id,
                "source_receipt_refs": [receipt.receipt_id],
                "source_event_id": receipt.event_id,
                "source_event_digest": receipt.event_digest,
                "permitted_payload": payload,
                "credibility": {
                    "kind": "trusted_visibility_receipt",
                    "observer_id": actor_id,
                    "source_event_ref": receipt.event_id,
                    "exact_text_claim": true,
                },
                "open_head": open_head,
            }),
        ))
    }
}

pub fn read_product_player(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
) -> Result<ProductAuthorizedView> {
    let ((view, _), _, _) = player_history(runtime, fixture, History::Standard)?;
    Ok(view)
}

// Keep the existing comparison readers (including matched studies) apart
// from ordinary decision material and the player's presentation-only history.
enum History<'a> {
    Standard,
    Ordinary,
    Scene(&'a mut Vec<scene::Observation>),
}

fn player_history(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    history: History<'_>,
) -> Result<(ViewAndReceipts, Vec<OpenAcceptedEvent>, OpenProjection)> {
    let projection = fixture.check_runtime(runtime)?;
    let observations = runtime.read_player(&AuthContext::Player)?;
    let events = runtime.events()?;
    let fork_anchor = runtime
        .branch_origin()?
        .map(|_| runtime.initial_projection());
    let scoped = build_view(
        &projection,
        &events,
        fixture,
        "player",
        observations,
        fork_anchor.as_ref(),
        history,
    )?;
    Ok((scoped, events, projection))
}

/// Build the same authorized player view from a verified, single-head snapshot.
pub(crate) fn read_replayed_player(
    snapshot: &OpenReplaySnapshot,
    fixture: &ProductWorldFixture,
) -> Result<ProductAuthorizedView> {
    fixture.check_projection(&snapshot.projection)?;
    let observations = AuthorizedObservation::from_projection(&snapshot.projection, "player")?;
    Ok(build_view(
        &snapshot.projection,
        &snapshot.events,
        fixture,
        "player",
        observations,
        snapshot
            .branch_origin
            .as_ref()
            .map(|_| &snapshot.initial_projection),
        History::Standard,
    )?
    .0)
}

pub fn read_product_actor(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    actor_id: &str,
) -> Result<ProductAuthorizedView> {
    Ok(read_npc(runtime, fixture, actor_id, History::Standard)?.2.0)
}

/// Pass these two source vectors to OpenRuntime's combined guarded preparation
/// for the same NPC. ResearchHost supplies the private pack rules by actor scope.
pub fn product_actor_sources(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    actor_id: &str,
) -> Result<ProductActorSources> {
    actor_sources(runtime, fixture, actor_id, None)
}

/// The compatibility path above, study and player reads retain their selector.
/// Ordinary NPCs may use their *own* previous citations as search cues only.
pub(crate) fn actor_sources(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    actor_id: &str,
    recall_from: Option<&Value>,
) -> Result<ProductActorSources> {
    let history = if recall_from.is_some() {
        History::Ordinary
    } else {
        History::Standard
    };
    let (projection, _events, (mut view, mut observations)) =
        read_npc(runtime, fixture, actor_id, history)?;
    let listeners = listeners(&projection, fixture, &view)?;
    // Use the same effective position that establishes present co-presence.
    // Its accepted sequence is a retrieval check, not decision material.
    let partner_position_seq = match listeners.as_slice() {
        [partner] if recall_from.is_some() => {
            current_position_fact(&projection, fixture, partner)?
                .and_then(OpenFact::assertion_sequence)
        }
        _ => None,
    };
    select_material(
        &projection,
        &mut view,
        &mut observations,
        recall_from.map(|mind| Recall::Npc(&listeners, mind, partner_position_seq)),
    )?;
    if !view.blocked.is_empty() || view.location_receipt.is_none() {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    let projection_digest = projection.semantic_digest()?;
    let head_seq = projection.seq.to_string();
    let head_digest = projection.head_digest.clone();
    let public = AuthoritativePublicSource::from_persisted_projection(
        ResearchSource::new_public(
            &projection.world_id,
            &projection.branch_id,
            &format!("open-actor-view:{actor_id}:product"),
            "persisted_open_projection",
            json!({
                "schema": "realworld-demo.authoritative-public/1",
                "actor": actor_id,
                "world_facts": public_world_facts(&view),
                "source_provenance": {
                    "world_id": projection.world_id,
                    "branch_id": projection.branch_id,
                    "event_head_seq": head_seq,
                    "event_head_digest": head_digest,
                    "projection_digest": projection_digest,
                },
                "open_head": {
                    "seq": projection.seq,
                    "head_digest": projection.head_digest,
                    "projection_digest": projection_digest,
                },
            }),
        )?,
        &projection.world_id,
        &projection.branch_id,
        &projection.seq.to_string(),
        &projection.head_digest,
        &projection_digest,
    )?;
    let scoped_sources = observations
        .into_iter()
        .map(|(receipt, payload)| {
            let (kind, source_payload) = product_scoped_source_payload(
                runtime,
                actor_id,
                &receipt,
                payload,
                projection.seq,
                &projection.head_digest,
                &projection_digest,
            )?;
            ResearchSource::new_private(
                &projection.world_id,
                &projection.branch_id,
                &format!("open-scoped:{actor_id}:retrieval:{}", receipt.receipt_id),
                &kind,
                actor_id,
                source_payload,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ProductActorSources {
        listeners,
        view,
        authoritative_public_sources: vec![public],
        scoped_sources,
    })
}

/// The player gets the same public projection source shape as an NPC, while
/// retaining only the player's own receipt-backed observations.  This lets a
/// natural-language player action use the existing ActorIntent/OpenProposal
/// bridge without exposing any NPC-private context.
pub fn product_player_sources(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
) -> Result<ProductActorSources> {
    player_sources(runtime, fixture, None)
}

pub(crate) fn player_sources(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    input: Option<&str>,
) -> Result<ProductActorSources> {
    let history = if input.is_some() {
        History::Ordinary
    } else {
        History::Standard
    };
    let ((mut view, mut observations), _, projection) = player_history(runtime, fixture, history)?;
    select_material(
        &projection,
        &mut view,
        &mut observations,
        input.map(Recall::Player),
    )?;
    if !view.blocked.is_empty() || view.location_receipt.is_none() {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    let projection_digest = projection.semantic_digest()?;
    let public = AuthoritativePublicSource::from_persisted_projection(
        ResearchSource::new_public(
            &projection.world_id,
            &projection.branch_id,
            "open-actor-view:player:product",
            "persisted_open_projection",
            json!({
                "schema": "realworld-demo.authoritative-public/1",
                "actor": "player",
                "world_facts": public_world_facts(&view),
                "source_provenance": {
                    "world_id": projection.world_id,
                    "branch_id": projection.branch_id,
                    "event_head_seq": projection.seq.to_string(),
                    "event_head_digest": projection.head_digest,
                    "projection_digest": projection_digest,
                },
                "open_head": {
                    "seq": projection.seq,
                    "head_digest": projection.head_digest,
                    "projection_digest": projection_digest,
                },
            }),
        )?,
        &projection.world_id,
        &projection.branch_id,
        &projection.seq.to_string(),
        &projection.head_digest,
        &projection_digest,
    )?;
    let scoped_sources = observations
        .into_iter()
        .map(|(receipt, payload)| {
            let (kind, source_payload) = product_scoped_source_payload(
                runtime,
                "player",
                &receipt,
                payload,
                projection.seq,
                &projection.head_digest,
                &projection_digest,
            )?;
            ResearchSource::new_private(
                &projection.world_id,
                &projection.branch_id,
                &format!("open-scoped:player:retrieval:{}", receipt.receipt_id),
                &kind,
                "player",
                source_payload,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ProductActorSources {
        listeners: listeners(&projection, fixture, &view)?,
        view,
        authoritative_public_sources: vec![public],
        scoped_sources,
    })
}

pub(crate) fn listeners(
    projection: &OpenProjection,
    fixture: &ProductWorldFixture,
    view: &ProductAuthorizedView,
) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for actor in std::iter::once("player")
        .chain(fixture.npc_ids().iter().copied())
        .filter(|id| *id != view.actor_id)
    {
        let position = current_position_fact(projection, fixture, actor)?
            .ok_or_else(|| Error::new("OPEN_BLOCKED"))?;
        if Some(&position.object.value) == view.location_id.as_ref() {
            ids.push(actor.to_owned());
        }
    }
    Ok(ids)
}

enum Recall<'a> {
    Npc(&'a [String], &'a Value, Option<u64>),
    Player(&'a str),
}

/// Rank only validated receipts. The full read APIs above are deliberately
/// independent of the bounded decision view. Never summarize testimony as fact.
fn select_material(
    projection: &OpenProjection,
    view: &mut ProductAuthorizedView,
    rows: &mut Vec<(ProductReceiptRef, Value)>,
    recall: Option<Recall<'_>>,
) -> Result<()> {
    const WINDOW: usize = 16;
    let mut selected = BTreeSet::new();
    if let Some(r) = &view.location_receipt {
        selected.insert(r.receipt_id.clone());
    }
    if let Some(location) = &view.location_id
        && let Some((receipt, _)) = rows
            .iter()
            .find(|(r, _)| projection.witnesses_entity(&r.receipt_id, &view.actor_id, location))
    {
        selected.insert(receipt.receipt_id.clone());
    }
    for fact in projection.current_facts.values().filter(|f| {
        !f.retired && f.predicate == "ownership_transferred" && f.object.value == view.actor_id
    }) {
        if let Some((r, _)) = rows
            .iter()
            .find(|(r, _)| projection.witnesses(&r.receipt_id, &view.actor_id, fact))
        {
            selected.insert(r.receipt_id.clone());
        }
    }
    for delivery in &view.deliveries {
        if delivery.currently_held {
            selected.insert(delivery.receipt.receipt_id.clone());
        }
    }
    for p in &view.scoped_precedents {
        for id in p.source_refs.iter().chain(&p.evidence_refs) {
            if projection.knowledge_receipts.contains_key(id) {
                selected.insert(id.clone());
            }
        }
    }
    if selected.len() > WINDOW {
        return Err(Error::new("PRODUCT_CONTEXT_LIMIT"));
    }
    // Give each distinct speaker/text occurrence class a chance before filling
    // spare slots with repeated testimony. Retain both statements when wording
    // changes: no semantic supersession inferred from mere similarity.
    let mut distinct = BTreeSet::new();
    let mut preferred = BTreeSet::new();
    for msg in view.received_messages.iter().rev() {
        if distinct.insert((&msg.speaker_id, &msg.channel, &msg.text)) {
            preferred.insert(&msg.receipt.receipt_id);
        }
    }
    // Reserve the same eight diverse recent observations. Only the tail
    // competes with older episodes. Keep the latest action for interpretation.
    let newest = rows.iter().rev().map(|(r, _)| &r.receipt_id);
    for id in newest.clone().filter(|id| preferred.contains(id)).take(8) {
        if selected.len() == WINDOW {
            break;
        }
        selected.insert(id.clone());
    }
    if rows.len() > WINDOW && selected.len() < WINDOW {
        match recall {
            Some(Recall::Npc(listeners, mind, partner_position_seq)) => {
                let scoped = if mind["world_id"] == projection.world_id
                    && mind["branch_id"] == projection.branch_id
                    && mind["actor_id"] == view.actor_id
                {
                    mind
                } else {
                    &Value::Null
                };
                // Keep all existing encounter/plan priorities ahead of named discoveries.
                for id in recall::linked(view, rows, listeners, scoped, partner_position_seq) {
                    if selected.len() == WINDOW {
                        break;
                    }
                    selected.insert(id.clone());
                }
                if selected.len() < WINDOW {
                    recall::prefer_conversation_entities(
                        projection,
                        view,
                        rows,
                        &mut selected,
                        WINDOW,
                    );
                }
            }
            Some(Recall::Player(input)) => {
                recall::prefer_named_entities(projection, rows, input, &mut selected, WINDOW);
            }
            None => {}
        }
    }
    for id in newest {
        if selected.len() == WINDOW {
            break;
        }
        selected.insert(id.clone());
    }
    let keep = |r: &ProductReceiptRef| selected.contains(&r.receipt_id);
    rows.retain(|(r, _)| keep(r));
    view.historical_receipt_ids = rows.iter().map(|(r, _)| r.receipt_id.clone()).collect();
    if view.historical_receipt_ids.len() != selected.len() {
        return Err(Error::new("UNAUTHORIZED_SOURCE"));
    }
    view.received_messages.retain(|m| keep(&m.receipt));
    view.deliveries.retain(|d| keep(&d.receipt));
    view.recent_action_receipts.retain(keep);
    view.recent_actions
        .retain(|a| rows.iter().any(|(r, _)| a["event_id"] == r.event_id));
    Ok(())
}

/// Provide only current values joined to selected receipts. Provenance from
/// an issuer's private record must not spill into a recipient's own view.
pub(crate) fn witnessed_state(
    runtime: &OpenRuntime,
    view: &ProductAuthorizedView,
    listeners: &[String],
) -> Result<Value> {
    let current = runtime.projection()?;
    let mut facts = Vec::new();
    for fact in current.current_facts.values().filter(|f| !f.retired) {
        if let Some(id) = view
            .historical_receipt_ids
            .iter()
            .find(|id| current.witnesses(id, &view.actor_id, fact))
        {
            facts.push(
                json!({"fact_id":fact.fact_id,"subject_ref":fact.subject_ref,
                "predicate":fact.predicate,"value":fact.object.value,"receipt_id":id}),
            );
        }
    }
    if !facts
        .iter()
        .any(|f| f["predicate"] == "position_changed" && f["value"] == json!(view.location_id))
    {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    Ok(
        json!({"schema":"ordinary/1", "sim_time_ms":current.sim_time_ms,
        "facts":facts,"listeners":listeners,"location_label":view.witnessed_location_label}),
    )
}

fn public_world_facts(view: &ProductAuthorizedView) -> Vec<Value> {
    let mut facts =
        vec![json!({"kind": "product_public_topology", "material":view.public_material})];
    if !view.effective_local_rules.is_empty() {
        facts.push(json!({"kind":"effective_local_rules","facts":view.effective_local_rules}));
    }
    facts
}

type ViewAndReceipts = (ProductAuthorizedView, Vec<(ProductReceiptRef, Value)>);

fn read_npc(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    actor_id: &str,
    history: History<'_>,
) -> Result<(OpenProjection, Vec<OpenAcceptedEvent>, ViewAndReceipts)> {
    if !fixture.npc_ids().contains(&actor_id) {
        return Err(Error::new("UNAUTHORIZED"));
    }
    let projection = fixture.check_runtime(runtime)?;
    // The roster check above binds the principal. Join observations from
    // this same projection rather than independently loading a second head.
    let observations = AuthorizedObservation::from_projection(&projection, actor_id)?;
    let events = runtime.events()?;
    let fork_anchor = runtime
        .branch_origin()?
        .map(|_| runtime.initial_projection());
    let view = build_view(
        &projection,
        &events,
        fixture,
        actor_id,
        observations,
        fork_anchor.as_ref(),
        history,
    )?;
    Ok((projection, events, view))
}

// Only typed receipt material can create a delivery. Never parse prose as a fact.
fn deliveries(
    view: &mut ProductAuthorizedView,
    projection: &OpenProjection,
    receipt: &ProductReceiptRef,
    payload: &Value,
) -> Result<bool> {
    let Some(rows) = payload.get("deliveries") else {
        return Ok(false);
    };
    let invalid = || Error::new("UNAUTHORIZED_SOURCE");
    let prefix = format!(
        "fact-{}-",
        receipt
            .event_id
            .strip_prefix("open-event-")
            .ok_or_else(invalid)?
    );
    for row in rows.as_array().ok_or_else(invalid)? {
        let id = row["fact_id"].as_str().ok_or_else(invalid)?;
        let fact = projection.current_facts.get(id).ok_or_else(invalid)?;
        if !id.starts_with(&prefix)
            || fact.predicate != "ownership_transferred"
            || fact.object.value != view.actor_id
            || row["item_id"] != fact.subject_ref
            || row["disposition"] != "received"
        {
            return Err(invalid());
        }
        view.deliveries.push(ProductDelivery {
            item_id: fact.subject_ref.clone(),
            fact_id: id.into(),
            currently_held: !fact.retired,
            receipt: receipt.clone(),
        });
    }
    Ok(true)
}

// Called only for an observer who was not a listener in this event. The
// reducer gives recipients a typed delivery, not the full fact. Only the
// issuer's receipt can then contain this exact assertion. Reconstruct it
// as issued: later retirement may be unknown to the giver.
fn outgoing_handoffs(
    anchor: &OpenProjection,
    actor: &str,
    prefix: &str,
    claims: &[Value],
) -> Result<Vec<OpenFact>> {
    let mut handoffs = Vec::new();
    for (_, fact) in anchor
        .current_facts
        .range(prefix.to_owned()..)
        .take_while(|(id, _)| id.starts_with(prefix))
    {
        if fact.predicate != "ownership_transferred"
            || fact.object.kind != OpenObjectKind::Ref
            || fact.object.value == actor
            || fact.qualifiers.get("provenance").map(String::as_str)
                == Some(crate::product_world::PRODUCT_SEED_MODE)
        {
            continue;
        }
        if let Some(issued) = matched_issued_fact(fact, claims)? {
            handoffs.push(issued);
        }
    }
    Ok(handoffs)
}

fn matched_issued_fact(fact: &OpenFact, claims: &[Value]) -> Result<Option<OpenFact>> {
    // Retirement is a later state change. The assertion must match the
    // exact original bytes, not the current retirement flag.
    let mut issued = fact.clone();
    issued.retired = false;
    let encoded = crate::canonical_json(&json!(issued))?;
    Ok(claims
        .iter()
        .any(|c| c.as_str().is_some_and(|s| s.as_bytes() == encoded))
        .then_some(issued))
}

// Only this player's own arrivals. The immutable anchor, not the present
// position or a quotation, must contain both the accepted fact and its
// matched source-event receipt. Do not reconstruct a route or departure.
fn own_arrivals(anchor: &OpenProjection, prefix: &str, claims: &[Value]) -> Result<Vec<OpenFact>> {
    let mut arrivals = Vec::new();
    for (_, fact) in anchor
        .current_facts
        .range(prefix.to_owned()..)
        .take_while(|(id, _)| id.starts_with(prefix))
    {
        if fact.subject_ref == "player"
            && fact.predicate == "position_changed"
            && fact.object.kind == OpenObjectKind::Ref
            && fact.qualifiers.get("provenance").map(String::as_str)
                != Some(crate::product_world::PRODUCT_SEED_MODE)
            && let Some(issued) = matched_issued_fact(fact, claims)?
        {
            arrivals.push(issued);
        }
    }
    Ok(arrivals)
}

fn build_view(
    projection: &OpenProjection,
    events: &[OpenAcceptedEvent],
    fixture: &ProductWorldFixture,
    actor_id: &str,
    observations: Vec<AuthorizedObservation>,
    fork_anchor: Option<&OpenProjection>,
    mut history: History<'_>,
) -> Result<ViewAndReceipts> {
    if events.last().is_some_and(|event| {
        event.seq != projection.seq || event.event_digest != projection.head_digest
    }) {
        return Err(Error::new("STALE_READ_SET"));
    }
    let current_position = current_position_fact(projection, fixture, actor_id)?;
    let mut view = ProductAuthorizedView {
        historical_receipt_ids: Vec::new(),
        deliveries: Vec::new(),
        actor_id: actor_id.into(),
        location_id: None,
        witnessed_location_label: None,
        location_receipt: None,
        reachable_location_ids: Vec::new(),
        recent_actions: Vec::new(),
        recent_action_receipts: Vec::new(),
        received_messages: Vec::new(),
        effective_local_rules: Vec::new(),
        scoped_precedents: Vec::new(),
        public_material: fixture.public_material(),
        blocked: Vec::new(),
    };
    let mut scoped = Vec::new();
    let mut ordered = Vec::new();
    let mut inherited = Vec::new();
    let event_index: std::collections::BTreeMap<_, _> =
        events.iter().map(|e| (&e.event_id, e)).collect();
    if event_index.len() != events.len() {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let mut authorized_event_ids = BTreeSet::new();
    for observation in observations {
        if observation.observer_id != actor_id
            || observation.world_id != projection.world_id
            || observation.branch_id != projection.branch_id
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let ([receipt_id], [event_id]) = (
            observation.source_receipt_refs.as_slice(),
            observation.source_event_refs.as_slice(),
        ) else {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        };
        let Some(event) = event_index.get(event_id).copied() else {
            let Some(anchor) = fork_anchor else {
                view.blocked
                    .push("OPEN_BLOCKED: receipt source event is outside this branch");
                continue;
            };
            let source_seq = event_id
                .strip_prefix("open-event-")
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|seq| {
                    *seq > 0 && *seq <= anchor.seq && event_id == &format!("open-event-{seq}")
                })
                .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
            inherited.push((
                source_seq,
                receipt_id.clone(),
                event_id.clone(),
                observation,
            ));
            continue;
        };
        if event.world_id != projection.world_id
            || event.branch_id != projection.branch_id
            || event
                .visibility_receipt_observers
                .get(receipt_id)
                .map(String::as_str)
                != Some(actor_id)
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        ordered.push((event, observation));
        authorized_event_ids.insert(event.event_id.clone());
    }
    let mut recent_action_receipts = Vec::new();
    let mut recent_actions = Vec::new();
    // Standard comparison readers retain their existing scoped material.
    let player_entity_history = actor_id == "player" && !matches!(history, History::Standard);
    inherited.sort_by_key(|(seq, _, _, _)| *seq);
    for (source_seq, receipt_id, event_id, observation) in inherited {
        let anchor = fork_anchor.ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        let Some(anchor_receipt) = anchor.knowledge_receipts.get(&receipt_id) else {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        };
        if anchor_receipt.observer_id != actor_id
            || anchor_receipt.source_event_ref != event_id
            || anchor_receipt.permitted_payload != observation.permitted_payload
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let payload = crate::wire::parse_json_strict(observation.permitted_payload.as_bytes())?;
        if payload["observer_id"] != actor_id || payload["source_event_ref"] != event_id.as_str() {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let claims = payload["claims"]
            .as_array()
            .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        let source_refs = serde_json::from_value(payload["source_refs"].clone())
            .map_err(|_| Error::new("UNAUTHORIZED_SOURCE"))?;
        let fact_prefix = format!("fact-{source_seq}-");
        let witnessed_position = current_position.filter(|fact| {
            fact.fact_id.starts_with(&fact_prefix)
                && claims.iter().any(|claim| {
                    claim
                        .as_str()
                        .and_then(|text| serde_json::from_str::<OpenFact>(text).ok())
                        .as_ref()
                        == Some(*fact)
                })
        });
        let receipt = ProductReceiptRef {
            observation_id: observation.observation_id,
            receipt_id: receipt_id.to_owned(),
            event_id: event_id.clone(),
            event_digest: format!("fork-origin:{event_id}"),
            source_refs,
            // The seed batch commits the position fact with this exact provenance.
            // Use the witnessed, accepted fact, never the receipt text alone.
            seed_not_live: witnessed_position.is_some_and(|fact| {
                let seed_key = format!("product-seed-position-{actor_id}");
                let digest = Sha256::digest(seed_key.as_bytes());
                fact.fact_id == format!("fact-{source_seq}-{:x}", base16ct::HexDisplay(&digest))
                    && fact.qualifiers.get("provenance").map(String::as_str)
                        == Some(crate::product_world::PRODUCT_SEED_MODE)
            }),
        };
        if let Some(fact) = witnessed_position {
            view.location_id = Some(fact.object.value.clone());
            view.location_receipt = Some(receipt.clone());
        }
        // The Open store assigns utterance-{seq}-{op-key-hash} on commit.
        // Restrict the join to this event in the immutable fork checkpoint;
        // neither a later local repeat nor another inherited event is a match.
        let prefix = format!("utterance-{source_seq}-");
        let utterances = anchor
            .utterances
            .range(prefix.clone()..)
            .take_while(|(key, _)| key.starts_with(&prefix))
            .map(|(_, utterance)| utterance);
        let mut candidates: Vec<_> = utterances
            .clone()
            .filter(|utterance| utterance.listener_refs.iter().any(|id| id == actor_id))
            .collect();
        // A listener's text claim is not proof of authorship. The original
        // speaker has a receipt but no such claim. Its last scheduled grant
        // supplies the exact event and time; the checkpoint supplies the words.
        let mut retain_action = false;
        if matches!(history, History::Ordinary)
            && actor_id != "player"
            && !receipt.seed_not_live
            && let Some(grant) = anchor.availability.get(actor_id)
            && grant.served == source_seq
        {
            let mut own = utterances.clone().filter(|u| u.speaker_ref == actor_id);
            // A checkpoint cannot establish intra-event order. Never select
            // a supposed final question by sorting operation hashes.
            if let (Some(words), None) = (own.next(), own.next())
                && words.utterance_id.starts_with(&prefix)
            {
                recent_actions.push(communication_action(
                    &event_id,
                    source_seq,
                    grant.at_ms,
                    &serde_json::to_value(words).map_err(|_| Error::new("CORRUPT_STATE"))?,
                ));
                recent_action_receipts.push(receipt.clone());
                retain_action = true;
            } else if utterances.clone().next().is_none()
                && let Some((kind, result)) =
                    scheduled_plan_result(actor_id, grant, claims, witnessed_position, anchor)?
            {
                recent_actions.push(completed_action(
                    &event_id,
                    source_seq,
                    grant.at_ms,
                    kind,
                    result,
                ));
                recent_action_receipts.push(receipt.clone());
                retain_action = true;
            }
        }
        // Even a verbatim quotation of an assertion is only testimony.
        let handoffs = if !matches!(history, History::Standard)
            && candidates.is_empty()
            && !receipt.seed_not_live
        {
            outgoing_handoffs(anchor, actor_id, &fact_prefix, claims)?
        } else {
            Vec::new()
        };
        let retain_handoff = matches!(history, History::Ordinary) && !handoffs.is_empty();
        // The player's own words are presentation only. Neither the words
        // nor a historical handoff may release a pending response hold.
        if actor_id == "player"
            && !receipt.seed_not_live
            && let History::Scene(rows) = &mut history
        {
            // Listener claims are utterances, not authored position facts.
            let arrivals = if candidates.is_empty() {
                own_arrivals(anchor, &fact_prefix, claims)?
            } else {
                Vec::new()
            };
            if let Some(row) = scene::inherited_authored(
                &receipt,
                source_seq,
                utterances,
                handoffs.into_iter().chain(arrivals),
            ) {
                rows.push(row);
            }
        }
        let mut heard = false;
        let mut unordered_ties = BTreeSet::new();
        for claim in claims {
            let Some(index) = candidates
                .iter()
                .position(|utterance| claim == &utterance.exact_text)
            else {
                continue;
            };
            let utterance = candidates.remove(index);
            // A historical projection retains claim order, but for two equal
            // claims in ONE event it cannot order distinct channel/speaker
            // metadata. A hash-map key is not evidence of the parent order.
            if candidates.iter().any(|other| {
                other.exact_text == utterance.exact_text
                    && (other.channel != utterance.channel
                        || other.speaker_ref != utterance.speaker_ref)
            }) {
                unordered_ties.insert(utterance.exact_text.as_str());
            }
            view.received_messages.push(ProductMessage {
                intra_event_order_unknown: unordered_ties.contains(utterance.exact_text.as_str()),
                speaker_id: utterance.speaker_ref.clone(),
                channel: utterance.channel.clone(),
                text: utterance.exact_text.clone(),
                receipt: receipt.clone(),
            });
            heard = true;
        }
        if !candidates.is_empty() {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        if deliveries(&mut view, projection, &receipt, &payload)?
            || retain_action
            || retain_handoff
            || witnessed_position.is_some()
            // A pure discovery need not also contain a position or fact.
            // Keep the original witness, not an entry from the entity catalog.
            || claims.iter().any(|claim| {
                claim.as_str()
                    .and_then(|text| serde_json::from_str::<crate::OpenEntity>(text).ok())
                    .is_some_and(|entity| {
                        (entity.semantic_kind == "location"
                            || (player_entity_history && entity.semantic_kind == "artifact"
                                && !entity.label.trim().is_empty()))
                            && anchor.witnesses_entity(&receipt.receipt_id, actor_id, &entity.entity_id)
                    })
            })
            || projection
                .current_facts
                .values()
                .any(|f| projection.witnesses(&receipt.receipt_id, actor_id, f))
            || heard
        {
            scoped.push((receipt, payload));
        }
    }
    ordered.sort_by_key(|(event, _)| event.seq);
    for (event, observation) in ordered {
        let payload = crate::wire::parse_json_strict(observation.permitted_payload.as_bytes())?;
        let claims = payload["claims"]
            .as_array()
            .ok_or_else(|| Error::new("UNAUTHORIZED_SOURCE"))?;
        if payload["observer_id"] != actor_id || payload["source_event_ref"] != event.event_id {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        let source_refs = serde_json::from_value(payload["source_refs"].clone())
            .map_err(|_| Error::new("UNAUTHORIZED_SOURCE"))?;
        let receipt = ProductReceiptRef {
            observation_id: observation.observation_id,
            receipt_id: observation.source_receipt_refs[0].clone(),
            event_id: event.event_id.clone(),
            event_digest: event.event_digest.clone(),
            source_refs,
            seed_not_live: fixture.is_seed_event(event),
        };
        if event.actor_ref_or_none.as_deref() == Some(actor_id) && !receipt.seed_not_live {
            recent_action_receipts.push(receipt.clone());
        }
        let witnessed_position = current_position.is_some_and(|fact| {
            event.actor_ref_or_none.as_deref() == Some(actor_id)
                && claims.iter().any(|claim| {
                    claim
                        .as_str()
                        .and_then(|text| serde_json::from_str::<OpenFact>(text).ok())
                        .as_ref()
                        == Some(fact)
                })
        });
        if let Some(fact) = current_position.filter(|_| witnessed_position) {
            view.location_id = Some(fact.object.value.clone());
            view.location_receipt = Some(receipt.clone());
        }
        let mut heard = false;
        for change in event
            .normalized_changes
            .iter()
            .filter(|change| change.op == "utterance_record")
        {
            let utterance: OpenUtterance = serde_json::from_value(change.data.clone())
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            if !utterance.listener_refs.iter().any(|id| id == actor_id) {
                continue;
            }
            if !claims.iter().any(|claim| claim == &utterance.exact_text) {
                return Err(Error::new("UNAUTHORIZED_SOURCE"));
            }
            view.received_messages.push(ProductMessage {
                intra_event_order_unknown: false,
                speaker_id: utterance.speaker_ref,
                channel: utterance.channel,
                text: utterance.exact_text,
                receipt: receipt.clone(),
            });
            heard = true;
        }
        if deliveries(&mut view, projection, &receipt, &payload)?
            || witnessed_position
            || heard
            || event.actor_ref_or_none.as_deref() == Some(actor_id)
        {
            scoped.push((receipt, payload));
        }
    }
    view.recent_actions = recent_authorized_actions(
        events,
        fixture,
        actor_id,
        &authorized_event_ids,
        recent_actions,
    );
    let keep_from = recent_action_receipts.len().saturating_sub(8);
    view.recent_action_receipts = recent_action_receipts.into_iter().skip(keep_from).collect();
    if let Some(location) = &view.location_id {
        if let Some(entity) = projection.entities.get(location)
            && entity.semantic_kind == "location"
            && scoped
                .iter()
                .any(|(r, _)| projection.witnesses_entity(&r.receipt_id, actor_id, location))
        {
            view.witnessed_location_label = Some(entity.label.clone());
        }
        view.reachable_location_ids = fixture
            .routes()
            .iter()
            .filter(|(from, _)| location == from)
            .map(|(_, to)| (*to).to_owned())
            .collect();
    } else {
        view.blocked
            .push("OPEN_BLOCKED: current position has no verified actor receipt");
    }
    if let Some(scope) = view.location_id.as_deref() {
        view.effective_local_rules
            .extend(projection.local_rules.get(scope).cloned());
        let authorized = fixture.open_pack().authorized_source_refs(Some(actor_id));
        let location_entity = fixture.canonical_location(projection, scope);
        // Only applicability is structural. The model still judges the
        // record's conditions and exclusions. Do not expose legacy rulings
        // whose operation-level provenance cannot be recovered from the row.
        view.scoped_precedents = projection
            .precedents
            .values()
            .filter(|p| {
                p.scope_refs
                    .iter()
                    .any(|s| s == scope || Some(s.as_str()) == location_entity)
                    && !p.source_refs.is_empty()
                    && !p.evidence_refs.is_empty()
                    && p.source_refs
                        .iter()
                        .chain(&p.evidence_refs)
                        .all(|reference| {
                            authorized.contains(reference)
                                || scoped
                                    .iter()
                                    .any(|(receipt, _)| &receipt.receipt_id == reference)
                                || view
                                    .effective_local_rules
                                    .iter()
                                    .any(|rule| &rule.rule_id == reference)
                        })
            })
            .cloned()
            .collect();
    }
    Ok((view, scoped))
}

fn communication_action(event_id: &str, seq: u64, time: u64, data: &Value) -> Value {
    json!({
        "event_id": event_id,
        "event_seq": seq,
        "sim_time_ms": time,
        "kind": "COMMUNICATE",
        "status": "executed",
        "result": {
            "channel": data["channel"],
            "listener_refs": data["listener_refs"],
            "text": data["exact_text"],
            "reason_code": "COMMUNICATE_APPLIED",
        },
    })
}

fn wait_result(duration: &Value) -> (&'static str, Value) {
    (
        "WAIT",
        json!({"duration_ms": duration, "reason_code":"WAIT_APPLIED"}),
    )
}

fn move_result(destination: &Value) -> (&'static str, Value) {
    (
        "MOVE",
        json!({"destination_id": destination, "reason_code":"MOVE_APPLIED"}),
    )
}

// Called for an ordinary NPC's own last grant with no speech in its event.
// Never derive the action from a timer alone: idle also issues a wait receipt,
// and an ordinary effect can have the same due time as a short wait.
fn scheduled_plan_result(
    actor: &str,
    grant: &crate::open::opportunities::Availability,
    claims: &[Value],
    position: Option<&OpenFact>,
    anchor: &OpenProjection,
) -> Result<Option<(&'static str, Value)>> {
    let ([Value::String(claim)], Some(due)) = (claims, grant.due_ms) else {
        return Ok(None);
    };
    let Some(duration) = due.checked_sub(grant.at_ms).filter(|ms| *ms > 0) else {
        return Ok(None);
    };
    if let Some(fact) = position {
        // This must still be the witnessed typed arrival in both heads.
        // A seed, a consequence or a later position cannot stand in for it.
        if grant.not_before_ms == due
            && fact.predicate == "position_changed"
            && fact.qualifiers.contains_key("action_step")
            && !fact.qualifiers.contains_key("previous")
            && anchor.current_facts.get(&fact.fact_id) == Some(fact)
            && claim.as_bytes() == crate::canonical_json(&json!(fact))?
        {
            return Ok(Some(move_result(&json!(fact.object.value))));
        }
    } else if claim.as_bytes()
        == crate::canonical_json(&json!({
            "actor_ref": actor, "duration_ms": duration,
        }))?
    {
        return Ok(Some(wait_result(&json!(duration))));
    }
    Ok(None)
}

fn completed_action(event_id: &str, seq: u64, time: u64, kind: &str, result: Value) -> Value {
    json!({
        "event_id": event_id,
        "event_seq": seq,
        "sim_time_ms": time,
        "kind": kind,
        "status": "executed",
        "result": result,
    })
}

fn recent_authorized_actions(
    events: &[OpenAcceptedEvent],
    fixture: &ProductWorldFixture,
    actor_id: &str,
    authorized_event_ids: &BTreeSet<String>,
    mut actions: Vec<Value>,
) -> Vec<Value> {
    for event in events.iter().filter(|event| {
        event.actor_ref_or_none.as_deref() == Some(actor_id)
            && authorized_event_ids.contains(&event.event_id)
            && !fixture.is_seed_event(event)
    }) {
        for change in &event.normalized_changes {
            let kind = match change.op.as_str() {
                "action_wait" => Some(wait_result(&change.data["duration_ms"])),
                "utterance_record"
                    if change.data.get("speaker_ref").and_then(Value::as_str) == Some(actor_id) =>
                {
                    actions.push(communication_action(
                        &event.event_id,
                        event.seq,
                        event.sim_time_ms,
                        &change.data,
                    ));
                    continue;
                }
                "fact_assert" => match change.data.get("predicate").and_then(Value::as_str) {
                    Some(predicate) if change.data["qualifiers"]["previous"].is_string() => Some((
                        "CONSEQUENCE",
                        json!({
                            "subject": change.data["subject_ref"], "predicate": predicate,
                            "object": change.data["object"], "cause": change.data["qualifiers"]["cause"],
                            "world_event": change.data["qualifiers"]["world_event"], "reason_code":"FACT_REPLACED"
                        }),
                    )),
                    Some("position_changed") => Some(move_result(&change.data["object"]["value"])),
                    Some("ownership_transferred") => Some((
                        "TRANSFER",
                        json!({
                            "item_id": change.data.get("subject_ref").cloned().unwrap_or(Value::Null),
                            "recipient_id": change.data.get("object").and_then(|object| object.get("value")).cloned().unwrap_or(Value::Null),
                            "reason_code": "TRANSFER_APPLIED",
                        }),
                    )),
                    Some(predicate) if predicate != "position" => Some((
                        "INTERACT",
                        json!({
                            "target_id": change.data.get("subject_ref").cloned().unwrap_or(Value::Null),
                            "predicate": predicate,
                            "object": change.data.get("object").cloned().unwrap_or(Value::Null),
                            "reason_code": "INTERACT_APPLIED",
                        }),
                    )),
                    _ => None,
                },
                _ => None,
            };
            if let Some((kind, result)) = kind {
                actions.push(completed_action(
                    &event.event_id,
                    event.seq,
                    event.sim_time_ms,
                    kind,
                    result,
                ));
            }
        }
    }
    let keep_from = actions.len().saturating_sub(8);
    actions.into_iter().skip(keep_from).collect()
}

fn current_position_fact<'a>(
    projection: &'a OpenProjection,
    fixture: &ProductWorldFixture,
    actor_id: &str,
) -> Result<Option<&'a OpenFact>> {
    let mut positions = projection.current_facts.values().filter(|fact| {
        !fact.retired
            && fact.subject_ref == actor_id
            && matches!(fact.predicate.as_str(), "position" | "position_changed")
            && fact.object.kind == OpenObjectKind::Ref
            && (fixture.location_ids().contains(&fact.object.value.as_str())
                || (fact.qualifiers.contains_key("previous")
                    && projection
                        .entities
                        .get(&fact.object.value)
                        .is_some_and(|e| e.semantic_kind == "location")))
    });
    let result = positions.next();
    if positions.next().is_some() {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    Ok(result)
}

/// Call immediately before submitting a product speech or whisper, under the
/// session's serialized writer. OpenRuntime handles receipt audience scope.
pub fn validate_product_communication(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    speaker: &str,
    channel: &str,
    recipients: &[String],
) -> Result<()> {
    if !fixture.is_actor(speaker)
        || !matches!(channel, "speech" | "whisper")
        || recipients.is_empty()
    {
        return Err(Error::new("UNSUPPORTED"));
    }
    let projection = fixture.check_runtime(runtime)?;
    let speaker_position = current_position_fact(&projection, fixture, speaker)?
        .ok_or_else(|| Error::new("OPEN_BLOCKED"))?;
    let mut unique = BTreeSet::new();
    for recipient in recipients {
        if !fixture.is_actor(recipient) || recipient == speaker || !unique.insert(recipient) {
            return Err(Error::new("INVALID_PRODUCT_AUDIENCE"));
        }
        let position = current_position_fact(&projection, fixture, recipient)?
            .ok_or_else(|| Error::new("OPEN_BLOCKED"))?;
        if position.object != speaker_position.object {
            return Err(Error::new("PRODUCT_AUDIENCE_OUT_OF_RANGE"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod fork_observation_tests;
