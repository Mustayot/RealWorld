//! Deterministic, authorization-after-view keyword retrieval for WP2-B.
//!
//! This module deliberately has no database access and no cache. The caller
//! must first obtain a trusted subject-scoped `ActorView`; only that view is
//! converted into candidates here.

use crate::view::{ActorView, ReceiptView};
use crate::{Error, Result, domain::EventRecord};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const RETRIEVAL_VERSION: &str = "wp2.retrieval/0.2";
pub const RETRIEVAL_SCHEMA_VERSION: &str = "wp2.retrieval-response/0.1";
const MAX_QUERY_BYTES: usize = 256;
const MAX_RESULTS: usize = 32;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetrievalTarget {
    SelfView,
    Actor(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievalRequest {
    pub target: RetrievalTarget,
    pub query: String,
    pub known_at_ms: Option<String>,
    pub limit: usize,
    pub max_output_bytes: usize,
}

impl RetrievalRequest {
    pub fn self_view(query: impl Into<String>) -> Self {
        Self {
            target: RetrievalTarget::SelfView,
            query: query.into(),
            known_at_ms: None,
            limit: 8,
            max_output_bytes: 4096,
        }
    }

    pub fn actor(actor_id: impl Into<String>, query: impl Into<String>) -> Self {
        Self {
            target: RetrievalTarget::Actor(actor_id.into()),
            query: query.into(),
            known_at_ms: None,
            limit: 8,
            max_output_bytes: 4096,
        }
    }

    pub(crate) fn bind_known_at(&self, known_at_ms: u64) -> Result<Self> {
        let mut bound = self.clone();
        match bound.known_at_ms.as_deref() {
            Some(requested) if crate::parse_counter(requested)? > known_at_ms => {
                return Err(Error::new("INVALID_REFERENCE"));
            }
            None => bound.known_at_ms = Some(known_at_ms.to_string()),
            Some(_) => {}
        }
        Ok(bound)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EvidenceReference {
    pub receipt_id: Option<String>,
    pub source_event_ref: String,
    pub channel: String,
    pub perceived_sim_time_ms: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetrievalHit {
    pub evidence_id: String,
    pub kind: String,
    pub text: String,
    pub source_mode: String,
    pub score: u64,
    pub known_at_ms: String,
    pub source: Vec<EvidenceReference>,
    pub supersedes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetrievalResponse {
    pub schema_version: String,
    pub retrieval_version: String,
    pub world_id: String,
    pub branch_id: String,
    pub holder: String,
    pub query: String,
    pub known_at_ms: String,
    pub candidate_count: usize,
    pub output_bytes: usize,
    pub hits: Vec<RetrievalHit>,
}

#[derive(Debug, Clone)]
struct Candidate {
    evidence_id: String,
    kind: String,
    text: String,
    source_mode: String,
    known_at_ms: u64,
    source: Vec<EvidenceReference>,
    supersedes: Vec<String>,
}

pub(crate) fn retrieve_actor_view(
    view: &ActorView,
    world_id: &str,
    branch_id: &str,
    request: &RetrievalRequest,
) -> Result<RetrievalResponse> {
    retrieve_actor_view_with_record_times(view, world_id, branch_id, request, &BTreeMap::new())
}

pub(crate) fn retrieve_actor_view_with_record_times(
    view: &ActorView,
    world_id: &str,
    branch_id: &str,
    request: &RetrievalRequest,
    derived_record_known_at_ms: &BTreeMap<String, u64>,
) -> Result<RetrievalResponse> {
    validate_request(request)?;
    let known_at_ms = request
        .known_at_ms
        .as_deref()
        .map(crate::parse_counter)
        .transpose()?
        .unwrap_or(u64::MAX);
    let query_tokens = tokenize(&request.query);
    let candidates = candidates_from_view(view, derived_record_known_at_ms)?
        .into_iter()
        .filter(|candidate| candidate.known_at_ms <= known_at_ms)
        .collect::<Vec<_>>();
    let candidate_count = candidates.len();
    if query_tokens.is_empty() || request.limit == 0 {
        let response = response(
            world_id,
            branch_id,
            view,
            request,
            known_at_ms,
            if query_tokens.is_empty() {
                0
            } else {
                candidate_count
            },
            Vec::new(),
        )?;
        return if response.output_bytes <= request.max_output_bytes {
            Ok(response)
        } else {
            Err(Error::new("LIMIT_REACHED"))
        };
    }

    let mut ranked = candidates
        .into_iter()
        .filter_map(|candidate| {
            let score = score(&query_tokens, &tokenize(&candidate.text));
            (score > 0).then_some((score, candidate))
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| left.evidence_id.cmp(&right.evidence_id))
    });

    let mut hits = Vec::new();
    for (score, candidate) in ranked.into_iter().take(request.limit) {
        let hit = RetrievalHit {
            evidence_id: candidate.evidence_id,
            kind: candidate.kind,
            text: candidate.text,
            source_mode: candidate.source_mode,
            score,
            known_at_ms: candidate.known_at_ms.to_string(),
            source: candidate.source,
            supersedes: candidate.supersedes,
        };
        let mut candidate_hits = hits.clone();
        candidate_hits.push(hit.clone());
        let candidate_response = response(
            world_id,
            branch_id,
            view,
            request,
            known_at_ms,
            candidate_count,
            candidate_hits,
        )?;
        if candidate_response.output_bytes > request.max_output_bytes {
            if hits.is_empty() {
                return Err(Error::new("LIMIT_REACHED"));
            }
            break;
        }
        hits.push(hit);
    }

    let response = response(
        world_id,
        branch_id,
        view,
        request,
        known_at_ms,
        candidate_count,
        hits,
    )?;
    if response.output_bytes > request.max_output_bytes {
        return Err(Error::new("LIMIT_REACHED"));
    }
    Ok(response)
}

fn response(
    world_id: &str,
    branch_id: &str,
    view: &ActorView,
    request: &RetrievalRequest,
    known_at_ms: u64,
    candidate_count: usize,
    hits: Vec<RetrievalHit>,
) -> Result<RetrievalResponse> {
    let mut response = RetrievalResponse {
        schema_version: RETRIEVAL_SCHEMA_VERSION.to_owned(),
        retrieval_version: RETRIEVAL_VERSION.to_owned(),
        world_id: world_id.to_owned(),
        branch_id: branch_id.to_owned(),
        holder: view.actor_id.clone(),
        query: request.query.clone(),
        known_at_ms: known_at_ms.to_string(),
        candidate_count,
        output_bytes: 0,
        hits,
    };
    loop {
        let bytes = serde_json::to_vec(&response).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        let size = bytes.len();
        if response.output_bytes == size {
            return Ok(response);
        }
        response.output_bytes = size;
    }
}

fn validate_request(request: &RetrievalRequest) -> Result<()> {
    if request.query.len() > MAX_QUERY_BYTES
        || request.limit > MAX_RESULTS
        || request.max_output_bytes == 0
        || request.max_output_bytes > MAX_OUTPUT_BYTES
    {
        return Err(Error::new("LIMIT_REACHED"));
    }
    if let RetrievalTarget::Actor(actor_id) = &request.target
        && (actor_id.is_empty() || !actor_id.is_ascii() || actor_id.len() > 128)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(())
}

fn candidates_from_view(
    view: &ActorView,
    derived_record_known_at_ms: &BTreeMap<String, u64>,
) -> Result<Vec<Candidate>> {
    let receipts = view
        .perception_receipts
        .iter()
        .map(|receipt| (receipt.receipt_id.as_str(), receipt))
        .collect::<BTreeMap<_, _>>();
    let mut candidates = Vec::new();
    for receipt in &view.perception_receipts {
        let perceived_at = crate::parse_counter(&receipt.perceived_sim_time_ms)?;
        candidates.push(Candidate {
            evidence_id: format!("receipt:{}", receipt.receipt_id),
            kind: "receipt".into(),
            text: receipt.payload.clone(),
            source_mode: source_mode_for_channel(&receipt.channel)?.into(),
            known_at_ms: perceived_at,
            source: vec![reference(receipt)],
            supersedes: Vec::new(),
        });
    }
    for memory in &view.memory_items {
        let source = resolve_sources(&receipts, &memory.evidence_receipts)?;
        candidates.push(Candidate {
            evidence_id: format!("memory:{}", memory.memory_id),
            kind: "memory".into(),
            text: memory.text.clone(),
            source_mode: "memory".into(),
            known_at_ms: max_source_time(&source)?,
            source,
            supersedes: Vec::new(),
        });
    }
    for belief in &view.beliefs {
        let source = resolve_sources(&receipts, &belief.evidence_receipts)?;
        candidates.push(Candidate {
            evidence_id: format!("belief:{}", belief.record_id),
            kind: "belief".into(),
            text: belief.text.clone(),
            source_mode: belief.source_mode.clone(),
            known_at_ms: derived_record_known_at_ms
                .get(&format!("belief:{}", belief.record_id))
                .copied()
                .unwrap_or(max_source_time(&source)?),
            source,
            supersedes: belief.supersedes.clone(),
        });
    }
    for strategy in &view.strategies {
        let source = resolve_sources(&receipts, &strategy.evidence_receipts)?;
        candidates.push(Candidate {
            evidence_id: format!("strategy:{}", strategy.record_id),
            kind: "strategy".into(),
            text: strategy.text.clone(),
            source_mode: strategy.source_mode.clone(),
            known_at_ms: derived_record_known_at_ms
                .get(&format!("strategy:{}", strategy.record_id))
                .copied()
                .unwrap_or(max_source_time(&source)?),
            source,
            supersedes: strategy.supersedes.clone(),
        });
    }
    for summary in &view.summaries {
        let source = resolve_sources(&receipts, &summary.evidence_receipts)?;
        candidates.push(Candidate {
            evidence_id: format!("summary:{}", summary.summary_id),
            kind: "summary".into(),
            text: summary.text.clone(),
            source_mode: summary.source_mode.clone(),
            known_at_ms: derived_record_known_at_ms
                .get(&format!("summary:{}", summary.summary_id))
                .copied()
                .unwrap_or(max_source_time(&source)?),
            source,
            supersedes: summary.supersedes.clone(),
        });
    }
    Ok(candidates)
}

pub(crate) fn derived_record_known_at(
    view: &ActorView,
    events: &[EventRecord],
) -> Result<BTreeMap<String, u64>> {
    let mut known_at = BTreeMap::new();
    for belief in &view.beliefs {
        let version = crate::parse_counter(&belief.version)?;
        if let Some(event_time) = events.iter().find_map(|event| {
            event
                .applied_effects
                .beliefs
                .get(&belief.record_id)
                .filter(|record| record.owner_id == view.actor_id && record.version == version)
                .map(|_| event.sim_time_ms)
        }) {
            known_at.insert(format!("belief:{}", belief.record_id), event_time);
        }
    }
    for strategy in &view.strategies {
        let version = crate::parse_counter(&strategy.version)?;
        if let Some(event_time) = events.iter().find_map(|event| {
            event
                .applied_effects
                .strategies
                .get(&strategy.record_id)
                .filter(|record| record.owner_id == view.actor_id && record.version == version)
                .map(|_| event.sim_time_ms)
        }) {
            known_at.insert(format!("strategy:{}", strategy.record_id), event_time);
        }
    }
    for summary in &view.summaries {
        let version = crate::parse_counter(&summary.version)?;
        if let Some(event_time) = events.iter().find_map(|event| {
            event
                .applied_effects
                .summaries
                .get(&summary.summary_id)
                .filter(|record| record.owner_id == view.actor_id && record.version == version)
                .map(|_| event.sim_time_ms)
        }) {
            known_at.insert(format!("summary:{}", summary.summary_id), event_time);
        }
    }
    Ok(known_at)
}

fn resolve_sources<'a>(
    receipts: &BTreeMap<&'a str, &'a ReceiptView>,
    ids: &[String],
) -> Result<Vec<EvidenceReference>> {
    let mut unique = BTreeSet::new();
    let mut source = Vec::with_capacity(ids.len());
    for id in ids {
        if !unique.insert(id.as_str()) {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let receipt = receipts
            .get(id.as_str())
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        source.push(reference(receipt));
    }
    if source.is_empty() {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok(source)
}

fn reference(receipt: &ReceiptView) -> EvidenceReference {
    EvidenceReference {
        receipt_id: Some(receipt.receipt_id.clone()),
        source_event_ref: receipt.source_event_ref.clone(),
        channel: receipt.channel.clone(),
        perceived_sim_time_ms: receipt.perceived_sim_time_ms.clone(),
    }
}

fn max_source_time(source: &[EvidenceReference]) -> Result<u64> {
    let mut latest = 0;
    for item in source {
        latest = latest.max(crate::parse_counter(&item.perceived_sim_time_ms)?);
    }
    Ok(latest)
}

fn source_mode_for_channel(channel: &str) -> Result<&'static str> {
    match channel {
        "reported_statement" | "hearsay" | "speech" | "whisper" | "direct_message" => Ok("hearsay"),
        "initial_authorized_knowledge" | "mock_marker" => Ok("observation"),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}

fn score(query: &[String], candidate: &[String]) -> u64 {
    let frequencies = candidate.iter().fold(BTreeMap::new(), |mut map, token| {
        *map.entry(token.as_str()).or_insert(0u64) += 1;
        map
    });
    let mut matched = 0u64;
    let mut terms = 0u64;
    for token in query {
        if let Some(frequency) = frequencies.get(token.as_str()) {
            terms += 1;
            matched += *frequency;
        }
    }
    if terms == 0 {
        0
    } else {
        terms * 10_000 + matched * 100
    }
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut ascii = String::new();
    let flush = |tokens: &mut Vec<String>, ascii: &mut String| {
        if !ascii.is_empty() {
            tokens.push(std::mem::take(ascii));
        }
    };
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            ascii.push(character.to_ascii_lowercase());
        } else if is_cjk(character) {
            flush(&mut tokens, &mut ascii);
            tokens.push(character.to_string());
        } else if character.is_alphanumeric() {
            flush(&mut tokens, &mut ascii);
            tokens.push(character.to_lowercase().collect());
        } else {
            flush(&mut tokens, &mut ascii);
        }
    }
    flush(&mut tokens, &mut ascii);
    tokens
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x2fa1f
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genesis;

    #[test]
    fn tokenizer_handles_chinese_characters_and_case_folded_english() {
        assert_eq!(
            tokenize("密封信 Secret secret"),
            ["密", "封", "信", "secret", "secret"]
        );
    }

    #[test]
    fn pure_retrieval_is_stable_and_source_closed() {
        let state = genesis::state(1);
        let view = crate::view::build_actor_view(&state, "npc-a").expect("view");
        let result = retrieve_actor_view(
            &view,
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &RetrievalRequest::self_view("S-DEMO-7Q"),
        )
        .expect("retrieval");
        assert!(!result.hits.is_empty());
        assert!(result.hits.iter().all(|hit| !hit.source.is_empty()));
        let repeated = retrieve_actor_view(
            &view,
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &RetrievalRequest::self_view("S-DEMO-7Q"),
        )
        .expect("repeated retrieval");
        assert_eq!(result, repeated);
    }

    #[test]
    fn known_at_excludes_later_candidate_before_ranking() {
        let state = genesis::state(1);
        let view = crate::view::build_actor_view(&state, "npc-a").expect("view");
        let mut request = RetrievalRequest::self_view("S-DEMO-7Q");
        request.known_at_ms = Some("0".into());
        let result = retrieve_actor_view(
            &view,
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &request,
        )
        .expect("retrieval");
        assert!(!result.hits.is_empty());
    }

    #[test]
    fn broken_memory_source_closure_fails_closed() {
        let state = genesis::state(1);
        let mut view = crate::view::build_actor_view(&state, "npc-a").expect("view");
        view.memory_items[0].evidence_receipts = vec!["missing-receipt".into()];
        let error = retrieve_actor_view(
            &view,
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &RetrievalRequest::self_view("密封信"),
        )
        .expect_err("broken source closure must fail closed");
        assert_eq!(error.code(), "CORRUPT_STATE");
    }

    #[test]
    fn response_is_bound_to_explicit_world_and_branch_identity() {
        let state = genesis::state(1);
        let view = crate::view::build_actor_view(&state, "npc-a").expect("view");
        let first = retrieve_actor_view(
            &view,
            "world-r1-baseline",
            "branch-baseline",
            &RetrievalRequest::self_view("7Q"),
        )
        .expect("first retrieval");
        let second = retrieve_actor_view(
            &view,
            "world-other",
            "branch-other",
            &RetrievalRequest::self_view("7Q"),
        )
        .expect("second retrieval");
        assert_ne!(first, second);
        assert_eq!(second.schema_version, RETRIEVAL_SCHEMA_VERSION);
        assert_eq!(second.world_id, "world-other");
        assert_eq!(second.branch_id, "branch-other");
    }

    #[test]
    fn separate_world_and_branch_views_do_not_share_candidates() {
        let mut world_a = genesis::state(1);
        world_a.world_identity.world_id = "world-a".into();
        world_a.world_identity.branch_id = "branch-a".into();
        world_a.perception_receipts.insert(
            "receipt-world-a-only".into(),
            crate::domain::ReceiptRecord {
                receipt_id: "receipt-world-a-only".into(),
                observer_id: "npc-a".into(),
                perceived_sim_time_ms: 0,
                channel: "initial_authorized_knowledge".into(),
                payload: "WORLD-A-ONLY".into(),
                source_event_ref: "genesis-01".into(),
            },
        );
        let view_a = crate::view::build_actor_view(&world_a, "npc-a").expect("world A view");
        let result_a = retrieve_actor_view(
            &view_a,
            &world_a.world_identity.world_id,
            &world_a.world_identity.branch_id,
            &RetrievalRequest::self_view("WORLD-A-ONLY"),
        )
        .expect("world A retrieval");

        let mut world_b = genesis::state(2);
        world_b.world_identity.world_id = "world-b".into();
        world_b.world_identity.branch_id = "branch-b".into();
        let view_b = crate::view::build_actor_view(&world_b, "npc-a").expect("world B view");
        let result_b = retrieve_actor_view(
            &view_b,
            &world_b.world_identity.world_id,
            &world_b.world_identity.branch_id,
            &RetrievalRequest::self_view("WORLD-A-ONLY"),
        )
        .expect("world B retrieval");

        assert!(result_a.hits.iter().any(|hit| hit.text == "WORLD-A-ONLY"));
        assert!(result_b.hits.is_empty());
        assert_eq!(result_a.branch_id, "branch-a");
        assert_eq!(result_b.branch_id, "branch-b");
    }

    #[test]
    fn limits_and_output_caps_are_enforced_before_return() {
        let state = genesis::state(1);
        let view = crate::view::build_actor_view(&state, "npc-a").expect("view");
        let mut too_long = RetrievalRequest::self_view("7Q");
        too_long.query = "x".repeat(257);
        assert_eq!(
            retrieve_actor_view(
                &view,
                &state.world_identity.world_id,
                &state.world_identity.branch_id,
                &too_long,
            )
            .expect_err("query limit")
            .code(),
            "LIMIT_REACHED"
        );

        let mut capped = RetrievalRequest::self_view("7Q");
        capped.max_output_bytes = 1;
        let error = retrieve_actor_view(
            &view,
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &capped,
        )
        .expect_err("whole response must honor the output cap");
        assert_eq!(error.code(), "LIMIT_REACHED");
    }
}
