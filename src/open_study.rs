//! Pure WP4a/WP4b study-material and gate validation.
//!
//! This module validates structure, hashes, provenance labels, and reference
//! graphs.  It cannot authenticate an external attestation and never performs
//! a model call or statistical inference.

use crate::open_execution::digest_value;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const STUDY_PROTOCOL_VERSION: &str = "r1.study/1.0";

const GATES: [&str; 9] = [
    "OFFLINE",
    "CAPABILITY",
    "A3_ACCESS",
    "G123_EXPLORE",
    "G4_MEASURE",
    "G4_VARIANCE",
    "WP5C",
    "A4_CONFIRM",
    "WP4B_CONFIRM",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyBlock {
    pub block_id: String,
    pub origin_run_id: String,
    pub common_initial_state_digest: String,
    pub future_stream_id: String,
    pub is_replay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyMaterial {
    pub material_id: String,
    pub content_digest: String,
    pub role: String,
    pub seen_for_tuning: bool,
    pub oracle_or_label_digest_ref: Option<String>,
    pub provenance: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyPrerequisite {
    pub gate_id: String,
    pub status: String,
    pub evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyParameters {
    pub exposure_protocol_ref: Option<String>,
    pub delay_protocol_ref: Option<String>,
    pub measurement_qualification_ref: Option<String>,
    pub variance_artifact_ref: Option<String>,
    pub primary_comparisons_ref: Option<String>,
    pub meaningful_effect_bounds_ref: Option<String>,
    pub guardrail_bounds_ref: Option<String>,
    pub sample_size_plan_ref: Option<String>,
    pub stopping_plan_ref: Option<String>,
}

impl StudyParameters {
    fn missing(&self) -> Vec<&'static str> {
        [
            (
                "exposure_protocol_ref",
                self.exposure_protocol_ref.is_none(),
            ),
            ("delay_protocol_ref", self.delay_protocol_ref.is_none()),
            (
                "measurement_qualification_ref",
                self.measurement_qualification_ref.is_none(),
            ),
            (
                "variance_artifact_ref",
                self.variance_artifact_ref.is_none(),
            ),
            (
                "primary_comparisons_ref",
                self.primary_comparisons_ref.is_none(),
            ),
            (
                "meaningful_effect_bounds_ref",
                self.meaningful_effect_bounds_ref.is_none(),
            ),
            ("guardrail_bounds_ref", self.guardrail_bounds_ref.is_none()),
            ("sample_size_plan_ref", self.sample_size_plan_ref.is_none()),
            ("stopping_plan_ref", self.stopping_plan_ref.is_none()),
        ]
        .into_iter()
        .filter_map(|(name, missing)| missing.then_some(name))
        .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyManifestV1 {
    pub protocol_version: String,
    pub study_id: String,
    pub purpose: String,
    pub execution_mode: String,
    pub material_role: String,
    pub implementation_sha: String,
    pub world_fixture_digest: String,
    pub prompt_digest: String,
    pub schema_digest: String,
    pub rubric_digest: String,
    pub primary_model_ref: Option<String>,
    pub second_model_ref: Option<String>,
    pub npc_ids: Vec<String>,
    pub location_ids: Vec<String>,
    pub focus_actor: String,
    pub blocks: Vec<StudyBlock>,
    pub mechanisms: Vec<String>,
    pub conditions: Vec<String>,
    pub timepoints: Vec<String>,
    pub budget_config_ref: Option<String>,
    pub materials: Vec<StudyMaterial>,
    pub prerequisites: Vec<StudyPrerequisite>,
    pub analysis_plan_ref: Option<String>,
    pub parameters: StudyParameters,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyTraceRow {
    pub trace_id: String,
    pub record_kind: String,
    pub block_id: String,
    pub trajectory_id: String,
    pub actor_id: String,
    pub mechanism: String,
    pub condition: String,
    pub timepoint: String,
    pub world_id: String,
    pub branch_id: String,
    pub common_initial_state_digest: String,
    pub parent_head_digest: String,
    pub event_refs: Vec<String>,
    #[serde(default)]
    pub all_event_refs: Vec<String>,
    #[serde(default)]
    pub opportunity_event_refs: Vec<String>,
    pub receipt_refs: Vec<String>,
    pub mind_update_refs: Vec<String>,
    pub measurement_branch_id: String,
    pub model_ref: Option<String>,
    pub request_ref: Option<String>,
    pub response_ref: Option<String>,
    pub exposure_deviations: Vec<String>,
    pub technical_failures: Vec<String>,
    pub missing_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlindRatingRow {
    pub rating_id: String,
    pub probe_id: String,
    pub trajectory_id: String,
    pub rater_id: String,
    pub rater_kind: String,
    pub rubric_digest: String,
    pub score_or_none: Option<String>,
    pub missing_reason: Option<String>,
    pub blind_packet_digest: String,
    pub adjudication_ref_or_none: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RatingAdjudication {
    pub adjudication_id: String,
    pub probe_id: String,
    pub rater_id: String,
    pub rater_kind: String,
    pub original_rating_refs: [String; 2],
    pub final_score: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyEvidenceRecord {
    pub evidence_id: String,
    pub origin: String,
    pub artifact_kind: String,
    pub payload: Value,
    pub content_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyTraceBundleV1 {
    pub protocol_version: String,
    pub study_id: String,
    pub traces: Vec<StudyTraceRow>,
    pub ratings: Vec<BlindRatingRow>,
    pub adjudications: Vec<RatingAdjudication>,
    pub evidence: Vec<StudyEvidenceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyGateResult {
    pub gate_id: String,
    pub status: String,
    pub evidence_refs: Vec<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyGateReport {
    pub protocol_version: String,
    pub study_id: String,
    pub schema_valid: bool,
    pub run_allowed: bool,
    pub gates: Vec<StudyGateResult>,
    pub uncovered_capabilities: Vec<String>,
    pub conclusion: String,
}

pub fn validate_study_plan(manifest: &StudyManifestV1) -> Result<StudyGateReport> {
    let mut issues = Vec::new();
    validate_manifest_shape(manifest, &mut issues)?;
    let mut gates = base_gates(manifest);
    if !manifest.materials.is_empty() {
        let mut by_digest: BTreeMap<&str, Vec<&StudyMaterial>> = BTreeMap::new();
        for material in &manifest.materials {
            by_digest
                .entry(material.content_digest.as_str())
                .or_default()
                .push(material);
            if material.role == "confirmation" && material.seen_for_tuning {
                issues.push("confirmation material was seen for tuning".into());
            }
            if material.provenance.is_empty() {
                issues.push(format!(
                    "material {} has no provenance",
                    material.material_id
                ));
            }
        }
        for materials in by_digest.values() {
            let has_exploration = materials.iter().any(|m| m.role == "exploration");
            let has_confirmation = materials.iter().any(|m| m.role == "confirmation");
            if has_exploration && has_confirmation {
                set_gate(
                    &mut gates,
                    "A4_CONFIRM",
                    "blocked",
                    "same content digest is used for exploration and confirmation",
                );
                issues.push("material digest pollution".into());
            }
        }
    }
    if manifest.blocks.iter().any(|block| block.is_replay) {
        set_gate(
            &mut gates,
            "A4_CONFIRM",
            "blocked",
            "replay block cannot count as a new independent block",
        );
    }
    if !manifest.parameters.missing().is_empty() && manifest.purpose != "mock_rehearsal" {
        set_gate(
            &mut gates,
            "G4_MEASURE",
            "blocked",
            "required measurement/analysis parameters are absent",
        );
        issues.push("missing required study parameters".into());
    }

    let mut report = StudyGateReport {
        protocol_version: STUDY_PROTOCOL_VERSION.into(),
        study_id: manifest.study_id.clone(),
        schema_valid: true,
        run_allowed: false,
        gates,
        uncovered_capabilities: vec![
            "full_multi_npc_autonomy_chain".into(),
            "mind_update_source_path".into(),
        ],
        conclusion: "BLOCKED".into(),
    };
    if manifest.execution_mode == "live" {
        for gate in &mut report.gates {
            if gate.gate_id == "A3_ACCESS"
                || gate.gate_id == "CAPABILITY"
                || gate.gate_id == "G123_EXPLORE"
                || gate.gate_id == "G4_MEASURE"
                || gate.gate_id == "G4_VARIANCE"
                || gate.gate_id == "A4_CONFIRM"
                || gate.gate_id == "WP4B_CONFIRM"
            {
                gate.status = "not_run".into();
                gate.reason =
                    Some("live evidence requires separate authorization/attestation".into());
            }
        }
        report.conclusion = "NOT_RUN_REQUIRES_SEPARATE_AUTHORIZATION".into();
        return Ok(report);
    }
    if manifest.purpose == "mock_rehearsal" && issues.is_empty() {
        report.run_allowed = true;
        report.conclusion = "MOCK_REHEARSAL_ONLY".into();
    } else if !issues.is_empty() {
        set_gate(
            &mut report.gates,
            "A4_CONFIRM",
            "blocked",
            &issues.join("; "),
        );
        report.conclusion = "BLOCKED".into();
    }
    Ok(report)
}

pub fn validate_trace_bundle(
    manifest: &StudyManifestV1,
    bundle: &StudyTraceBundleV1,
) -> Result<StudyGateReport> {
    let mut report = validate_study_plan(manifest)?;
    if bundle.protocol_version != STUDY_PROTOCOL_VERSION || bundle.study_id != manifest.study_id {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let blocks: BTreeMap<&str, &StudyBlock> = manifest
        .blocks
        .iter()
        .map(|block| (block.block_id.as_str(), block))
        .collect();
    let mut traces = BTreeSet::new();
    let mut evidence = BTreeMap::new();
    for record in &bundle.evidence {
        if record.evidence_id.is_empty()
            || evidence
                .insert(record.evidence_id.as_str(), record)
                .is_some()
            || !matches!(record.origin.as_str(), "mock" | "live")
            || !matches!(
                record.artifact_kind.as_str(),
                "event"
                    | "receipt"
                    | "mind_update"
                    | "checkpoint"
                    | "fork"
                    | "action_intent"
                    | "request"
                    | "call"
                    | "response"
                    | "replay"
                    | "model_response"
                    | "review"
            )
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if record.content_digest != digest_value(&record.payload)? {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        validate_evidence_payload(record)?;
    }
    for trace in &bundle.traces {
        if trace.trace_id.is_empty()
            || !traces.insert(trace.trace_id.as_str())
            || !blocks.contains_key(trace.block_id.as_str())
            || trace.measurement_branch_id == trace.branch_id
            || trace.actor_id.is_empty()
            || !manifest.npc_ids.contains(&trace.actor_id)
            || !manifest.mechanisms.contains(&trace.mechanism)
            || !manifest.conditions.contains(&trace.condition)
            || !manifest.timepoints.contains(&trace.timepoint)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if trace.record_kind != manifest.execution_mode {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if trace.common_initial_state_digest
            != blocks[trace.block_id.as_str()].common_initial_state_digest
            || trace.measurement_branch_id.is_empty()
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if trace.measurement_branch_id == trace.branch_id {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let mut trace_event_refs = trace.event_refs.clone();
        trace_event_refs.extend(trace.all_event_refs.iter().cloned());
        trace_event_refs.extend(trace.opportunity_event_refs.iter().cloned());
        trace_event_refs.sort();
        trace_event_refs.dedup();
        for ref_id in trace_event_refs
            .iter()
            .chain(trace.receipt_refs.iter())
            .chain(trace.mind_update_refs.iter())
        {
            let Some(record) = evidence.get(ref_id.as_str()) else {
                set_gate(
                    &mut report.gates,
                    "G4_MEASURE",
                    "blocked",
                    "trace references missing evidence",
                );
                continue;
            };
            if record.origin != trace.record_kind {
                set_gate(
                    &mut report.gates,
                    "G4_MEASURE",
                    "blocked",
                    "trace/evidence origin mismatch",
                );
            }
            let expected_kind = if trace_event_refs.iter().any(|id| id == ref_id) {
                "event"
            } else if trace.receipt_refs.iter().any(|id| id == ref_id) {
                "receipt"
            } else {
                "mind_update"
            };
            if record.artifact_kind != expected_kind {
                set_gate(
                    &mut report.gates,
                    "G4_MEASURE",
                    "blocked",
                    "trace reference artifact kind mismatch",
                );
            }
            if let Some(object) = record.payload.as_object() {
                if object.get("world_id").and_then(Value::as_str) != Some(trace.world_id.as_str())
                    || object.get("branch_id").and_then(Value::as_str)
                        != Some(trace.branch_id.as_str())
                {
                    set_gate(
                        &mut report.gates,
                        "G4_MEASURE",
                        "blocked",
                        "trace evidence world/branch mismatch",
                    );
                }
                if record.artifact_kind == "mind_update" {
                    let actor = object.get("actor_id").and_then(Value::as_str);
                    let source_receipts = object
                        .get("source_receipt_refs")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str);
                    for receipt_id in source_receipts {
                        let Some(receipt) = evidence.get(receipt_id) else {
                            set_gate(
                                &mut report.gates,
                                "G4_MEASURE",
                                "blocked",
                                "mind update source receipt is missing",
                            );
                            continue;
                        };
                        let receipt_object = receipt.payload.as_object();
                        if receipt.artifact_kind != "receipt"
                            || receipt.origin != trace.record_kind
                            || receipt_object
                                .and_then(|value| value.get("observer_id"))
                                .and_then(Value::as_str)
                                != actor
                            || receipt_object
                                .and_then(|value| value.get("world_id"))
                                .and_then(Value::as_str)
                                != Some(trace.world_id.as_str())
                            || receipt_object
                                .and_then(|value| value.get("branch_id"))
                                .and_then(Value::as_str)
                                != Some(trace.branch_id.as_str())
                        {
                            set_gate(
                                &mut report.gates,
                                "G4_MEASURE",
                                "blocked",
                                "mind update source receipt is not authorized for actor/world/branch",
                            );
                        }
                    }
                }
            }
        }
        for (reference, expected_kind) in [
            (trace.request_ref.as_deref(), "request"),
            (trace.response_ref.as_deref(), "response"),
        ] {
            if let Some(reference) = reference {
                match evidence.get(reference) {
                    Some(record) if record.artifact_kind == expected_kind => {}
                    _ => set_gate(
                        &mut report.gates,
                        "G4_MEASURE",
                        "blocked",
                        "trace request/response reference is not persisted",
                    ),
                }
            }
        }
    }
    validate_ratings(manifest, bundle, &mut report)?;
    if manifest.execution_mode == "live" {
        report.run_allowed = false;
        report.conclusion = "NOT_RUN_REQUIRES_SEPARATE_AUTHORIZATION".into();
    } else if report.gates.iter().any(|gate| gate.status == "blocked") {
        report.run_allowed = false;
        report.conclusion = "BLOCKED".into();
    } else if manifest.purpose == "mock_rehearsal" {
        report.run_allowed = true;
        report.conclusion = "MOCK_REHEARSAL_ONLY".into();
    }
    Ok(report)
}

fn validate_manifest_shape(manifest: &StudyManifestV1, issues: &mut Vec<String>) -> Result<()> {
    let expected_npcs: Vec<String> = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"]
        .into_iter()
        .map(String::from)
        .collect();
    if manifest.protocol_version != STUDY_PROTOCOL_VERSION
        || manifest.study_id.is_empty()
        || !matches!(
            manifest.purpose.as_str(),
            "mock_rehearsal" | "exploration_measurement" | "exploration_variance" | "confirmation"
        )
        || !matches!(manifest.execution_mode.as_str(), "mock" | "live")
        || !matches!(
            manifest.material_role.as_str(),
            "calibration" | "exploration" | "confirmation"
        )
        || manifest.npc_ids != expected_npcs
        || manifest.location_ids.len() != 3
        || manifest.location_ids.iter().any(String::is_empty)
        || manifest.location_ids.iter().collect::<BTreeSet<_>>().len() != 3
        || manifest.focus_actor != "npc-a"
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    for digest in [
        &manifest.implementation_sha,
        &manifest.world_fixture_digest,
        &manifest.prompt_digest,
        &manifest.schema_digest,
        &manifest.rubric_digest,
    ] {
        if !is_digest(digest) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    for model_ref in [&manifest.primary_model_ref, &manifest.second_model_ref] {
        if model_ref.as_deref().is_some_and(str::is_empty) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    if manifest
        .budget_config_ref
        .as_deref()
        .is_some_and(str::is_empty)
        || manifest
            .analysis_plan_ref
            .as_deref()
            .is_some_and(str::is_empty)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    require_members(
        &manifest.mechanisms,
        &["M0", "M1", "MP", "MF"],
        issues,
        "mechanisms",
    );
    require_members(
        &manifest.conditions,
        &["C0", "B", "H", "F", "S", "CU1", "CU8"],
        issues,
        "conditions",
    );
    require_members(
        &manifest.timepoints,
        &["BASE", "IMM", "D1", "D2", "RELOAD", "REINTERPRET"],
        issues,
        "timepoints",
    );
    if manifest.blocks.is_empty() || manifest.materials.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let mut ids = BTreeSet::new();
    let mut streams = BTreeSet::new();
    for block in &manifest.blocks {
        if block.block_id.is_empty()
            || !ids.insert(block.block_id.clone())
            || !is_digest(&block.common_initial_state_digest)
            || block.origin_run_id.is_empty()
            || block.future_stream_id.is_empty()
            || !streams.insert((block.origin_run_id.clone(), block.future_stream_id.clone()))
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    let mut material_ids = BTreeSet::new();
    for material in &manifest.materials {
        if !material_ids.insert(material.material_id.clone())
            || !is_digest(&material.content_digest)
            || !matches!(
                material.role.as_str(),
                "calibration" | "exploration" | "confirmation"
            )
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if let Some(label) = &material.oracle_or_label_digest_ref
            && !is_digest(label)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
    }
    let mut prereq_ids = BTreeSet::new();
    for prerequisite in &manifest.prerequisites {
        if !GATES.contains(&prerequisite.gate_id.as_str())
            || !prereq_ids.insert(prerequisite.gate_id.clone())
            || !matches!(
                prerequisite.status.as_str(),
                "met" | "blocked" | "not_run" | "inconclusive"
            )
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if prerequisite.status == "met" && prerequisite.evidence_refs.is_empty() {
            issues.push(format!(
                "gate {} is self-declared met without evidence refs",
                prerequisite.gate_id
            ));
        }
    }
    if manifest.execution_mode == "mock" && manifest.purpose != "mock_rehearsal" {
        issues.push("mock material cannot qualify as real measurement".into());
    }
    let parameter_refs = [
        &manifest.parameters.exposure_protocol_ref,
        &manifest.parameters.delay_protocol_ref,
        &manifest.parameters.measurement_qualification_ref,
        &manifest.parameters.variance_artifact_ref,
        &manifest.parameters.primary_comparisons_ref,
        &manifest.parameters.meaningful_effect_bounds_ref,
        &manifest.parameters.guardrail_bounds_ref,
        &manifest.parameters.sample_size_plan_ref,
        &manifest.parameters.stopping_plan_ref,
    ];
    if parameter_refs
        .iter()
        .any(|value| value.as_deref().is_some_and(str::is_empty))
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if issues
        .iter()
        .any(|issue| issue.contains("invalid or duplicate"))
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(())
}

fn validate_evidence_payload(record: &StudyEvidenceRecord) -> Result<()> {
    let object = record
        .payload
        .as_object()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
    match record.artifact_kind.as_str() {
        "event" => require_string_fields(object, &["world_id", "branch_id", "event_ref"]),
        "receipt" => require_string_fields(
            object,
            &["observer_id", "event_ref", "world_id", "branch_id"],
        ),
        "mind_update" => {
            require_string_fields(object, &["actor_id", "before_version", "after_version"])?;
            let refs = object
                .get("source_receipt_refs")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
            if refs.is_empty()
                || refs
                    .iter()
                    .any(|value| value.as_str().is_none_or(str::is_empty))
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            Ok(())
        }
        "checkpoint" => require_string_fields(object, &["state_digest", "parent_head_digest"]),
        "fork" => require_string_fields(
            object,
            &["branch_id", "source_checkpoint_id", "parent_head_digest"],
        ),
        "action_intent" => {
            require_string_fields(object, &["actor_id", "mechanism", "condition", "timepoint"])?;
            if object.get("intent").is_none() || object.get("execution").is_none() {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            Ok(())
        }
        "request" => require_string_fields(object, &["request_id", "job_id", "request_digest"]),
        "call" => require_string_fields(object, &["call_id", "request_ref", "job_id"]),
        "response" => require_string_fields(object, &["response_id", "request_ref", "event_ref"]),
        "replay" => {
            require_string_fields(object, &["replayed_head_digest", "committed_head_digest"])
        }
        _ => Ok(()),
    }
}

fn require_string_fields(object: &serde_json::Map<String, Value>, fields: &[&str]) -> Result<()> {
    if fields.iter().any(|field| {
        object
            .get(*field)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    }) {
        Err(Error::new("INVALID_SCHEMA"))
    } else {
        Ok(())
    }
}

fn validate_ratings(
    manifest: &StudyManifestV1,
    bundle: &StudyTraceBundleV1,
    report: &mut StudyGateReport,
) -> Result<()> {
    let mut ids = BTreeSet::new();
    let mut by_probe: BTreeMap<&str, Vec<&BlindRatingRow>> = BTreeMap::new();
    for rating in &bundle.ratings {
        if rating.rating_id.is_empty()
            || !ids.insert(rating.rating_id.as_str())
            || rating.probe_id.is_empty()
            || rating.trajectory_id.is_empty()
            || rating.rater_id.is_empty()
            || !matches!(rating.rater_kind.as_str(), "human" | "llm" | "mock")
            || !is_digest(&rating.rubric_digest)
            || !is_digest(&rating.blind_packet_digest)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        match &rating.score_or_none {
            Some(score) => validate_score(score)?,
            None if rating.missing_reason.as_deref().is_none_or(str::is_empty) => {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            None => {}
        }
        by_probe
            .entry(rating.probe_id.as_str())
            .or_default()
            .push(rating);
    }
    let mut adjudications = BTreeMap::new();
    for adjudication in &bundle.adjudications {
        if !adjudications
            .insert(adjudication.adjudication_id.as_str(), adjudication)
            .is_none()
            || !matches!(adjudication.rater_kind.as_str(), "human" | "mock")
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if adjudication.adjudication_id.is_empty()
            || adjudication.probe_id.is_empty()
            || adjudication.rater_id.is_empty()
            || adjudication.original_rating_refs[0] == adjudication.original_rating_refs[1]
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        validate_score(&adjudication.final_score)?;
    }
    for (probe, ratings) in by_probe {
        let human: Vec<_> = ratings.iter().filter(|r| r.rater_kind == "human").collect();
        let human_ids: BTreeSet<&str> = human
            .iter()
            .map(|rating| rating.rater_id.as_str())
            .collect();
        if human_ids.len() != human.len() {
            set_gate(
                &mut report.gates,
                "G4_MEASURE",
                "blocked",
                "two original ratings must have different human raters",
            );
        }
        if manifest.execution_mode == "live" && human.len() < 2 {
            set_gate(
                &mut report.gates,
                "G4_MEASURE",
                "blocked",
                "each live probe needs two independent human ratings",
            );
        }
        if human.len() >= 2 && human[0].score_or_none != human[1].score_or_none {
            let adjudication = human
                .iter()
                .find_map(|rating| rating.adjudication_ref_or_none.as_deref())
                .and_then(|id| adjudications.get(id));
            if adjudication.is_none_or(|item| {
                item.rater_id == human[0].rater_id
                    || item.rater_id == human[1].rater_id
                    || item.probe_id != probe
                    || item.original_rating_refs
                        != [human[0].rating_id.clone(), human[1].rating_id.clone()]
            }) {
                set_gate(
                    &mut report.gates,
                    "G4_MEASURE",
                    "blocked",
                    "conflicting ratings lack a distinct third adjudicator",
                );
            }
        }
        if manifest.execution_mode == "mock"
            && ratings
                .iter()
                .any(|rating| matches!(rating.rater_kind.as_str(), "human" | "llm"))
        {
            set_gate(
                &mut report.gates,
                "G4_MEASURE",
                "blocked",
                "mock traces cannot claim human or llm ratings",
            );
        } else if ratings.iter().any(|rating| rating.rater_kind == "llm") {
            set_gate(
                &mut report.gates,
                "G4_MEASURE",
                "blocked",
                "LLM ratings cannot substitute for independent human ratings",
            );
        } else if ratings.iter().any(|rating| rating.rater_kind == "mock") {
            set_gate(
                &mut report.gates,
                "G4_MEASURE",
                "met",
                "non-human ratings are rehearsal evidence only",
            );
        }
        let _ = probe;
    }
    for adjudication in adjudications.values() {
        let Some(original_a) = bundle
            .ratings
            .iter()
            .find(|rating| rating.rating_id == adjudication.original_rating_refs[0])
        else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        let Some(original_b) = bundle
            .ratings
            .iter()
            .find(|rating| rating.rating_id == adjudication.original_rating_refs[1])
        else {
            return Err(Error::new("INVALID_REFERENCE"));
        };
        if original_a.probe_id != adjudication.probe_id
            || original_b.probe_id != adjudication.probe_id
            || adjudication.rater_id == original_a.rater_id
            || adjudication.rater_id == original_b.rater_id
        {
            set_gate(
                &mut report.gates,
                "G4_MEASURE",
                "blocked",
                "adjudication does not preserve two original ratings and a distinct adjudicator",
            );
        }
    }
    Ok(())
}

fn base_gates(manifest: &StudyManifestV1) -> Vec<StudyGateResult> {
    GATES
        .into_iter()
        .map(|gate_id| {
            let supplied = manifest
                .prerequisites
                .iter()
                .find(|item| item.gate_id == gate_id);
            StudyGateResult {
                gate_id: gate_id.into(),
                status: supplied
                    .map(|item| item.status.clone())
                    .unwrap_or_else(|| "not_run".into()),
                evidence_refs: supplied
                    .map(|item| item.evidence_refs.clone())
                    .unwrap_or_default(),
                reason: None,
            }
        })
        .collect()
}

fn set_gate(gates: &mut [StudyGateResult], gate_id: &str, status: &str, reason: &str) {
    if let Some(gate) = gates.iter_mut().find(|gate| gate.gate_id == gate_id) {
        gate.status = status.into();
        gate.reason = Some(reason.into());
    }
}

fn require_members(values: &[String], expected: &[&str], issues: &mut Vec<String>, label: &str) {
    let allowed: BTreeSet<&str> = expected.iter().copied().collect();
    if values.len() != values.iter().collect::<BTreeSet<_>>().len()
        || values.iter().any(|value| !allowed.contains(value.as_str()))
    {
        issues.push(format!("invalid or duplicate {label} member"));
    }
    if expected
        .iter()
        .any(|value| !values.iter().any(|item| item == value))
    {
        issues.push(format!("missing {label} member"));
    }
}

fn is_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.as_bytes().iter().all(u8::is_ascii_hexdigit))
}

fn validate_score(score: &str) -> Result<()> {
    if score == "0" || score == "1" {
        return Ok(());
    }
    let Some(fraction) = score.strip_prefix("0.") else {
        return Err(Error::new("INVALID_SCHEMA"));
    };
    if fraction.is_empty()
        || fraction.ends_with('0')
        || !fraction.as_bytes().iter().all(u8::is_ascii_digit)
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(())
}
