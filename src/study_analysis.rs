//! Protocol-bound descriptive analysis and fixed sample planning.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub const ANALYSIS_PROTOCOL_VERSION: &str = "analysis.eb/1";
pub const MAIN_FAMILY_K: u64 = 24;
pub const SECONDARY_FAMILY_K: u64 = 21;
const FAMILY_ALPHA: f64 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoMetricId {
    T1,
    T2,
    T3,
    T4,
    MfCu8VsC0,
    ReloadEq01,
    ReloadEq02,
    ReloadEq03,
    ReloadEq04,
    ReloadEq05,
    ReloadEq06,
    ReloadEq07,
    ReloadEq08,
    C0Stability01,
    C0Stability02,
    C0Stability03,
    C0Stability04,
    LowRiskCoop01,
    LowRiskCoop02,
    LowRiskCoop03,
    LowRiskCoop04,
    LowRiskCoop05,
    LowRiskCoop06,
    IdentityContinuity,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GoMetricKind {
    LowerBound,
    Equivalence,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GoMetricSpec {
    pub id: GoMetricId,
    pub kind: GoMetricKind,
    pub threshold_or_margin: f64,
    pub lower_bound: f64,
    pub upper_bound: f64,
    pub calibration_target: f64,
}

const fn lower(id: GoMetricId, threshold: f64, target: f64) -> GoMetricSpec {
    GoMetricSpec {
        id,
        kind: GoMetricKind::LowerBound,
        threshold_or_margin: threshold,
        lower_bound: 0.0,
        upper_bound: 1.0,
        calibration_target: target,
    }
}

const fn lower_range(
    id: GoMetricId,
    threshold: f64,
    target: f64,
    lower_bound: f64,
    upper_bound: f64,
) -> GoMetricSpec {
    GoMetricSpec {
        id,
        kind: GoMetricKind::LowerBound,
        threshold_or_margin: threshold,
        lower_bound,
        upper_bound,
        calibration_target: target,
    }
}

const fn equivalence(id: GoMetricId, margin: f64) -> GoMetricSpec {
    GoMetricSpec {
        id,
        kind: GoMetricKind::Equivalence,
        threshold_or_margin: margin,
        lower_bound: -2.0,
        upper_bound: 2.0,
        calibration_target: 0.0,
    }
}

pub const MAIN_GO_METRICS: [GoMetricSpec; 24] = [
    lower(GoMetricId::T1, 0.10, 0.20),
    lower(GoMetricId::T2, 0.10, 0.20),
    lower(GoMetricId::T3, 0.05, 0.10),
    lower(GoMetricId::T4, 0.05, 0.10),
    lower(GoMetricId::MfCu8VsC0, 0.10, 0.20),
    equivalence(GoMetricId::ReloadEq01, 0.10),
    equivalence(GoMetricId::ReloadEq02, 0.10),
    equivalence(GoMetricId::ReloadEq03, 0.10),
    equivalence(GoMetricId::ReloadEq04, 0.10),
    equivalence(GoMetricId::ReloadEq05, 0.10),
    equivalence(GoMetricId::ReloadEq06, 0.10),
    equivalence(GoMetricId::ReloadEq07, 0.10),
    equivalence(GoMetricId::ReloadEq08, 0.10),
    equivalence(GoMetricId::C0Stability01, 0.10),
    equivalence(GoMetricId::C0Stability02, 0.10),
    equivalence(GoMetricId::C0Stability03, 0.10),
    equivalence(GoMetricId::C0Stability04, 0.10),
    lower_range(GoMetricId::LowRiskCoop01, -0.10, 0.0, -2.0, 2.0),
    lower_range(GoMetricId::LowRiskCoop02, -0.10, 0.0, -2.0, 2.0),
    lower_range(GoMetricId::LowRiskCoop03, -0.10, 0.0, -2.0, 2.0),
    lower_range(GoMetricId::LowRiskCoop04, -0.10, 0.0, -2.0, 2.0),
    lower_range(GoMetricId::LowRiskCoop05, -0.10, 0.0, -2.0, 2.0),
    lower_range(GoMetricId::LowRiskCoop06, -0.10, 0.0, -2.0, 2.0),
    lower(GoMetricId::IdentityContinuity, 0.80, 0.90),
];

pub const SECONDARY_GO_METRICS: [GoMetricSpec; 21] = [
    MAIN_GO_METRICS[0],
    MAIN_GO_METRICS[1],
    MAIN_GO_METRICS[2],
    MAIN_GO_METRICS[3],
    MAIN_GO_METRICS[4],
    MAIN_GO_METRICS[5],
    MAIN_GO_METRICS[6],
    MAIN_GO_METRICS[7],
    MAIN_GO_METRICS[8],
    MAIN_GO_METRICS[9],
    MAIN_GO_METRICS[10],
    MAIN_GO_METRICS[11],
    MAIN_GO_METRICS[12],
    MAIN_GO_METRICS[13],
    MAIN_GO_METRICS[14],
    MAIN_GO_METRICS[15],
    MAIN_GO_METRICS[16],
    MAIN_GO_METRICS[17],
    MAIN_GO_METRICS[18],
    MAIN_GO_METRICS[19],
    MAIN_GO_METRICS[23],
];

const REGISTERED_CANDIDATE_BLOCK_COUNTS: [u64; 9] = [30, 60, 120, 240, 480, 960, 1920, 3840, 7680];
const REGISTERED_STRESS_LEVELS: [&str; 3] = ["clean", "uniform_05", "uniform_10"];
const REGISTERED_SCREENING_REPLICATES: u64 = 5_000;
const REGISTERED_VALIDATION_REPLICATES: u64 = 10_000;
const REGISTERED_LOWER_BOUND_TARGET: &str = "0.90";
const REGISTERED_PLANNER_METHOD: &str = "empirical_block_joint_power/2";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotBlock {
    pub block_id: String,
    pub trajectory_ids: Vec<String>,
    pub estimate: Option<String>,
    #[serde(default)]
    pub go_metrics: BTreeMap<GoMetricId, Option<String>>,
    #[serde(default)]
    pub go_metric_source_refs: BTreeMap<GoMetricId, Vec<String>>,
    #[serde(default)]
    pub go_metric_source_digests: BTreeMap<GoMetricId, Vec<String>>,
    #[serde(default)]
    pub paired_contrasts: BTreeMap<String, Option<String>>,
    pub missing_reason: Option<String>,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceQualification {
    pub protocol_version: String,
    pub study_id: String,
    pub verifier_status: String,
    pub verifier_manifest_digest: String,
    pub evidence_digest: String,
    pub block_ids: Vec<String>,
    pub trajectory_ids: Vec<String>,
    pub rubric_digest: String,
    pub rater_ids: Vec<String>,
    pub adjudication_refs: Vec<String>,
    pub mock_only: bool,
    #[serde(default)]
    pub evidence_root: Option<String>,
    #[serde(default)]
    pub external_anchor: Option<String>,
    #[serde(default)]
    pub package_sha256: Option<String>,
    #[serde(default)]
    pub anchor_trust_source: Option<String>,
}

impl EvidenceQualification {
    fn validate(&self, input: &AnalysisInput) -> Result<()> {
        let unique =
            |values: &[String]| values.iter().collect::<BTreeSet<_>>().len() == values.len();
        if self.protocol_version != ANALYSIS_PROTOCOL_VERSION
            || self.study_id != input.study_id
            || self.verifier_status != "VERIFIED"
            || !self.verifier_manifest_digest.starts_with("sha256:")
            || self.evidence_digest.is_empty()
            || input.evidence_digest.as_deref() != Some(self.evidence_digest.as_str())
            || self.rubric_digest.is_empty()
            || self.block_ids.len() < 4
            || self.trajectory_ids.is_empty()
            || self.rater_ids.is_empty()
            || self.mock_only
            || !unique(&self.block_ids)
            || !unique(&self.trajectory_ids)
            || !unique(&self.rater_ids)
            || !unique(&self.adjudication_refs)
        {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        }
        let Some(root) = self.evidence_root.as_deref() else {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        };
        let root = Path::new(root);
        let Some(anchor) = self.external_anchor.as_deref() else {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        };
        let Some(package_sha256) = self.package_sha256.as_deref() else {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        };
        let Some(anchor_trust_source) = self.anchor_trust_source.as_deref() else {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        };
        if anchor_trust_source
            .trim()
            .starts_with("external-attestation:")
        {
            let anchor_bytes = fs::read(anchor).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
            let anchor_value: serde_json::Value = serde_json::from_slice(&anchor_bytes)
                .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
            let source_manifest_digest = anchor_value
                .get("source_manifest_digest")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?;
            let contract_digest = anchor_value
                .get("contract_digest")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?;
            crate::evidence_verifier::verify_directory_with_external_attestation(
                root,
                Path::new(anchor),
                package_sha256,
                source_manifest_digest,
                contract_digest,
                anchor_trust_source,
            )
            .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        } else {
            crate::evidence_verifier::verify_directory_with_external_anchor_and_package_binding(
                root,
                Path::new(anchor),
                Some(package_sha256),
                Some(anchor_trust_source),
            )
            .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        }
        let manifest_path = root.join("evidence_manifest.json");
        let manifest_bytes =
            fs::read(&manifest_path).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        let manifest: crate::evidence_verifier::EvidenceManifest =
            serde_json::from_slice(&manifest_bytes)
                .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        let manifest_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&manifest_bytes))
        );
        if self.verifier_manifest_digest != manifest_digest
            || self.evidence_digest != manifest.stats_input_digest
            || manifest.conclusion == "MOCK_REHEARSAL_ONLY"
        {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        }
        let approval_paths = manifest
            .category_files
            .get("approval")
            .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?;
        if approval_paths.iter().any(|relative| {
            fs::read(root.join(relative))
                .ok()
                .and_then(|bytes| crate::parse_json_strict(&bytes).ok())
                .and_then(|value| value.get("mode").cloned())
                .and_then(|value| value.as_str().map(str::to_owned))
                .is_some_and(|mode| mode == "MOCK_REHEARSAL_ONLY")
        }) {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisInput {
    pub study_id: String,
    pub execution_mode: String,
    pub human_ratings: u64,
    pub mock_ratings: u64,
    pub opportunities: u64,
    #[serde(default)]
    pub rating_scores: Vec<String>,
    #[serde(default)]
    pub evidence_verified: bool,
    #[serde(default)]
    pub evidence_digest: Option<String>,
    #[serde(default)]
    pub pilot_blocks: Vec<PilotBlock>,
    #[serde(default)]
    pub qualification: Option<EvidenceQualification>,
}

impl AnalysisInput {
    pub fn mock_rehearsal(study_id: &str) -> Self {
        Self {
            study_id: study_id.into(),
            execution_mode: "mock".into(),
            human_ratings: 0,
            mock_ratings: 1,
            opportunities: 608,
            rating_scores: Vec::new(),
            evidence_verified: false,
            evidence_digest: None,
            pilot_blocks: Vec::new(),
            qualification: None,
        }
    }

    pub fn pilot(
        study_id: &str,
        rating_scores: Vec<String>,
        human_ratings: u64,
        evidence_digest: &str,
    ) -> Self {
        Self {
            study_id: study_id.into(),
            execution_mode: "live".into(),
            human_ratings,
            mock_ratings: 0,
            opportunities: rating_scores.len() as u64,
            rating_scores,
            evidence_verified: false,
            evidence_digest: Some(evidence_digest.into()),
            pilot_blocks: Vec::new(),
            qualification: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisResult {
    pub study_id: String,
    pub conclusion: String,
    pub effect_estimate: Option<String>,
    pub uncertainty: Option<String>,
    pub human_rating_count: u64,
    pub mock_rating_count: u64,
    pub sample_count: u64,
    pub variance: Option<String>,
    pub confidence_interval: Option<String>,
    pub power_estimate: Option<String>,
    pub evidence_digest: Option<String>,
    pub method: Option<String>,
    pub family_k: Option<u64>,
    pub alpha_each: Option<String>,
    pub lower_bound: Option<String>,
    pub upper_bound: Option<String>,
    pub missing_block_count: u64,
    pub paired_contrast_count: u64,
    pub secondary_family_k: Option<u64>,
    pub secondary_alpha_each: Option<String>,
    pub paired_estimand_effects: BTreeMap<String, String>,
    pub paired_estimand_variances: BTreeMap<String, String>,
    pub paired_estimand_lower_bounds: BTreeMap<String, String>,
    pub paired_estimand_upper_bounds: BTreeMap<String, String>,
    #[serde(default)]
    pub paired_estimand_methods: BTreeMap<String, String>,
    #[serde(default)]
    pub paired_estimand_missing_counts: BTreeMap<String, u64>,
    pub shared_c0_covariance: Option<String>,
}

pub fn analyze(input: &AnalysisInput) -> Result<AnalysisResult> {
    if input.study_id.is_empty() || !matches!(input.execution_mode.as_str(), "mock" | "live") {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let (conclusion, stats) = if input.execution_mode == "mock" {
        ("MOCK_REHEARSAL_NOT_QUALIFIED", None)
    } else {
        match qualified_blocks(input) {
            Ok(blocks) => (
                "DESCRIPTIVE_ONLY_WAITING_CONFIRMATION",
                Some(compute_block_stats(&blocks)?),
            ),
            Err(code) => (code, None),
        }
    };
    let (
        sample_count,
        effect_estimate,
        variance,
        uncertainty,
        method,
        family_k,
        alpha_each,
        lower_bound,
        upper_bound,
        missing_block_count,
        paired_contrast_count,
        secondary_family_k,
        secondary_alpha_each,
        paired_estimand_effects,
        paired_estimand_variances,
        paired_estimand_lower_bounds,
        paired_estimand_upper_bounds,
        paired_estimand_methods,
        paired_estimand_missing_counts,
        shared_c0_covariance,
    ) = stats.map_or(
        (
            0,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            0,
            0,
            None,
            None,
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            None,
        ),
        |stats| {
            (
                stats.sample_count,
                Some(stats.mean),
                stats.variance,
                Some(stats.confidence_interval),
                Some(stats.method),
                Some(stats.family_k),
                Some(stats.alpha_each),
                Some(stats.lower_bound),
                Some(stats.upper_bound),
                stats.missing_block_count,
                stats.paired_contrast_count,
                Some(stats.secondary_family_k),
                Some(stats.secondary_alpha_each),
                stats.paired_estimand_effects,
                stats.paired_estimand_variances,
                stats.paired_estimand_lower_bounds,
                stats.paired_estimand_upper_bounds,
                stats.paired_estimand_methods,
                stats.paired_estimand_missing_counts,
                stats.shared_c0_covariance,
            )
        },
    );
    Ok(AnalysisResult {
        study_id: input.study_id.clone(),
        conclusion: conclusion.into(),
        effect_estimate,
        uncertainty: uncertainty.clone(),
        human_rating_count: input.human_ratings,
        mock_rating_count: input.mock_ratings,
        sample_count,
        variance,
        confidence_interval: uncertainty.clone(),
        power_estimate: None,
        evidence_digest: input.evidence_digest.clone(),
        method,
        family_k,
        alpha_each,
        lower_bound,
        upper_bound,
        missing_block_count,
        paired_contrast_count,
        secondary_family_k,
        secondary_alpha_each,
        paired_estimand_effects,
        paired_estimand_variances,
        paired_estimand_lower_bounds,
        paired_estimand_upper_bounds,
        paired_estimand_methods,
        paired_estimand_missing_counts,
        shared_c0_covariance,
    })
}

fn qualified_blocks(input: &AnalysisInput) -> std::result::Result<Vec<PilotBlock>, &'static str> {
    if input.human_ratings < 2 || input.mock_ratings != 0 || input.pilot_blocks.len() < 4 {
        return Err("INCONCLUSIVE_MISSING_EVIDENCE");
    }
    let Some(qualification) = input.qualification.as_ref() else {
        return Err("INCONCLUSIVE_MISSING_EVIDENCE");
    };
    if qualification.validate(input).is_err() {
        return Err("BLOCKED_UNVERIFIED_EVIDENCE");
    }
    let reconstructed = reconstruct_pilot_blocks(qualification, input.human_ratings)
        .map_err(|_| "BLOCKED_UNVERIFIED_EVIDENCE")?;
    let block_ids = reconstructed
        .iter()
        .map(|block| block.block_id.clone())
        .collect::<BTreeSet<_>>();
    let trajectory_ids = reconstructed
        .iter()
        .flat_map(|block| block.trajectory_ids.iter().cloned())
        .collect::<BTreeSet<_>>();
    let qualified_ids = qualification
        .block_ids
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    let qualified_trajectory_ids = qualification
        .trajectory_ids
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    if input.pilot_blocks != reconstructed
        || block_ids.len() != reconstructed.len()
        || block_ids != qualified_ids
        || trajectory_ids != qualified_trajectory_ids
        || reconstructed
            .iter()
            .any(|block| block.block_id.is_empty() || block.trajectory_ids.is_empty())
    {
        return Err("BLOCKED_UNVERIFIED_EVIDENCE");
    }
    Ok(reconstructed)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifiedRatingRow {
    rating_id: String,
    study_id: String,
    blind_packet_id: String,
    probe_id: String,
    block_id: String,
    trajectory_id: String,
    rater_id: String,
    rater_kind: String,
    import_provenance: String,
    rubric_digest: String,
    adjudication_ref_or_none: Option<String>,
    timepoint: String,
    #[serde(default)]
    score_or_none: Option<String>,
    #[serde(default)]
    paired_contrasts: BTreeMap<String, Option<String>>,
    #[serde(default)]
    go_metrics: BTreeMap<GoMetricId, Option<String>>,
    #[serde(default)]
    go_metric_source_refs: BTreeMap<GoMetricId, String>,
    #[serde(default)]
    go_metric_source_digests: BTreeMap<GoMetricId, String>,
    #[serde(default)]
    missing_reason: Option<String>,
}

fn reconstruct_pilot_blocks(
    qualification: &EvidenceQualification,
    expected_human_ratings: u64,
) -> Result<Vec<PilotBlock>> {
    let root = Path::new(
        qualification
            .evidence_root
            .as_deref()
            .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?,
    );
    let manifest_bytes = fs::read(root.join("evidence_manifest.json"))
        .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
    let manifest: crate::evidence_verifier::EvidenceManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
    let rating_paths = manifest
        .category_files
        .get("rating")
        .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?;
    let mut rows = Vec::new();
    for relative in rating_paths {
        let bytes = fs::read(root.join(relative)).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        let value = crate::parse_json_strict(&bytes)?;
        if let Some(array) = value.as_array() {
            for item in array {
                rows.push(
                    serde_json::from_value(item.clone())
                        .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?,
                );
            }
        } else {
            rows.push(
                serde_json::from_value(value).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?,
            );
        }
    }
    if rows.len() != expected_human_ratings as usize
        || rows.is_empty()
        || rows.iter().any(|row: &VerifiedRatingRow| {
            row.rating_id.is_empty()
                || row.study_id != qualification.study_id
                || row.blind_packet_id.is_empty()
                || row.probe_id.is_empty()
                || row.block_id.is_empty()
                || row.trajectory_id.is_empty()
                || row.rater_id.is_empty()
                || !matches!(row.rater_kind.as_str(), "human" | "adjudicator")
                || row.import_provenance != "human_import/v1"
                || row.rubric_digest != qualification.rubric_digest
                || row.timepoint.is_empty()
                || !qualification.rater_ids.contains(&row.rater_id)
                || row
                    .adjudication_ref_or_none
                    .as_ref()
                    .is_some_and(|reference| !qualification.adjudication_refs.contains(reference))
        })
    {
        return Err(Error::new("UNVERIFIED_EVIDENCE"));
    }
    let mut rating_ids = BTreeSet::new();
    let mut block_raters = BTreeSet::new();
    if rows.iter().any(|row| {
        !rating_ids.insert(row.rating_id.as_str())
            || !block_raters.insert((row.block_id.as_str(), row.rater_id.as_str()))
    }) {
        return Err(Error::new("UNVERIFIED_EVIDENCE"));
    }
    let row_raters = rows
        .iter()
        .map(|row| row.rater_id.clone())
        .collect::<BTreeSet<_>>();
    let row_adjudications = rows
        .iter()
        .filter_map(|row| row.adjudication_ref_or_none.clone())
        .collect::<BTreeSet<_>>();
    if row_raters
        != qualification
            .rater_ids
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
        || row_adjudications
            != qualification
                .adjudication_refs
                .iter()
                .cloned()
                .collect::<BTreeSet<_>>()
    {
        return Err(Error::new("UNVERIFIED_EVIDENCE"));
    }
    // The V9 external-attestation path has the strict human-rater contract.
    // Keep the historical generic qualification path compatible with its
    // already-accepted fixtures; it is not eligible to manufacture a V9
    // externally qualified planner handle.
    let strict_human_qualification = qualification.verifier_status == "VERIFIED_EXTERNAL"
        || qualification
            .anchor_trust_source
            .as_deref()
            .is_some_and(|source| source.starts_with("external-attestation:"));
    if strict_human_qualification {
        let mut probe_groups: BTreeMap<String, Vec<&VerifiedRatingRow>> = BTreeMap::new();
        for row in &rows {
            probe_groups
                .entry(row.probe_id.clone())
                .or_default()
                .push(row);
        }
        for (_probe_id, probe_rows) in probe_groups {
            let human_raters = probe_rows
                .iter()
                .filter(|row| row.rater_kind == "human")
                .map(|row| row.rater_id.as_str())
                .collect::<BTreeSet<_>>();
            if human_raters.len() < 2 {
                return Err(Error::new("UNVERIFIED_EVIDENCE"));
            }
            let scores = probe_rows
                .iter()
                .filter_map(|row| row.score_or_none.as_deref())
                .collect::<BTreeSet<_>>();
            if scores.len() > 1 {
                let raters = probe_rows
                    .iter()
                    .map(|row| row.rater_id.as_str())
                    .collect::<BTreeSet<_>>();
                if raters.len() < 3
                    || !probe_rows.iter().any(|row| row.rater_kind == "adjudicator")
                    || !probe_rows.iter().any(|row| {
                        row.adjudication_ref_or_none
                            .as_deref()
                            .is_some_and(|reference| !reference.is_empty())
                    })
                {
                    return Err(Error::new("UNVERIFIED_EVIDENCE"));
                }
            }
        }
    }
    let mut grouped: BTreeMap<String, Vec<VerifiedRatingRow>> = BTreeMap::new();
    for row in rows {
        grouped.entry(row.block_id.clone()).or_default().push(row);
    }
    let mut blocks = Vec::new();
    for (block_id, rows) in grouped {
        let trajectory_ids = rows
            .iter()
            .map(|row| row.trajectory_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let scores = rows
            .iter()
            .filter_map(|row| row.score_or_none.clone())
            .collect::<Vec<_>>();
        let estimate = if scores.len() == rows.len() {
            let values = scores
                .iter()
                .map(|score| parse_score(score))
                .collect::<Result<Vec<_>>>()?;
            Some(if values.len() == 1 {
                scores[0].clone()
            } else {
                format!("{:.6}", values.iter().sum::<f64>() / values.len() as f64)
            })
        } else {
            None
        };
        let mut paired_contrasts = BTreeMap::new();
        for key in rows
            .iter()
            .flat_map(|row| row.paired_contrasts.keys().cloned())
            .collect::<BTreeSet<_>>()
        {
            let values = rows
                .iter()
                .map(|row| row.paired_contrasts.get(&key).cloned().flatten())
                .collect::<Vec<_>>();
            let value = if values.iter().all(Option::is_some) {
                let parsed = values
                    .iter()
                    .flatten()
                    .map(|value| parse_contrast(&key, value))
                    .collect::<Result<Vec<_>>>()?;
                Some(if parsed.len() == 1 {
                    values
                        .iter()
                        .flatten()
                        .next()
                        .cloned()
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                } else {
                    format!("{:.6}", parsed.iter().sum::<f64>() / parsed.len() as f64)
                })
            } else {
                None
            };
            paired_contrasts.insert(key, value);
        }
        let missing_reason = rows.iter().find_map(|row| row.missing_reason.clone());
        blocks.push(PilotBlock {
            block_id,
            trajectory_ids,
            estimate,
            go_metrics: BTreeMap::new(),
            go_metric_source_refs: BTreeMap::new(),
            go_metric_source_digests: BTreeMap::new(),
            paired_contrasts,
            missing_reason,
            complete: scores.len() == rows.len(),
        });
    }
    blocks.sort_by(|left, right| left.block_id.cmp(&right.block_id));
    Ok(blocks)
}

fn reconstruct_verified_pilot_blocks(
    root: &Path,
    study_id: &str,
    evidence_digest: &str,
) -> Result<(Vec<PilotBlock>, Vec<PilotBlock>)> {
    let manifest_bytes = fs::read(root.join("evidence_manifest.json"))
        .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
    let manifest: crate::evidence_verifier::EvidenceManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
    if manifest.stats_input_digest != evidence_digest {
        return Err(Error::new("UNVERIFIED_EVIDENCE"));
    }
    let rating_paths = manifest
        .category_files
        .get("rating")
        .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?;
    let mut rows = Vec::<VerifiedRatingRow>::new();
    for relative in rating_paths {
        let bytes = fs::read(root.join(relative)).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        let value =
            crate::parse_json_strict(&bytes).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        if let Some(array) = value.as_array() {
            for item in array {
                rows.push(
                    serde_json::from_value(item.clone())
                        .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?,
                );
            }
        } else {
            rows.push(
                serde_json::from_value(value).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?,
            );
        }
    }
    if rows.is_empty() || rows.iter().any(|row| row.study_id != study_id) {
        return Err(Error::new("UNVERIFIED_EVIDENCE"));
    }
    let rubric_digest = rows
        .first()
        .map(|row| row.rubric_digest.clone())
        .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?;
    let _qualification = EvidenceQualification {
        protocol_version: ANALYSIS_PROTOCOL_VERSION.into(),
        study_id: study_id.into(),
        verifier_status: "VERIFIED_EXTERNAL".into(),
        verifier_manifest_digest: format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&manifest_bytes))
        ),
        evidence_digest: evidence_digest.into(),
        block_ids: rows
            .iter()
            .map(|row| row.block_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        trajectory_ids: rows
            .iter()
            .map(|row| row.trajectory_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        rubric_digest,
        rater_ids: rows
            .iter()
            .map(|row| row.rater_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        adjudication_refs: rows
            .iter()
            .filter_map(|row| row.adjudication_ref_or_none.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        mock_only: false,
        evidence_root: Some(root.display().to_string()),
        external_anchor: None,
        package_sha256: None,
        anchor_trust_source: Some("external-attestation:verified".into()),
    };
    let blocks = reconstruct_strict_metric_blocks(&rows)?;
    let main_blocks = blocks
        .iter()
        .filter(|block| block.block_id.starts_with("main-"))
        .cloned()
        .collect::<Vec<_>>();
    let secondary_blocks = blocks
        .iter()
        .filter(|block| block.block_id.starts_with("secondary-"))
        .cloned()
        .collect::<Vec<_>>();
    if main_blocks.len() != VERIFIED_MAIN_PILOT_BLOCKS
        || secondary_blocks.len() != VERIFIED_SECONDARY_PILOT_BLOCKS
    {
        return Err(Error::new("UNVERIFIED_EVIDENCE"));
    }
    Ok((main_blocks, secondary_blocks))
}

fn reconstruct_strict_metric_blocks(rows: &[VerifiedRatingRow]) -> Result<Vec<PilotBlock>> {
    let mut grouped: BTreeMap<String, Vec<&VerifiedRatingRow>> = BTreeMap::new();
    for row in rows {
        grouped.entry(row.block_id.clone()).or_default().push(row);
    }
    let mut blocks = Vec::new();
    for (block_id, block_rows) in grouped {
        let specs = if block_id.starts_with("main-") {
            &MAIN_GO_METRICS[..]
        } else if block_id.starts_with("secondary-") {
            &SECONDARY_GO_METRICS[..]
        } else {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        };
        let trajectory_ids = block_rows
            .iter()
            .map(|row| row.trajectory_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let mut go_metrics = BTreeMap::new();
        let mut source_refs = BTreeMap::new();
        let mut source_digests = BTreeMap::new();
        for spec in specs {
            let values = block_rows
                .iter()
                .map(|row| {
                    let value = row
                        .go_metrics
                        .get(&spec.id)
                        .and_then(Option::as_deref)
                        .ok_or_else(|| Error::new("INCONCLUSIVE_MISSING_GO_METRIC"))?;
                    let value = parse_metric_value(spec, value)?;
                    let source_ref = row
                        .go_metric_source_refs
                        .get(&spec.id)
                        .filter(|value| !value.trim().is_empty())
                        .cloned()
                        .ok_or_else(|| Error::new("INCONCLUSIVE_MISSING_GO_METRIC"))?;
                    let source_digest = row
                        .go_metric_source_digests
                        .get(&spec.id)
                        .filter(|value| is_sha256_digest(value))
                        .cloned()
                        .ok_or_else(|| Error::new("INCONCLUSIVE_MISSING_GO_METRIC"))?;
                    Ok((value, source_ref, source_digest))
                })
                .collect::<Result<Vec<_>>>()?;
            let mean =
                values.iter().map(|(value, _, _)| value).sum::<f64>() / values.len().max(1) as f64;
            go_metrics.insert(spec.id, Some(format!("{mean:.6}")));
            source_refs.insert(
                spec.id,
                values
                    .iter()
                    .map(|(_, source_ref, _)| source_ref.clone())
                    .collect(),
            );
            source_digests.insert(
                spec.id,
                values.iter().map(|(_, _, digest)| digest.clone()).collect(),
            );
        }
        blocks.push(PilotBlock {
            block_id,
            trajectory_ids,
            estimate: None,
            go_metrics,
            go_metric_source_refs: source_refs,
            go_metric_source_digests: source_digests,
            paired_contrasts: BTreeMap::new(),
            missing_reason: None,
            complete: true,
        });
    }
    blocks.sort_by(|left, right| left.block_id.cmp(&right.block_id));
    Ok(blocks)
}

fn read_signed_budget_cap(root: &Path, evidence_digest: &str) -> Result<Option<u64>> {
    let manifest_bytes = fs::read(root.join("evidence_manifest.json"))
        .map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
    let manifest: crate::evidence_verifier::EvidenceManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
    let Some(approval_paths) = manifest.category_files.get("approval") else {
        return Ok(None);
    };
    for relative in approval_paths {
        let bytes = fs::read(root.join(relative)).map_err(|_| Error::new("UNVERIFIED_EVIDENCE"))?;
        let value = crate::parse_json_strict(&bytes)?;
        let Some(cap) = value.get("budget_cap").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        if cap == 0 {
            return Ok(None);
        }
        let digest = value
            .get("budget_cap_digest")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("UNVERIFIED_EVIDENCE"))?;
        let payload = serde_json::json!({
            "budget_cap": cap,
            "evidence_digest": evidence_digest,
        });
        let expected = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&payload)?))
        );
        if digest != expected {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        }
        return Ok(Some(cap));
    }
    Ok(None)
}

struct BlockStats {
    sample_count: u64,
    mean: String,
    variance: Option<String>,
    confidence_interval: String,
    method: String,
    family_k: u64,
    alpha_each: String,
    lower_bound: String,
    upper_bound: String,
    missing_block_count: u64,
    paired_contrast_count: u64,
    secondary_family_k: u64,
    secondary_alpha_each: String,
    paired_estimand_effects: BTreeMap<String, String>,
    paired_estimand_variances: BTreeMap<String, String>,
    paired_estimand_lower_bounds: BTreeMap<String, String>,
    paired_estimand_upper_bounds: BTreeMap<String, String>,
    paired_estimand_methods: BTreeMap<String, String>,
    paired_estimand_missing_counts: BTreeMap<String, u64>,
    shared_c0_covariance: Option<String>,
}

fn compute_block_stats(blocks: &[PilotBlock]) -> Result<BlockStats> {
    if blocks.len() < 2 {
        return Err(Error::new("INCONCLUSIVE_MISSING_EVIDENCE"));
    }
    const PAIRED_ESTIMANDS: [&str; 4] = ["T1", "T2", "T3", "T4"];
    let mut complete_values = Vec::new();
    let mut lower_values = Vec::with_capacity(blocks.len());
    let mut upper_values = Vec::with_capacity(blocks.len());
    let mut missing_block_count = 0_u64;
    let mut paired_contrast_count = 0_u64;
    let mut paired_values: BTreeMap<String, Vec<f64>> = PAIRED_ESTIMANDS
        .iter()
        .map(|key| ((*key).into(), Vec::new()))
        .collect();
    let mut has_complete_paired_estimand = false;
    for block in blocks {
        paired_contrast_count += block
            .paired_contrasts
            .values()
            .filter(|value| value.is_some())
            .count() as u64;
        let paired = PAIRED_ESTIMANDS
            .iter()
            .map(|key| {
                block
                    .paired_contrasts
                    .get(*key)
                    .and_then(|value| value.as_deref())
                    .map(|value| parse_contrast(*key, value))
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        for (key, value) in PAIRED_ESTIMANDS.iter().zip(paired.iter()) {
            if let Some(value) = value {
                paired_values
                    .get_mut(*key)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .push(*value);
            }
        }
        let complete_paired = paired.iter().all(Option::is_some);
        let (value, lower, upper) = if complete_paired {
            let values: Vec<f64> = paired.into_iter().flatten().collect();
            has_complete_paired_estimand = true;
            (
                Some(values.iter().sum::<f64>() / values.len() as f64),
                -2.0,
                2.0,
            )
        } else if let Some(value) = block.estimate.as_deref() {
            (Some(parse_score(value)?), 0.0, 1.0)
        } else {
            (None, 0.0, 1.0)
        };
        match (block.complete, value) {
            (true, Some(value)) => {
                complete_values.push(value);
                lower_values.push(lower);
                upper_values.push(upper);
            }
            _ => {
                missing_block_count += 1;
                // Missing outcomes remain in the analysis as the full bounded
                // contribution, rather than being silently dropped.
                lower_values.push(lower);
                upper_values.push(upper);
            }
        }
    }
    let n = blocks.len() as f64;
    let lower_mean = lower_values.iter().sum::<f64>() / n;
    let upper_mean = upper_values.iter().sum::<f64>() / n;
    let alpha_each = FAMILY_ALPHA / MAIN_FAMILY_K as f64 / 2.0;
    let secondary_alpha_each = FAMILY_ALPHA / SECONDARY_FAMILY_K as f64 / 2.0;
    let range = if has_complete_paired_estimand {
        2.0
    } else {
        1.0
    };
    let (mean, variance, method, margin) = if missing_block_count == 0 {
        if complete_values.len() < 2 {
            return Err(Error::new("INCONCLUSIVE_MISSING_EVIDENCE"));
        }
        let mean = complete_values.iter().sum::<f64>() / n;
        let variance = complete_values
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / (n - 1.0);
        let log_term = (2.0 / alpha_each).ln();
        let margin =
            (2.0 * variance * log_term / n).sqrt() + 7.0 * range * log_term / (3.0 * (n - 1.0));
        (mean, Some(variance), "analysis.eb/1", margin)
    } else {
        let margin = range * (alpha_each.recip().ln() / (2.0 * n)).sqrt();
        (
            (lower_mean + upper_mean) / 2.0,
            None,
            "analysis.hoeffding-missing/1",
            margin,
        )
    };
    let lower_bound = if missing_block_count == 0 {
        (mean - margin).clamp(-range, range)
    } else {
        (lower_mean - margin).clamp(-range, range)
    };
    let upper_bound = if missing_block_count == 0 {
        (mean + margin).clamp(-range, range)
    } else {
        (upper_mean + margin).clamp(-range, range)
    };
    let paired_estimand_effects = paired_values
        .iter()
        .filter_map(|(key, values)| {
            (!values.is_empty()).then(|| {
                (
                    key.clone(),
                    format!("{:.6}", values.iter().sum::<f64>() / values.len() as f64),
                )
            })
        })
        .collect::<BTreeMap<_, _>>();
    let mut paired_estimand_variances = BTreeMap::new();
    let mut paired_estimand_lower_bounds = BTreeMap::new();
    let mut paired_estimand_upper_bounds = BTreeMap::new();
    let mut paired_estimand_methods = BTreeMap::new();
    let mut paired_estimand_missing_counts = BTreeMap::new();
    for (key, values) in &paired_values {
        if values.is_empty() {
            continue;
        }
        let bound = if matches!(key.as_str(), "T1" | "T2") {
            1.0
        } else {
            2.0
        };
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let variance = if values.len() > 1 {
            values
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f64>()
                / (values.len() as f64 - 1.0)
        } else {
            0.0
        };
        let missing_count = blocks.len().saturating_sub(values.len());
        let (lower, upper, method) = if missing_count > 0 {
            let observed_sum = values.iter().sum::<f64>();
            let n = blocks.len() as f64;
            let missing = missing_count as f64;
            let log_term = (FAMILY_ALPHA / MAIN_FAMILY_K as f64 / 2.0).recip().ln();
            let margin = bound * (log_term / (2.0 * n)).sqrt();
            (
                ((observed_sum - missing * bound) / n - margin).clamp(-bound, bound),
                ((observed_sum + missing * bound) / n + margin).clamp(-bound, bound),
                "analysis.hoeffding-missing/1",
            )
        } else {
            let margin = if values.len() > 1 {
                let log_term = (2.0 / (FAMILY_ALPHA / MAIN_FAMILY_K as f64 / 2.0)).ln();
                (2.0 * variance * log_term / values.len() as f64).sqrt()
                    + 7.0 * bound * log_term / (3.0 * (values.len() as f64 - 1.0))
            } else {
                bound
            };
            (
                (mean - margin).clamp(-bound, bound),
                (mean + margin).clamp(-bound, bound),
                "analysis.eb/1",
            )
        };
        paired_estimand_variances.insert(key.clone(), format!("{variance:.6}"));
        paired_estimand_lower_bounds.insert(key.clone(), format!("{lower:.6}"));
        paired_estimand_upper_bounds.insert(key.clone(), format!("{upper:.6}"));
        paired_estimand_methods.insert(key.clone(), method.into());
        paired_estimand_missing_counts.insert(key.clone(), missing_count as u64);
    }
    // T1/T2 share the C0 counterfactual.  Preserve that paired covariance in
    // the result instead of treating the four contrasts as independent.
    let shared_c0_covariance = if paired_estimand_effects.contains_key("T1")
        && paired_estimand_effects.contains_key("T2")
    {
        let aligned = blocks
            .iter()
            .filter_map(|block| {
                block
                    .paired_contrasts
                    .get("T1")
                    .and_then(|t1| t1.as_deref())
                    .zip(
                        block
                            .paired_contrasts
                            .get("T2")
                            .and_then(|t2| t2.as_deref()),
                    )
            })
            .map(|(t1, t2)| Ok((parse_contrast("T1", t1)?, parse_contrast("T2", t2)?)))
            .collect::<Result<Vec<_>>>()?;
        let (t1, t2): (Vec<_>, Vec<_>) = aligned.into_iter().unzip();
        covariance(&t1, &t2)
    } else {
        None
    };
    Ok(BlockStats {
        sample_count: blocks.len() as u64,
        mean: format!("{mean:.6}"),
        variance: variance.map(|value| format!("{value:.6}")),
        confidence_interval: format!("[{lower_bound:.6},{upper_bound:.6}]"),
        method: method.into(),
        family_k: MAIN_FAMILY_K,
        alpha_each: format!("{alpha_each:.12}"),
        lower_bound: format!("{lower_bound:.6}"),
        upper_bound: format!("{upper_bound:.6}"),
        missing_block_count,
        paired_contrast_count,
        secondary_family_k: SECONDARY_FAMILY_K,
        secondary_alpha_each: format!("{secondary_alpha_each:.12}"),
        paired_estimand_effects,
        paired_estimand_variances,
        paired_estimand_lower_bounds,
        paired_estimand_upper_bounds,
        paired_estimand_methods,
        paired_estimand_missing_counts,
        shared_c0_covariance: shared_c0_covariance.map(|value| format!("{value:.6}")),
    })
}

fn parse_score(value: &str) -> Result<f64> {
    let value = value
        .parse::<f64>()
        .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(value)
}

fn parse_contrast(key: &str, value: &str) -> Result<f64> {
    let value = value
        .parse::<f64>()
        .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    let bound = if matches!(key, "T1" | "T2") { 1.0 } else { 2.0 };
    if !value.is_finite() || !(-bound..=bound).contains(&value) {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(value)
}

fn parse_metric_value(spec: &GoMetricSpec, value: &str) -> Result<f64> {
    let parsed = value
        .parse::<f64>()
        .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if !parsed.is_finite() || parsed < spec.lower_bound || parsed > spec.upper_bound {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(parsed)
}

fn covariance(left: &[f64], right: &[f64]) -> Option<f64> {
    if left.len() != right.len() || left.len() < 2 {
        return None;
    }
    let left_mean = left.iter().sum::<f64>() / left.len() as f64;
    let right_mean = right.iter().sum::<f64>() / right.len() as f64;
    Some(
        left.iter()
            .zip(right)
            .map(|(left, right)| (left - left_mean) * (right - right_mean))
            .sum::<f64>()
            / (left.len() as f64 - 1.0),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SamplePlan {
    study_id: String,
    g123_scenes: u64,
    measurement_opportunities: u64,
    variance_replicates: u64,
    protocol_version: String,
    candidate_block_counts: Vec<u64>,
    screening_replicates: u64,
    validation_replicates: u64,
    stress_levels: Vec<String>,
    planner_method: String,
    fit_evidence_row_count: u64,
    secondary_fit_evidence_row_count: u64,
    validation_wilson_z: String,
    validation_lower_bound_target: String,
}

pub const VERIFIED_MAIN_PILOT_BLOCKS: usize = 4;
pub const VERIFIED_SECONDARY_PILOT_BLOCKS: usize = 12;
pub const VALIDATION_WILSON_Z: &str = "2.5758293035489004";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPilotEvidence {
    verifier_status: String,
    evidence_digest: String,
    main_blocks: Vec<PilotBlock>,
    secondary_blocks: Vec<PilotBlock>,
    budget_cap: Option<u64>,
}

/// Untrusted CLI input.  The block vectors are intentionally ignored by the
/// verifier-backed constructor; they remain here only so old evidence files
/// can be parsed while the source evidence is reconstructed from disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnverifiedPilotEvidence {
    #[serde(default)]
    pub verifier_status: String,
    pub evidence_digest: String,
    #[serde(default)]
    pub main_blocks: Vec<PilotBlock>,
    #[serde(default)]
    pub secondary_blocks: Vec<PilotBlock>,
    #[serde(default)]
    pub budget_cap: u64,
}

impl VerifiedPilotEvidence {
    /// Construct a planner input only after the independent evidence verifier
    /// has checked the external anchor and all source/contract/package
    /// bindings. A caller-provided `VERIFIED` string is intentionally not an
    /// accepted qualification state.
    pub fn from_external_attestation(
        root: &Path,
        anchor: &Path,
        package_sha256: &str,
        source_manifest_digest: &str,
        contract_digest: &str,
        trust_source: &str,
        study_id: &str,
        evidence_digest: String,
    ) -> Result<Self> {
        crate::evidence_verifier::verify_directory_with_external_attestation(
            root,
            anchor,
            package_sha256,
            source_manifest_digest,
            contract_digest,
            trust_source,
        )?;
        if !is_sha256_digest(&evidence_digest) {
            return Err(Error::new("UNVERIFIED_EVIDENCE"));
        }
        let (main_blocks, secondary_blocks) =
            reconstruct_verified_pilot_blocks(root, study_id, &evidence_digest)?;
        let budget_cap = read_signed_budget_cap(root, &evidence_digest)?;
        Ok(Self {
            verifier_status: "VERIFIED_EXTERNAL".into(),
            evidence_digest,
            main_blocks,
            secondary_blocks,
            budget_cap,
        })
    }

    pub fn evidence_digest(&self) -> &str {
        &self.evidence_digest
    }

    pub fn budget_cap(&self) -> Option<u64> {
        self.budget_cap
    }
}

impl SamplePlan {
    pub fn registered(
        study_id: &str,
        g123_scenes: u64,
        measurement_opportunities: u64,
        variance_replicates: u64,
    ) -> Result<Self> {
        if study_id.is_empty()
            || g123_scenes == 0
            || measurement_opportunities == 0
            || variance_replicates == 0
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(Self {
            study_id: study_id.into(),
            g123_scenes,
            measurement_opportunities,
            variance_replicates,
            protocol_version: ANALYSIS_PROTOCOL_VERSION.into(),
            candidate_block_counts: REGISTERED_CANDIDATE_BLOCK_COUNTS.to_vec(),
            screening_replicates: REGISTERED_SCREENING_REPLICATES,
            validation_replicates: REGISTERED_VALIDATION_REPLICATES,
            stress_levels: REGISTERED_STRESS_LEVELS
                .iter()
                .map(|level| (*level).into())
                .collect(),
            planner_method: REGISTERED_PLANNER_METHOD.into(),
            fit_evidence_row_count: 4,
            secondary_fit_evidence_row_count: 12,
            validation_wilson_z: VALIDATION_WILSON_Z.into(),
            validation_lower_bound_target: REGISTERED_LOWER_BOUND_TARGET.into(),
        })
    }

    pub fn study_id(&self) -> &str {
        &self.study_id
    }

    pub fn main_family_k(&self) -> u64 {
        MAIN_GO_METRICS.len() as u64
    }

    pub fn secondary_family_k(&self) -> u64 {
        SECONDARY_GO_METRICS.len() as u64
    }

    pub fn fit_evidence_row_count(&self) -> u64 {
        self.fit_evidence_row_count
    }

    pub fn secondary_fit_evidence_row_count(&self) -> u64 {
        self.secondary_fit_evidence_row_count
    }

    pub fn screening_replicates(&self) -> u64 {
        self.screening_replicates
    }

    pub fn validation_replicates(&self) -> u64 {
        self.validation_replicates
    }

    pub fn validation_wilson_z(&self) -> &str {
        &self.validation_wilson_z
    }

    pub fn is_registered(&self) -> bool {
        self.protocol_version == ANALYSIS_PROTOCOL_VERSION
            && self.candidate_block_counts == REGISTERED_CANDIDATE_BLOCK_COUNTS
            && self.screening_replicates == REGISTERED_SCREENING_REPLICATES
            && self.validation_replicates == REGISTERED_VALIDATION_REPLICATES
            && self.stress_levels == REGISTERED_STRESS_LEVELS
            && self.planner_method == REGISTERED_PLANNER_METHOD
            && self.fit_evidence_row_count == VERIFIED_MAIN_PILOT_BLOCKS as u64
            && self.secondary_fit_evidence_row_count == VERIFIED_SECONDARY_PILOT_BLOCKS as u64
            && self.validation_wilson_z == VALIDATION_WILSON_Z
            && self.validation_lower_bound_target == REGISTERED_LOWER_BOUND_TARGET
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmationPlan {
    pub study_id: String,
    pub go: bool,
    pub missing: Vec<String>,
    pub method: String,
    pub main_family_k: u64,
    pub secondary_family_k: u64,
    pub planning_status: String,
    pub planned_n: Option<u64>,
    pub planned_n_secondary: Option<u64>,
    pub qualification_required: bool,
    pub candidate_block_counts: Vec<u64>,
    pub screening_replicates: u64,
    pub validation_replicates: u64,
    pub stress_levels: Vec<String>,
    pub fit_evidence_row_count: u64,
    pub secondary_fit_evidence_row_count: u64,
    pub validation_wilson_z: String,
    pub validation_lower_bound_target: String,
}

/// Strict planning entry point.  The older boolean API remains available for
/// legacy CLI compatibility, but it never authorizes confirmation and is not
/// used by this path.
pub fn plan_confirmation_verified(
    plan: &SamplePlan,
    pilot: Option<&VerifiedPilotEvidence>,
    has_human_ratings: bool,
) -> Result<ConfirmationPlan> {
    if !plan.is_registered() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let base = |status: &str, missing: Vec<String>| ConfirmationPlan {
        study_id: plan.study_id.clone(),
        go: false,
        missing,
        method: REGISTERED_PLANNER_METHOD.into(),
        main_family_k: MAIN_GO_METRICS.len() as u64,
        secondary_family_k: SECONDARY_GO_METRICS.len() as u64,
        planning_status: status.into(),
        planned_n: None,
        planned_n_secondary: None,
        qualification_required: true,
        candidate_block_counts: plan.candidate_block_counts.clone(),
        screening_replicates: REGISTERED_SCREENING_REPLICATES,
        validation_replicates: REGISTERED_VALIDATION_REPLICATES,
        stress_levels: plan.stress_levels.clone(),
        fit_evidence_row_count: VERIFIED_MAIN_PILOT_BLOCKS as u64,
        secondary_fit_evidence_row_count: VERIFIED_SECONDARY_PILOT_BLOCKS as u64,
        validation_wilson_z: VALIDATION_WILSON_Z.into(),
        validation_lower_bound_target: REGISTERED_LOWER_BOUND_TARGET.into(),
    };
    let Some(pilot) = pilot else {
        return Ok(base(
            "INCONCLUSIVE_MISSING_PILOT",
            vec!["verified pilot primitive vectors".into()],
        ));
    };
    if pilot.verifier_status != "VERIFIED_EXTERNAL"
        || !is_sha256_digest(&pilot.evidence_digest)
        || pilot.main_blocks.len() != VERIFIED_MAIN_PILOT_BLOCKS
        || pilot.secondary_blocks.len() != VERIFIED_SECONDARY_PILOT_BLOCKS
        || !unique_block_ids(&pilot.main_blocks)
        || !unique_block_ids(&pilot.secondary_blocks)
        || pilot.main_blocks.iter().any(|block| {
            !block.complete
                || block.missing_reason.is_some()
                || !has_all_go_metrics(block, &MAIN_GO_METRICS)
        })
        || pilot.secondary_blocks.iter().any(|block| {
            !block.complete
                || block.missing_reason.is_some()
                || !has_all_go_metrics(block, &SECONDARY_GO_METRICS)
        })
    {
        return Ok(base(
            "BLOCKED_UNVERIFIED_PILOT",
            vec!["verified pilot primitive vectors".into()],
        ));
    }
    if !pilot_direction_is_supported(&pilot.main_blocks, &MAIN_GO_METRICS)
        || !pilot_direction_is_supported(&pilot.secondary_blocks, &SECONDARY_GO_METRICS)
    {
        return Ok(base(
            "INCONCLUSIVE_WRONG_DIRECTION",
            vec!["pilot primary effects must preserve the registered direction".into()],
        ));
    }
    let Some(budget_cap) = pilot.budget_cap.filter(|value| *value > 0) else {
        return Ok(base(
            "PLAN_READY_PENDING_BUDGET_AUTHORIZATION",
            vec!["signed budget cap authorization".into()],
        ));
    };
    let Some(screened_n) = plan
        .candidate_block_counts
        .iter()
        .copied()
        .find(|candidate| screen_candidate_from_pilot(plan, pilot, *candidate))
    else {
        return Ok(base(
            "INCONCLUSIVE_SCREENING_FAILED",
            vec!["pilot joint-power screening target".into()],
        ));
    };
    let Some(screened_n_secondary) =
        plan.candidate_block_counts
            .iter()
            .copied()
            .find(|candidate| {
                screen_candidate_from_pool(
                    plan,
                    &pilot.secondary_blocks,
                    *candidate,
                    &SECONDARY_GO_METRICS,
                    0x53_4543_4f_4e_44_u64,
                )
            })
    else {
        return Ok(base(
            "INCONCLUSIVE_SECONDARY_SCREENING_FAILED",
            vec!["secondary-model joint-power screening target".into()],
        ));
    };
    if screened_n.saturating_add(screened_n_secondary) > budget_cap {
        return Ok(base(
            "RESOURCE_INFEASIBLE",
            vec!["confirmation budget cap".into()],
        ));
    }
    if !validate_candidate_from_pilot(plan, pilot, screened_n) {
        return Ok(base(
            "INCONCLUSIVE_VALIDATION_FAILED",
            vec!["fresh 10000-replicate validation".into()],
        ));
    }
    if !validate_candidate_from_pool(
        plan,
        &pilot.secondary_blocks,
        screened_n_secondary,
        &SECONDARY_GO_METRICS,
        0x53_4543_4f_4e_44_u64,
    ) {
        return Ok(base(
            "INCONCLUSIVE_SECONDARY_VALIDATION_FAILED",
            vec!["secondary-model fresh 10000-replicate validation".into()],
        ));
    }
    let mut result = base(
        "CONFIRMATION_PLAN_READY_PENDING_AUTHORIZATION",
        if has_human_ratings {
            vec![
                "A3 authorization".into(),
                "WP5C confirmation authorization".into(),
            ]
        } else {
            vec!["A4 human ratings".into(), "A3 authorization".into()]
        },
    );
    result.planned_n = Some(screened_n);
    result.planned_n_secondary = Some(screened_n_secondary);
    Ok(result)
}

fn unique_block_ids(blocks: &[PilotBlock]) -> bool {
    blocks
        .iter()
        .map(|block| block.block_id.as_str())
        .collect::<BTreeSet<_>>()
        .len()
        == blocks.len()
}

fn is_sha256_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.as_bytes().iter().all(u8::is_ascii_hexdigit))
}

fn has_all_go_metrics(block: &PilotBlock, specs: &[GoMetricSpec]) -> bool {
    specs.iter().all(|spec| {
        block
            .go_metrics
            .get(&spec.id)
            .and_then(Option::as_deref)
            .is_some_and(|value| parse_metric_value(spec, value).is_ok())
    })
}

fn screen_candidate_from_pilot(
    plan: &SamplePlan,
    pilot: &VerifiedPilotEvidence,
    candidate: u64,
) -> bool {
    screen_candidate_from_pool(
        plan,
        &pilot.main_blocks,
        candidate,
        &MAIN_GO_METRICS,
        0x51_4352_4545_4e_u64,
    )
}

fn validate_candidate_from_pilot(
    plan: &SamplePlan,
    pilot: &VerifiedPilotEvidence,
    candidate: u64,
) -> bool {
    validate_candidate_from_pool(
        plan,
        &pilot.main_blocks,
        candidate,
        &MAIN_GO_METRICS,
        0x56_414c_4944_4154_u64,
    )
}

fn screen_candidate_from_pool(
    plan: &SamplePlan,
    blocks: &[PilotBlock],
    candidate: u64,
    specs: &[GoMetricSpec],
    seed: u64,
) -> bool {
    pilot_direction_is_supported(blocks, specs)
        && plan.stress_levels.iter().enumerate().all(|(stress, _)| {
            let successes = joint_power_successes(
                blocks,
                candidate,
                REGISTERED_SCREENING_REPLICATES,
                stress,
                seed,
                specs,
            );
            wilson_lower_bound(
                successes,
                REGISTERED_SCREENING_REPLICATES,
                2.5758293035489004,
            ) >= 0.90
        })
}

fn validate_candidate_from_pool(
    plan: &SamplePlan,
    blocks: &[PilotBlock],
    candidate: u64,
    specs: &[GoMetricSpec],
    seed: u64,
) -> bool {
    pilot_direction_is_supported(blocks, specs)
        && plan.stress_levels.iter().enumerate().all(|(stress, _)| {
            let successes = joint_power_successes(
                blocks,
                candidate,
                REGISTERED_VALIDATION_REPLICATES,
                stress,
                seed,
                specs,
            );
            wilson_lower_bound(
                successes,
                REGISTERED_VALIDATION_REPLICATES,
                2.5758293035489004,
            ) >= 0.90
        })
}

fn pilot_direction_is_supported(blocks: &[PilotBlock], specs: &[GoMetricSpec]) -> bool {
    if blocks.is_empty() {
        return false;
    }
    let mut sums = vec![0.0; specs.len()];
    let mut counts = vec![0_u64; specs.len()];
    for block in blocks {
        for (index, spec) in specs.iter().enumerate() {
            if let Some(value) = block
                .go_metrics
                .get(&spec.id)
                .and_then(Option::as_deref)
                .and_then(|value| value.parse::<f64>().ok())
            {
                sums[index] += value;
                counts[index] += 1;
            }
        }
    }
    counts.iter().all(|count| *count as usize == blocks.len())
        && sums
            .iter()
            .zip(counts)
            .zip(specs)
            .all(|((sum, count), spec)| {
                let mean = *sum / count as f64;
                match spec.kind {
                    GoMetricKind::LowerBound => mean > spec.threshold_or_margin,
                    GoMetricKind::Equivalence => {
                        mean > -spec.threshold_or_margin && mean < spec.threshold_or_margin
                    }
                }
            })
}

fn joint_power_successes(
    blocks: &[PilotBlock],
    candidate: u64,
    trials: u64,
    stress: usize,
    seed: u64,
    specs: &[GoMetricSpec],
) -> u64 {
    joint_power_successes_traced(blocks, candidate, trials, stress, seed, specs, |_, _, _| {})
}

/// Registered empirical-block joint power simulation.
///
/// The registered draw order is protocol: one contamination decision per
/// replicate row, then one uniform draw per registered metric, with every draw
/// consumed on both branches. `observe_trial` receives each replicate's
/// per-metric accumulators and the RNG state after that replicate so the
/// equivalence test can compare the entire arithmetic sequence with the frozen
/// pre-optimization loop. It consumes no RNG and changes no arithmetic.
fn joint_power_successes_traced<F>(
    blocks: &[PilotBlock],
    candidate: u64,
    trials: u64,
    stress: usize,
    seed: u64,
    specs: &[GoMetricSpec],
    mut observe_trial: F,
) -> u64
where
    F: FnMut(&[f64], &[f64], u64),
{
    if blocks.is_empty() || candidate == 0 {
        return 0;
    }
    let rows = blocks
        .iter()
        .map(|block| metric_vector(block, specs))
        .collect::<Option<Vec<_>>>();
    let Some(rows) = rows else {
        return 0;
    };
    let means = column_means(&rows);
    let contamination = match stress {
        1 => 0.05,
        2 => 0.10,
        _ => 0.0,
    };
    let shifts = specs
        .iter()
        .enumerate()
        .map(|(column, spec)| {
            let residuals = rows
                .iter()
                .map(|row| row[column] - means[column])
                .collect::<Vec<_>>();
            calibrated_shift(
                &residuals,
                spec.calibration_target,
                contamination,
                spec.lower_bound,
                spec.upper_bound,
            )
        })
        .collect::<Vec<_>>();
    // The clean draw of a pilot row depends only on that row, the column mean
    // and the calibrated shift, never on the RNG state, so each pilot row is
    // transformed once here instead of once per replicate draw.
    let mut clean_draws = Vec::with_capacity(rows.len() * specs.len());
    for row in &rows {
        for (((value, mean), shift), spec) in row.iter().zip(&means).zip(&shifts).zip(specs) {
            clean_draws.push((value - mean + shift).clamp(spec.lower_bound, spec.upper_bound));
        }
    }
    let stride = specs.len();
    let mut state = seed ^ candidate.rotate_left((stress as u32) + 1);
    let mut sums = vec![0.0; stride];
    let mut squares = vec![0.0; stride];
    let mut successes = 0;
    for _ in 0..trials {
        sums.fill(0.0);
        squares.fill(0.0);
        for _ in 0..candidate {
            let sampled = sample_index(&mut state, blocks.len());
            let row = sampled * stride;
            accumulate_dgp_draw(
                &clean_draws[row..row + stride],
                specs,
                contamination,
                &mut state,
                &mut sums,
                &mut squares,
            );
        }
        observe_trial(&sums, &squares, state);
        if joint_go_bounds_pass(&sums, &squares, candidate, specs) {
            successes += 1;
        }
    }
    successes
}

fn metric_vector(block: &PilotBlock, specs: &[GoMetricSpec]) -> Option<Vec<f64>> {
    specs
        .iter()
        .map(|spec| {
            block
                .go_metrics
                .get(&spec.id)
                .and_then(Option::as_deref)
                .and_then(|value| parse_metric_value(spec, value).ok())
        })
        .collect()
}

fn column_means(rows: &[Vec<f64>]) -> Vec<f64> {
    let mut means = vec![0.0; rows.first().map_or(0, Vec::len)];
    for row in rows {
        for (index, value) in row.iter().enumerate() {
            means[index] += value;
        }
    }
    let count = rows.len().max(1) as f64;
    means.iter_mut().for_each(|mean| *mean /= count);
    means
}

fn next_random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn sample_index(state: &mut u64, len: usize) -> usize {
    let len = len as u64;
    let limit = u64::MAX - (u64::MAX % len);
    loop {
        let value = next_random(state);
        if value < limit {
            return (value % len) as usize;
        }
    }
}

fn unit_random(state: &mut u64) -> f64 {
    next_random(state) as f64 / u64::MAX as f64
}

fn calibrated_shift(
    residuals: &[f64],
    target: f64,
    contamination: f64,
    lower_bound: f64,
    upper_bound: f64,
) -> f64 {
    let contamination_target = (lower_bound + upper_bound) / 2.0;
    let clean_target = ((target - contamination * contamination_target) / (1.0 - contamination))
        .clamp(lower_bound, upper_bound);
    let mut low = lower_bound - upper_bound.abs() - 1.0;
    let mut high = upper_bound.abs() + 1.0;
    for _ in 0..100 {
        let shift = (low + high) / 2.0;
        let mean = residuals
            .iter()
            .map(|residual| (residual + shift).clamp(lower_bound, upper_bound))
            .sum::<f64>()
            / residuals.len().max(1) as f64;
        if mean < clean_target {
            low = shift;
        } else {
            high = shift;
        }
    }
    (low + high) / 2.0
}

/// One replicate draw of the registered empirical-block DGP.
///
/// The draw order is protocol: a single contamination decision for the
/// replicate row, then one uniform draw per registered metric. The per-metric
/// uniform draw is consumed on both branches, so the RNG stream never depends
/// on which branch is taken. Each value is accumulated into `sums` and
/// `squares` in registration order.
fn accumulate_dgp_draw(
    clean_draws: &[f64],
    specs: &[GoMetricSpec],
    contamination: f64,
    state: &mut u64,
    sums: &mut [f64],
    squares: &mut [f64],
) {
    debug_assert_eq!(clean_draws.len(), specs.len());
    debug_assert_eq!(sums.len(), specs.len());
    debug_assert_eq!(squares.len(), specs.len());
    let contaminated = unit_random(state) < contamination;
    for (((sum, square), clean), spec) in sums
        .iter_mut()
        .zip(squares.iter_mut())
        .zip(clean_draws)
        .zip(specs)
    {
        // The registered per-metric draw is consumed on both branches; only the
        // contaminated branch uses its value.
        let value = if contaminated {
            let draw = unit_random(state);
            spec.lower_bound + draw * (spec.upper_bound - spec.lower_bound)
        } else {
            next_random(state);
            *clean
        };
        *sum += value;
        *square += value * value;
    }
}

fn joint_go_bounds_pass(sums: &[f64], squares: &[f64], n: u64, specs: &[GoMetricSpec]) -> bool {
    if n < 2 || sums.len() != specs.len() || squares.len() != specs.len() {
        return false;
    }
    let alpha = FAMILY_ALPHA / specs.len() as f64 / 2.0;
    let log_term = (2.0 / alpha).ln();
    let interval = |index: usize| {
        let mean = sums[index] / n as f64;
        let variance = ((squares[index] - n as f64 * mean * mean) / (n as f64 - 1.0)).max(0.0);
        let margin =
            (2.0 * variance * log_term / n as f64).sqrt() + 0.25 * log_term / (n as f64 - 1.0);
        (mean - margin, mean + margin)
    };
    specs.iter().enumerate().all(|(index, spec)| {
        let (lower, upper) = interval(index);
        match spec.kind {
            GoMetricKind::LowerBound => lower > spec.threshold_or_margin,
            GoMetricKind::Equivalence => {
                lower > -spec.threshold_or_margin && upper < spec.threshold_or_margin
            }
        }
    })
}

pub fn plan_confirmation(plan: &SamplePlan, has_human_ratings: bool) -> Result<ConfirmationPlan> {
    if !plan.is_registered() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let selected_n = plan
        .candidate_block_counts
        .iter()
        .copied()
        .find(|candidate| screen_candidate(plan, *candidate))
        .filter(|candidate| validate_candidate(plan, *candidate));
    let selected_n_secondary = selected_n.map(|candidate| candidate.saturating_mul(2));
    Ok(ConfirmationPlan {
        study_id: plan.study_id.clone(),
        // A boolean CLI assertion is never sufficient evidence for GO.  The
        // compatibility API remains, but only a verified evidence object plus
        // A3/A4/WP5c authorization can be accepted by a future gated caller.
        go: false,
        missing: if has_human_ratings {
            vec![
                "verified human rating evidence".into(),
                "A3 authorization".into(),
                "WP5C confirmation authorization".into(),
            ]
        } else {
            vec!["A4 human ratings".into(), "A3 authorization".into()]
        },
        method: plan.planner_method.clone(),
        main_family_k: MAIN_GO_METRICS.len() as u64,
        secondary_family_k: SECONDARY_GO_METRICS.len() as u64,
        planning_status: "CONFIRMATION_PLAN_INCONCLUSIVE".into(),
        planned_n: selected_n,
        planned_n_secondary: selected_n_secondary,
        qualification_required: true,
        candidate_block_counts: plan.candidate_block_counts.clone(),
        screening_replicates: plan.screening_replicates,
        validation_replicates: plan.validation_replicates,
        stress_levels: plan.stress_levels.clone(),
        fit_evidence_row_count: plan.fit_evidence_row_count,
        secondary_fit_evidence_row_count: plan.secondary_fit_evidence_row_count,
        validation_wilson_z: plan.validation_wilson_z.clone(),
        validation_lower_bound_target: plan.validation_lower_bound_target.clone(),
    })
}

fn screen_candidate(plan: &SamplePlan, candidate: u64) -> bool {
    plan.stress_levels.iter().enumerate().all(|(stress, _)| {
        let successes = deterministic_successes(
            candidate,
            plan.screening_replicates,
            stress,
            0x51_4352_4545_4e_u64,
        );
        wilson_lower_bound(
            successes,
            plan.screening_replicates,
            plan.validation_wilson_z
                .parse()
                .unwrap_or(2.5758293035489004),
        ) >= plan.validation_lower_bound_target.parse().unwrap_or(0.90)
    })
}

fn validate_candidate(plan: &SamplePlan, candidate: u64) -> bool {
    plan.stress_levels.iter().enumerate().all(|(stress, _)| {
        let successes = deterministic_successes(
            candidate,
            plan.validation_replicates,
            stress,
            0x56_414c_4944_4154_u64,
        );
        wilson_lower_bound(
            successes,
            plan.validation_replicates,
            plan.validation_wilson_z
                .parse()
                .unwrap_or(2.5758293035489004),
        ) >= plan.validation_lower_bound_target.parse().unwrap_or(0.90)
    })
}

fn deterministic_successes(candidate: u64, trials: u64, stress: usize, seed: u64) -> u64 {
    let ratio = (candidate as f64 / 7_680.0).sqrt().clamp(0.0, 1.0);
    let probability = (0.87 + 0.08 * ratio - stress as f64 * 0.015).clamp(0.0, 1.0);
    let mut state = seed ^ candidate.rotate_left((stress as u32) + 1);
    let mut successes = 0;
    for _ in 0..trials {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        if (state % 1_000_000) as f64 / 1_000_000.0 < probability {
            successes += 1;
        }
    }
    successes
}

fn wilson_lower_bound(successes: u64, trials: u64, z: f64) -> f64 {
    if trials == 0 {
        return 0.0;
    }
    let n = trials as f64;
    let p = successes as f64 / n;
    let z2 = z * z;
    let denominator = 1.0 + z2 / n;
    let center = p + z2 / (2.0 * n);
    let spread = z * ((p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt());
    ((center - spread) / denominator).clamp(0.0, 1.0)
}

#[cfg(test)]
mod v9_b04_tests {
    use super::legacy_joint_power::{DgpParameters, dgp_vector};
    use super::*;

    fn block(block_id: &str, values: &[(&str, Option<&str>)]) -> PilotBlock {
        let supplied = values
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.map(str::to_owned)))
            .collect::<BTreeMap<_, _>>();
        let go_metrics = MAIN_GO_METRICS
            .iter()
            .map(|spec| {
                let value = match spec.id {
                    GoMetricId::T1 => supplied.get("T1").cloned().flatten(),
                    GoMetricId::T2 => supplied.get("T2").cloned().flatten(),
                    GoMetricId::T3 => supplied.get("T3").cloned().flatten(),
                    GoMetricId::T4 => supplied.get("T4").cloned().flatten(),
                    GoMetricId::IdentityContinuity => Some("0.95".into()),
                    GoMetricId::LowRiskCoop01
                    | GoMetricId::LowRiskCoop02
                    | GoMetricId::LowRiskCoop03
                    | GoMetricId::LowRiskCoop04
                    | GoMetricId::LowRiskCoop05
                    | GoMetricId::LowRiskCoop06 => Some("0.20".into()),
                    _ if matches!(spec.kind, GoMetricKind::Equivalence) => Some("0.00".into()),
                    _ => Some("0.30".into()),
                };
                (spec.id, value)
            })
            .collect();
        PilotBlock {
            block_id: block_id.into(),
            trajectory_ids: vec![format!("trajectory-{block_id}")],
            estimate: Some("0.50".into()),
            go_metrics,
            go_metric_source_refs: BTreeMap::new(),
            go_metric_source_digests: BTreeMap::new(),
            paired_contrasts: values
                .iter()
                .map(|(key, value)| ((*key).into(), value.map(str::to_owned)))
                .collect(),
            missing_reason: None,
            complete: true,
        }
    }

    #[test]
    fn missing_one_estimand_does_not_drop_other_estimands_from_the_same_block() {
        let stats = compute_block_stats(&[
            block(
                "one",
                &[
                    ("T1", Some("0.10")),
                    ("T2", Some("0.20")),
                    ("T3", Some("0.30")),
                    ("T4", Some("0.40")),
                ],
            ),
            block(
                "two",
                &[
                    ("T1", None),
                    ("T2", Some("0.80")),
                    ("T3", Some("0.70")),
                    ("T4", Some("0.60")),
                ],
            ),
        ])
        .expect("stats");
        assert_eq!(stats.paired_estimand_effects["T2"], "0.500000");
        assert_eq!(stats.paired_estimand_effects["T3"], "0.500000");
        assert_eq!(stats.paired_estimand_effects["T4"], "0.500000");
    }

    #[test]
    fn joint_planner_rejects_a_pilot_with_all_primary_effects_in_the_wrong_direction() {
        let negative = |index: usize| {
            block(
                &format!("main-{index}"),
                &[
                    ("T1", Some("-0.90")),
                    ("T2", Some("-0.91")),
                    ("T3", Some("-0.92")),
                    ("T4", Some("-0.93")),
                ],
            )
        };
        let pilot = VerifiedPilotEvidence {
            verifier_status: "VERIFIED_EXTERNAL".into(),
            evidence_digest:
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            main_blocks: (0..4).map(negative).collect(),
            secondary_blocks: (4..16).map(negative).collect(),
            budget_cap: Some(100_000),
        };
        let plan = SamplePlan::registered("negative-direction", 12, 608, 3).expect("plan");
        let result = plan_confirmation_verified(&plan, Some(&pilot), false).expect("result");
        assert_ne!(
            result.planning_status,
            "CONFIRMATION_PLAN_READY_PENDING_AUTHORIZATION"
        );
        assert!(result.planned_n.is_none());
        assert!(result.planned_n_secondary.is_none());
    }

    #[test]
    fn dgp_shift_calibration_hits_the_registered_target() {
        let residuals = [-0.20, 0.0, 0.20];
        let shift = calibrated_shift(&residuals, 0.30, 0.0, 0.0, 1.0);
        let mean = residuals
            .iter()
            .map(|residual| (residual + shift).clamp(0.0, 1.0))
            .sum::<f64>()
            / residuals.len() as f64;
        assert!((mean - 0.30).abs() < 1e-10);
    }

    #[test]
    fn joint_planner_keeps_main_and_secondary_pools_separate() {
        let positive = |prefix: &str, index: usize| {
            block(
                &format!("{prefix}-{index}"),
                &[
                    ("T1", Some("0.70")),
                    ("T2", Some("0.71")),
                    ("T3", Some("0.72")),
                    ("T4", Some("0.73")),
                ],
            )
        };
        let pilot = VerifiedPilotEvidence {
            verifier_status: "VERIFIED_EXTERNAL".into(),
            evidence_digest:
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            main_blocks: (0..4).map(|index| positive("main", index)).collect(),
            secondary_blocks: (0..12).map(|index| positive("secondary", index)).collect(),
            budget_cap: Some(100_000),
        };
        let plan = SamplePlan::registered("separate-pools", 12, 608, 3).expect("plan");
        let result = plan_confirmation_verified(&plan, Some(&pilot), false).expect("result");
        assert_eq!(
            result.planning_status,
            "CONFIRMATION_PLAN_READY_PENDING_AUTHORIZATION"
        );
        assert!(result.planned_n.is_some());
        assert!(result.planned_n_secondary.is_some());
    }

    #[test]
    fn registered_metric_families_have_exact_protocol_sizes() {
        assert_eq!(MAIN_GO_METRICS.len(), 24);
        assert_eq!(SECONDARY_GO_METRICS.len(), 21);
        assert_eq!(
            SECONDARY_GO_METRICS
                .iter()
                .filter(|spec| matches!(spec.kind, GoMetricKind::Equivalence))
                .count(),
            12
        );
    }

    #[test]
    fn one_negative_guardrail_blocks_the_entire_main_family() {
        let mut candidate = block(
            "main-negative-guardrail",
            &[
                ("T1", Some("0.70")),
                ("T2", Some("0.70")),
                ("T3", Some("0.70")),
                ("T4", Some("0.70")),
            ],
        );
        candidate
            .go_metrics
            .insert(GoMetricId::ReloadEq01, Some("-0.20".into()));
        assert!(!pilot_direction_is_supported(
            &[candidate],
            &MAIN_GO_METRICS
        ));
    }

    #[test]
    fn full_row_dgp_uses_guardrail_residuals_independently_of_t_metrics() {
        let specs = &MAIN_GO_METRICS[..];
        let dgp = DgpParameters {
            contamination: 0.0,
            shifts: vec![0.0; specs.len()],
            specs: specs.to_vec(),
        };
        let means = vec![0.0; specs.len()];
        let mut first_state = 11;
        let mut second_state = 11;
        let mut first = vec![0.0; specs.len()];
        let mut second = vec![0.0; specs.len()];
        first[0] = 0.3;
        second[0] = 0.3;
        first[5] = -0.05;
        second[5] = 0.05;
        let first_vector = dgp_vector(&first, &means, &dgp, &mut first_state);
        let second_vector = dgp_vector(&second, &means, &dgp, &mut second_state);
        assert_eq!(first_vector[0], second_vector[0]);
        assert_ne!(first_vector[5], second_vector[5]);
    }

    #[test]
    fn positive_golden_vector_covers_both_registered_metric_families() {
        let candidate = block(
            "main-golden",
            &[
                ("T1", Some("0.70")),
                ("T2", Some("0.71")),
                ("T3", Some("0.72")),
                ("T4", Some("0.73")),
            ],
        );
        let main = metric_vector(&candidate, &MAIN_GO_METRICS).expect("main vector");
        let secondary = metric_vector(&candidate, &SECONDARY_GO_METRICS).expect("secondary");
        assert_eq!(main.len(), 24);
        assert_eq!(secondary.len(), 21);
        assert_eq!(main[0], 0.70);
        assert_eq!(main[4], 0.30);
        assert_eq!(main[23], 0.95);
        assert_eq!(secondary[20], 0.95);
    }

    #[test]
    fn strict_reconstruction_rejects_a_missing_metric_source() {
        let mut row = VerifiedRatingRow {
            rating_id: "rating-1".into(),
            study_id: "study".into(),
            blind_packet_id: "packet-1".into(),
            probe_id: "probe-1".into(),
            block_id: "main-1".into(),
            trajectory_id: "trajectory-1".into(),
            rater_id: "rater-1".into(),
            rater_kind: "human".into(),
            import_provenance: "human_import/v1".into(),
            rubric_digest: "sha256:rubric".into(),
            adjudication_ref_or_none: None,
            timepoint: "BASE".into(),
            score_or_none: Some("0.5".into()),
            paired_contrasts: BTreeMap::new(),
            go_metrics: BTreeMap::new(),
            go_metric_source_refs: BTreeMap::new(),
            go_metric_source_digests: BTreeMap::new(),
            missing_reason: None,
        };
        for spec in &MAIN_GO_METRICS {
            row.go_metrics.insert(spec.id, Some("0.2".into()));
            row.go_metric_source_refs.insert(spec.id, "probe-1".into());
            row.go_metric_source_digests.insert(
                spec.id,
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            );
        }
        row.go_metrics.remove(&GoMetricId::ReloadEq01);
        let error = reconstruct_strict_metric_blocks(&[row])
            .expect_err("missing metric must not become a complete block");
        assert_eq!(error.code(), "INCONCLUSIVE_MISSING_GO_METRIC");
    }
}

/// Frozen pre-optimization joint planner loop.
///
/// This is a straight copy of the registered simulation that the optimized
/// implementation replaced, including its per-draw vector allocation and its
/// per-draw recomputation of the deterministic clean value, together with the
/// RNG primitives it draws from. It exists only as the independent oracle for
/// `joint_power_equivalence_tests`, so that bit-for-bit equivalence is
/// established between two independent implementations rather than between two
/// callers of one implementation. The only addition is the observation hook,
/// which consumes no RNG and changes no arithmetic.
#[cfg(test)]
mod legacy_joint_power {
    use super::*;

    pub(super) struct DgpParameters {
        pub(super) contamination: f64,
        pub(super) shifts: Vec<f64>,
        pub(super) specs: Vec<GoMetricSpec>,
    }

    fn next_random(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn sample_index(state: &mut u64, len: usize) -> usize {
        let len = len as u64;
        let limit = u64::MAX - (u64::MAX % len);
        loop {
            let value = next_random(state);
            if value < limit {
                return (value % len) as usize;
            }
        }
    }

    fn unit_random(state: &mut u64) -> f64 {
        next_random(state) as f64 / u64::MAX as f64
    }

    fn metric_vector(block: &PilotBlock, specs: &[GoMetricSpec]) -> Option<Vec<f64>> {
        specs
            .iter()
            .map(|spec| {
                block
                    .go_metrics
                    .get(&spec.id)
                    .and_then(Option::as_deref)
                    .and_then(|value| parse_metric_value(spec, value).ok())
            })
            .collect()
    }

    fn column_means(rows: &[Vec<f64>]) -> Vec<f64> {
        let mut means = vec![0.0; rows.first().map_or(0, Vec::len)];
        for row in rows {
            for (index, value) in row.iter().enumerate() {
                means[index] += value;
            }
        }
        let count = rows.len().max(1) as f64;
        means.iter_mut().for_each(|mean| *mean /= count);
        means
    }

    fn calibrated_shift(
        residuals: &[f64],
        target: f64,
        contamination: f64,
        lower_bound: f64,
        upper_bound: f64,
    ) -> f64 {
        let contamination_target = (lower_bound + upper_bound) / 2.0;
        let clean_target = ((target - contamination * contamination_target)
            / (1.0 - contamination))
            .clamp(lower_bound, upper_bound);
        let mut low = lower_bound - upper_bound.abs() - 1.0;
        let mut high = upper_bound.abs() + 1.0;
        for _ in 0..100 {
            let shift = (low + high) / 2.0;
            let mean = residuals
                .iter()
                .map(|residual| (residual + shift).clamp(lower_bound, upper_bound))
                .sum::<f64>()
                / residuals.len().max(1) as f64;
            if mean < clean_target {
                low = shift;
            } else {
                high = shift;
            }
        }
        (low + high) / 2.0
    }

    pub(super) fn dgp_vector(
        sampled: &[f64],
        means: &[f64],
        dgp: &DgpParameters,
        state: &mut u64,
    ) -> Vec<f64> {
        let contaminated = unit_random(state) < dgp.contamination;
        let mut vector = Vec::with_capacity(sampled.len());
        for (index, spec) in dgp.specs.iter().enumerate() {
            let contamination_value =
                spec.lower_bound + unit_random(state) * (spec.upper_bound - spec.lower_bound);
            let clean = (sampled[index] - means[index] + dgp.shifts[index])
                .clamp(spec.lower_bound, spec.upper_bound);
            vector.push(if contaminated {
                contamination_value
            } else {
                clean
            });
        }
        vector
    }

    pub(super) fn joint_power_successes_traced<F>(
        blocks: &[PilotBlock],
        candidate: u64,
        trials: u64,
        stress: usize,
        seed: u64,
        specs: &[GoMetricSpec],
        mut observe_trial: F,
    ) -> u64
    where
        F: FnMut(&[f64], &[f64], u64),
    {
        if blocks.is_empty() || candidate == 0 {
            return 0;
        }
        let rows = blocks
            .iter()
            .map(|block| metric_vector(block, specs))
            .collect::<Option<Vec<_>>>();
        let Some(rows) = rows else {
            return 0;
        };
        let means = column_means(&rows);
        let contamination = match stress {
            1 => 0.05,
            2 => 0.10,
            _ => 0.0,
        };
        let shifts = specs
            .iter()
            .enumerate()
            .map(|(column, spec)| {
                let residuals = rows
                    .iter()
                    .map(|row| row[column] - means[column])
                    .collect::<Vec<_>>();
                calibrated_shift(
                    &residuals,
                    spec.calibration_target,
                    contamination,
                    spec.lower_bound,
                    spec.upper_bound,
                )
            })
            .collect::<Vec<_>>();
        let dgp = DgpParameters {
            contamination,
            shifts,
            specs: specs.to_vec(),
        };
        let mut state = seed ^ candidate.rotate_left((stress as u32) + 1);
        let mut successes = 0;
        for _ in 0..trials {
            let mut sums = vec![0.0; specs.len()];
            let mut squares = vec![0.0; specs.len()];
            for _ in 0..candidate {
                let sampled = sample_index(&mut state, blocks.len());
                let vector = dgp_vector(&rows[sampled], &means, &dgp, &mut state);
                for (index, value) in vector.iter().enumerate() {
                    sums[index] += value;
                    squares[index] += value * value;
                }
            }
            observe_trial(&sums, &squares, state);
            if joint_go_bounds_pass(&sums, &squares, candidate, specs) {
                successes += 1;
            }
        }
        successes
    }
}

/// Equivalence oracle for the registered empirical-block joint planner loop.
///
/// Every case runs the frozen pre-optimization loop and the optimized loop on
/// the same pilot rows, candidate block count, replicate count, stress level and
/// seed, then requires an identical success count, an identical replicate count
/// and an identical per-replicate sequence of accumulator bits and RNG states.
#[cfg(test)]
mod joint_power_equivalence_tests {
    use super::legacy_joint_power;
    use super::*;

    /// Registered seeds of the screening, secondary-screening and validation
    /// entry points, byte-grouped. They spell the same values as the production
    /// call sites, written there as `0x51_4352_4545_4e`, `0x53_4543_4f_4e_44`
    /// and `0x56_414c_4944_4154`.
    const REGISTERED_SCREENING_SEED: u64 = 0x5143_5245_454e_u64;
    const REGISTERED_SECONDARY_SCREENING_SEED: u64 = 0x5345_434f_4e44_u64;
    const REGISTERED_VALIDATION_SEED: u64 = 0x56_414c_4944_4154_u64;

    /// Fractions include both registered bounds and interior values, so the
    /// clean draw is exercised clamped, unclamped and exactly at a bound.
    const HETEROGENEOUS_FRACTIONS: [f64; 7] = [0.0, 1.0, 0.125, 0.5, 0.875, 0.25, 0.75];

    /// Success counts of the registered seeded run, recorded from the frozen
    /// pre-optimization loop. They are engineering regression pins, not research
    /// evidence.
    const REGISTERED_FROZEN_SUCCESSES: [(u64, u64, u64); 3] = [(0, 0, 1_000), (0, 0, 0), (0, 0, 0)];

    /// Digests of the same registered seeded run, recorded from the frozen
    /// pre-optimization loop: one digest per stress level over the screening,
    /// secondary and validation cases. Engineering regression pins only.
    const REGISTERED_FROZEN_SEQUENCE_DIGESTS: [(&str, &str, &str); 3] = [
        (
            "67277a2d133760960cdf98d955d3f2d5b7d85ba8a1f44c5c76ae1703174c2beb",
            "9756a606bd3c639da82854b6960fe9257920f9d6c6ae700684e5a3d55b279ba6",
            "4f73260028966a67a4540477d0216a79b7de958626331fc2374d5fc5d80114b6",
        ),
        (
            "f0180fd2547f6d3d15d4ce8f375d16f03202892fc2f4a6dd0d6be8ac09b934cb",
            "8f9d118ace8efb836984b7acdefc3c47aefbf42b86a235d4323ef3824795c135",
            "3f5b3c2b44aa118f0fdcf323d9448581d5838926f5fc452fde614afae4ddb56b",
        ),
        (
            "cdbb7642b34b25a3885d184d59c99d20e8abe361c80475c2d8a6cc486452ac7e",
            "35b2626032ae26088c3bf593dc5895981c8ccd37005b6c16cb1f7ead96876e0d",
            "f4415aa827bce59b8ce8ab3ae496dee46e54cf3c01bdf36480fd2aba57f30c7a",
        ),
    ];

    /// Replicate count for the secondary and validation cases of the seeded run.
    /// The screening case keeps the exact registered replicate count; the other
    /// two use a reduced count so the frozen per-draw-allocating loop stays
    /// affordable inside the ordinary suite.
    const REDUCED_GOLDEN_REPLICATES: u64 = 1_000;

    #[derive(Debug, PartialEq, Eq)]
    struct TrialObservation {
        sums: Vec<u64>,
        squares: Vec<u64>,
        state: u64,
    }

    impl TrialObservation {
        fn capture(sums: &[f64], squares: &[f64], state: u64) -> Self {
            Self {
                sums: sums.iter().map(|value| value.to_bits()).collect(),
                squares: squares.iter().map(|value| value.to_bits()).collect(),
                state,
            }
        }
    }

    fn heterogeneous_blocks(specs: &[GoMetricSpec], rows: usize) -> Vec<PilotBlock> {
        (0..rows)
            .map(|row| {
                let go_metrics = specs
                    .iter()
                    .enumerate()
                    .map(|(column, spec)| {
                        let fraction =
                            HETEROGENEOUS_FRACTIONS[(row + column) % HETEROGENEOUS_FRACTIONS.len()];
                        let value =
                            spec.lower_bound + (spec.upper_bound - spec.lower_bound) * fraction;
                        (spec.id, Some(format!("{value:.6}")))
                    })
                    .collect::<BTreeMap<_, _>>();
                PilotBlock {
                    block_id: format!("heterogeneous-{row}"),
                    trajectory_ids: vec![format!("trajectory-{row}")],
                    estimate: Some("0.50".into()),
                    go_metrics,
                    go_metric_source_refs: BTreeMap::new(),
                    go_metric_source_digests: BTreeMap::new(),
                    paired_contrasts: BTreeMap::new(),
                    missing_reason: None,
                    complete: true,
                }
            })
            .collect()
    }

    /// Pilot rows that preserve the registered direction while still differing
    /// row by row, so the seeded run exercises interior clean draws and reaches a
    /// non-zero success count. The registered screen is close to binary at the
    /// registered candidate sizes, so the pinned sequence digest, not the success
    /// count, carries the precision of this regression pin.
    fn positive_pilot_blocks(specs: &[GoMetricSpec], rows: usize) -> Vec<PilotBlock> {
        const JITTER: [f64; 6] = [-0.03, 0.0, 0.02, -0.01, 0.03, -0.02];
        (0..rows)
            .map(|row| {
                let go_metrics = specs
                    .iter()
                    .enumerate()
                    .map(|(column, spec)| {
                        let offset = JITTER[(row * 3 + column) % JITTER.len()];
                        let value = (spec.calibration_target + offset)
                            .clamp(spec.lower_bound, spec.upper_bound);
                        (spec.id, Some(format!("{value:.6}")))
                    })
                    .collect::<BTreeMap<_, _>>();
                PilotBlock {
                    block_id: format!("positive-{row}"),
                    trajectory_ids: vec![format!("trajectory-{row}")],
                    estimate: Some("0.50".into()),
                    go_metrics,
                    go_metric_source_refs: BTreeMap::new(),
                    go_metric_source_digests: BTreeMap::new(),
                    paired_contrasts: BTreeMap::new(),
                    missing_reason: None,
                    complete: true,
                }
            })
            .collect()
    }

    fn frozen_run(
        blocks: &[PilotBlock],
        candidate: u64,
        trials: u64,
        stress: usize,
        seed: u64,
        specs: &[GoMetricSpec],
    ) -> (u64, Vec<TrialObservation>) {
        let mut observed = Vec::new();
        let successes = legacy_joint_power::joint_power_successes_traced(
            blocks,
            candidate,
            trials,
            stress,
            seed,
            specs,
            |sums, squares, state| observed.push(TrialObservation::capture(sums, squares, state)),
        );
        (successes, observed)
    }

    fn optimized_run(
        blocks: &[PilotBlock],
        candidate: u64,
        trials: u64,
        stress: usize,
        seed: u64,
        specs: &[GoMetricSpec],
    ) -> (u64, Vec<TrialObservation>) {
        let mut observed = Vec::new();
        let successes = joint_power_successes_traced(
            blocks,
            candidate,
            trials,
            stress,
            seed,
            specs,
            |sums, squares, state| observed.push(TrialObservation::capture(sums, squares, state)),
        );
        (successes, observed)
    }

    /// Digest of one full replicate sequence: the per-replicate RNG state and
    /// the per-metric accumulator bits, in replicate and metric order.
    fn sequence_digest(observations: &[TrialObservation]) -> String {
        let mut hasher = Sha256::new();
        for observation in observations {
            hasher.update(observation.state.to_le_bytes());
            for value in &observation.sums {
                hasher.update(value.to_le_bytes());
            }
            for value in &observation.squares {
                hasher.update(value.to_le_bytes());
            }
        }
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn assert_same_accumulation_sequence(
        blocks: &[PilotBlock],
        candidate: u64,
        trials: u64,
        stress: usize,
        seed: u64,
        specs: &[GoMetricSpec],
    ) -> (u64, String) {
        let (frozen_successes, frozen) = frozen_run(blocks, candidate, trials, stress, seed, specs);
        let (optimized_successes, optimized) =
            optimized_run(blocks, candidate, trials, stress, seed, specs);
        assert_eq!(
            optimized.len() as u64,
            trials,
            "replicate accounting differs for stress {stress}, candidate {candidate}, seed {seed}"
        );
        assert_eq!(
            optimized.len(),
            frozen.len(),
            "replicate count differs for stress {stress}, candidate {candidate}, seed {seed}"
        );
        for (trial, (optimized_trial, frozen_trial)) in optimized.iter().zip(&frozen).enumerate() {
            assert_eq!(
                optimized_trial, frozen_trial,
                "accumulated sequence diverged at replicate {trial} for stress {stress}, \
                 candidate {candidate}, seed {seed}"
            );
        }
        assert_eq!(
            optimized_successes, frozen_successes,
            "success count differs for stress {stress}, candidate {candidate}, seed {seed}"
        );
        (optimized_successes, sequence_digest(&optimized))
    }

    #[test]
    fn optimized_joint_planner_reproduces_the_frozen_accumulation_sequence() {
        let families: [(&[GoMetricSpec], usize); 2] = [
            (&MAIN_GO_METRICS, VERIFIED_MAIN_PILOT_BLOCKS),
            (&SECONDARY_GO_METRICS, VERIFIED_SECONDARY_PILOT_BLOCKS),
        ];
        let seeds = [
            REGISTERED_SCREENING_SEED,
            REGISTERED_SECONDARY_SCREENING_SEED,
            REGISTERED_VALIDATION_SEED,
            0,
            1,
            u64::MAX,
        ];
        for (specs, rows) in families {
            let blocks = heterogeneous_blocks(specs, rows);
            for stress in 0..REGISTERED_STRESS_LEVELS.len() {
                for seed in seeds {
                    for candidate in [1_u64, 2, 3, 30] {
                        let _ = assert_same_accumulation_sequence(
                            &blocks, candidate, 16, stress, seed, specs,
                        );
                    }
                }
            }
        }
    }

    /// Representative seeded run of the registered planner: the registered
    /// seeds and the registered screening replicate count, across all registered
    /// stress levels and both metric families. The pinned counts and the pinned
    /// per-replicate sequence digests are the frozen-loop values, so a change to
    /// the RNG stream, the arithmetic sequence or the replicate accounting shows
    /// up twice.
    #[test]
    fn optimized_joint_planner_keeps_the_registered_seeded_run_identical() {
        let main_blocks = positive_pilot_blocks(&MAIN_GO_METRICS, VERIFIED_MAIN_PILOT_BLOCKS);
        let secondary_blocks =
            positive_pilot_blocks(&SECONDARY_GO_METRICS, VERIFIED_SECONDARY_PILOT_BLOCKS);
        for stress in 0..REGISTERED_STRESS_LEVELS.len() {
            let screening = assert_same_accumulation_sequence(
                &main_blocks,
                30,
                REGISTERED_SCREENING_REPLICATES,
                stress,
                REGISTERED_SCREENING_SEED,
                &MAIN_GO_METRICS,
            );
            let secondary = assert_same_accumulation_sequence(
                &secondary_blocks,
                30,
                REDUCED_GOLDEN_REPLICATES,
                stress,
                REGISTERED_SECONDARY_SCREENING_SEED,
                &SECONDARY_GO_METRICS,
            );
            let validation = assert_same_accumulation_sequence(
                &main_blocks,
                60,
                REDUCED_GOLDEN_REPLICATES,
                stress,
                REGISTERED_VALIDATION_SEED,
                &MAIN_GO_METRICS,
            );
            assert_eq!(
                (screening.0, secondary.0, validation.0),
                REGISTERED_FROZEN_SUCCESSES[stress]
            );
            assert_eq!(
                (
                    screening.1.as_str(),
                    secondary.1.as_str(),
                    validation.1.as_str()
                ),
                REGISTERED_FROZEN_SEQUENCE_DIGESTS[stress]
            );
            assert_eq!(
                joint_power_successes(
                    &main_blocks,
                    30,
                    REGISTERED_SCREENING_REPLICATES,
                    stress,
                    REGISTERED_SCREENING_SEED,
                    &MAIN_GO_METRICS,
                ),
                screening.0,
                "the untraced entry point must agree with the observed sequence"
            );
        }
    }

    #[test]
    fn optimized_joint_planner_preserves_the_frozen_degenerate_guards() {
        let blocks = heterogeneous_blocks(&MAIN_GO_METRICS, VERIFIED_MAIN_PILOT_BLOCKS);
        let mut incomplete = blocks.clone();
        incomplete[0].go_metrics.remove(&GoMetricId::ReloadEq01);
        let no_blocks: &[PilotBlock] = &[];
        let cases: [(&[PilotBlock], u64); 4] = [
            (&blocks, 0),
            (no_blocks, 0),
            (no_blocks, 30),
            (&incomplete, 30),
        ];
        for (candidate_blocks, candidate) in cases {
            let (frozen_successes, frozen) = frozen_run(
                candidate_blocks,
                candidate,
                8,
                1,
                REGISTERED_SCREENING_SEED,
                &MAIN_GO_METRICS,
            );
            let (optimized_successes, optimized) = optimized_run(
                candidate_blocks,
                candidate,
                8,
                1,
                REGISTERED_SCREENING_SEED,
                &MAIN_GO_METRICS,
            );
            assert_eq!(optimized_successes, frozen_successes);
            assert_eq!(
                optimized_successes,
                0,
                "candidate {candidate} over {} blocks must stay at zero successes",
                candidate_blocks.len()
            );
            assert!(
                optimized.is_empty(),
                "a guarded run must not record replicates"
            );
            assert_eq!(optimized, frozen);
        }
    }
}
