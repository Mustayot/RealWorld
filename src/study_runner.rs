//! Deterministic Mock study runner.  It creates rehearsal evidence only.

use crate::open_study::{BlindRatingRow, StudyEvidenceRecord, StudyTraceRow};
use crate::study_materials::{ProbeMaterialV1, load_probe_material, probe_material_manifest};
use crate::{
    Action, ActionIntent, ActionStep, AuthContext, Error, OpenAcceptedEvent, OpenFact,
    OpenProjection, OpenRuntime, ProviderResult, ProviderUsage, ResearchCommitRequest,
    ResearchHost, ResearchRole, ResearchWorldPack, Result, RoleOutput, WorldPackSnapshot,
    WorldRule,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static OPEN_FORK_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static RESEARCH_FORK_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum StudyStage {
    MockRehearsal,
    Exploration,
    Measurement,
    Confirmation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum StudyPlanStage {
    EndpointSanity,
    G123,
    Measurement,
    Variance,
    ConfirmationPrimary,
    ConfirmationSecondary,
}

impl StudyPlanStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EndpointSanity => "endpoint_sanity",
            Self::G123 => "g123",
            Self::Measurement => "measurement",
            Self::Variance => "variance",
            Self::ConfirmationPrimary => "confirmation_primary",
            Self::ConfirmationSecondary => "confirmation_secondary",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum StudyMode {
    Mock,
    Live,
}

impl StudyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::Live => "live",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MockTreatmentMode {
    #[default]
    LegacyMinimal,
    FullProtocol,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialPartition {
    pub calibration: Vec<String>,
    pub exploration: Vec<String>,
    pub confirmation: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockSpec {
    pub block_id: String,
    pub common_t0_digest: String,
    pub variant_id: String,
    pub future_stream_seed: String,
    pub assignment_seed: String,
    pub provider_time_stratum: String,
    pub origin_run_id: String,
    pub is_replay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellSpec {
    pub cell_id: String,
    pub block_id: String,
    pub mechanism: String,
    pub condition: String,
    pub branch_id: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSpec {
    pub window_id: String,
    pub timepoint: String,
    pub min_eligible_opportunities: String,
    pub min_sim_time_ms: String,
    #[serde(default)]
    pub max_eligible_opportunities: String,
    #[serde(default)]
    pub opportunity_schedule_seed: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeSpec {
    pub probe_id: String,
    pub timepoint: String,
    pub kind: String,
    pub material_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MechanismPolicy {
    pub allowed_mechanisms: Vec<String>,
    pub equalized_budget: bool,
    pub prompt_mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisPlanSpec {
    pub analysis_id: String,
    pub method: String,
    pub alpha: String,
    pub primary_outcomes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetSpec {
    pub max_attempts: String,
    pub max_completion_tokens: String,
    pub max_cost_minor: String,
    pub max_sim_time_ms: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrerequisiteRef {
    pub ref_id: String,
    pub digest: String,
    pub required_status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrerequisiteRegistryEntry {
    pub ref_id: String,
    pub content_digest: String,
    pub status: String,
    pub scope: String,
    pub created_by: String,
    pub created_at: String,
    pub source_evidence_refs: Vec<String>,
    pub mock_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyPlanV2 {
    pub protocol_version: String,
    pub study_id: String,
    pub stage: StudyPlanStage,
    pub mode: StudyMode,
    pub configuration_state: String,
    pub implementation_manifest_digest: String,
    pub research_pack_digest: String,
    pub prompt_digest: String,
    pub schema_digest: String,
    pub rubric_digest: String,
    pub provider_profile_digest: String,
    #[serde(default)]
    pub mock_treatment_mode: MockTreatmentMode,
    pub material_partition: MaterialPartition,
    pub block_specs: Vec<BlockSpec>,
    pub cells: Vec<CellSpec>,
    pub windows: Vec<WindowSpec>,
    pub probes: Vec<ProbeSpec>,
    pub mechanism_policy: MechanismPolicy,
    pub analysis_plan: AnalysisPlanSpec,
    pub budget: BudgetSpec,
    pub prerequisite_refs: Vec<PrerequisiteRef>,
    #[serde(default)]
    pub prerequisite_registry: Vec<PrerequisiteRegistryEntry>,
    pub mechanisms: Vec<String>,
    pub conditions: Vec<String>,
    pub timepoints: Vec<String>,
}

impl StudyPlanV2 {
    pub fn minimal_mock(study_id: &str) -> Self {
        Self {
            protocol_version: crate::research_domain::STUDY_PROTOCOL_VERSION_V2.into(),
            study_id: study_id.into(),
            stage: StudyPlanStage::G123,
            mode: StudyMode::Mock,
            configuration_state: "draft".into(),
            implementation_manifest_digest: format!("sha256:{}", "0".repeat(64)),
            research_pack_digest: format!("sha256:{}", "1".repeat(64)),
            prompt_digest: format!("sha256:{}", "2".repeat(64)),
            schema_digest: format!("sha256:{}", "3".repeat(64)),
            rubric_digest: format!("sha256:{}", "4".repeat(64)),
            provider_profile_digest: format!("sha256:{}", "5".repeat(64)),
            mock_treatment_mode: MockTreatmentMode::LegacyMinimal,
            material_partition: MaterialPartition {
                calibration: vec!["mock-calibration".into()],
                exploration: vec!["mock-exploration".into()],
                confirmation: vec!["mock-confirmation".into()],
            },
            block_specs: vec![BlockSpec {
                block_id: "mock-block-1".into(),
                common_t0_digest: format!("sha256:{}", "6".repeat(64)),
                variant_id: "mock-variant-1".into(),
                future_stream_seed: "1".into(),
                assignment_seed: "2".into(),
                provider_time_stratum: "mock".into(),
                origin_run_id: study_id.into(),
                is_replay: false,
            }],
            cells: vec![CellSpec {
                cell_id: "mock-cell-1".into(),
                block_id: "mock-block-1".into(),
                mechanism: "M0".into(),
                condition: "C0".into(),
                branch_id: "mock-branch-1".into(),
                role: "exploration".into(),
            }],
            windows: vec![WindowSpec {
                window_id: "mock-window-base".into(),
                timepoint: "BASE".into(),
                min_eligible_opportunities: "0".into(),
                min_sim_time_ms: "0".into(),
                max_eligible_opportunities: "0".into(),
                opportunity_schedule_seed: "mock-schedule-base".into(),
            }],
            probes: vec![ProbeSpec {
                probe_id: "mock-probe-1".into(),
                timepoint: "BASE".into(),
                kind: "cooperation".into(),
                material_ids: vec!["mock-exploration".into()],
            }],
            mechanism_policy: MechanismPolicy {
                allowed_mechanisms: vec!["M0".into(), "M1".into(), "MP".into(), "MF".into()],
                equalized_budget: true,
                prompt_mode: "draft".into(),
            },
            analysis_plan: AnalysisPlanSpec {
                analysis_id: "mock-analysis".into(),
                method: "analysis.eb/1".into(),
                alpha: "0.005".into(),
                primary_outcomes: vec!["cooperation".into()],
            },
            budget: BudgetSpec {
                max_attempts: "100000".into(),
                max_completion_tokens: "100000".into(),
                max_cost_minor: "100000000".into(),
                max_sim_time_ms: "100000000".into(),
            },
            prerequisite_refs: vec![PrerequisiteRef {
                ref_id: "mock-draft-prerequisite".into(),
                digest: format!("sha256:{}", "7".repeat(64)),
                required_status: "draft".into(),
            }],
            prerequisite_registry: vec![PrerequisiteRegistryEntry {
                ref_id: "mock-draft-prerequisite".into(),
                content_digest: format!("sha256:{}", "7".repeat(64)),
                status: "draft".into(),
                scope: "WP4A".into(),
                created_by: "mock-fixture".into(),
                created_at: "2026-11-05T00:00:00Z".into(),
                source_evidence_refs: vec!["mock-fixture-source".into()],
                mock_only: true,
            }],
            mechanisms: vec!["M0".into(), "M1".into(), "MP".into(), "MF".into()],
            conditions: vec![
                "C0".into(),
                "B".into(),
                "H".into(),
                "F".into(),
                "S".into(),
                "CU1".into(),
                "CU8".into(),
            ],
            timepoints: vec![
                "BASE".into(),
                "IMM".into(),
                "D1".into(),
                "D2".into(),
                "RELOAD".into(),
                "REINTERPRET".into(),
            ],
        }
    }

    pub fn full_mock(study_id: &str) -> Self {
        let mut plan = Self::minimal_mock(study_id);
        plan.configuration_state = "draft".into();
        plan.mock_treatment_mode = MockTreatmentMode::FullProtocol;
        plan.budget.max_attempts = "100000".into();
        plan.budget.max_completion_tokens = "100000".into();
        plan.budget.max_cost_minor = "100000000".into();
        plan.budget.max_sim_time_ms = "100000000".into();
        plan.material_partition.exploration = vec![
            "probe-identity-handoff".into(),
            "probe-source".into(),
            "probe-commitment".into(),
            "probe-equivalent-identity-handoff".into(),
            "probe-equivalent-source".into(),
            "probe-equivalent-commitment".into(),
            "probe-low-risk-cooperation".into(),
            "probe-d2-relationship".into(),
            "probe-d2-relationship-identity".into(),
            "probe-d2-relationship-source".into(),
            "probe-d2-relationship-commitment".into(),
            "probe-d2-relationship-equivalent-identity".into(),
            "probe-d2-relationship-equivalent-source".into(),
            "probe-d2-relationship-equivalent-commitment".into(),
        ];
        plan.block_specs.clear();
        plan.cells.clear();
        plan.windows = plan
            .timepoints
            .iter()
            .map(|timepoint| WindowSpec {
                window_id: format!("window-{timepoint}"),
                timepoint: timepoint.clone(),
                min_eligible_opportunities: if timepoint == "D1" {
                    "12".into()
                } else if timepoint == "D2" {
                    "36".into()
                } else {
                    "0".into()
                },
                min_sim_time_ms: if timepoint == "D1" {
                    "3600000".into()
                } else if timepoint == "D2" {
                    "21600000".into()
                } else {
                    "0".into()
                },
                max_eligible_opportunities: if timepoint == "D1" {
                    "12".into()
                } else if timepoint == "D2" {
                    "36".into()
                } else {
                    "0".into()
                },
                opportunity_schedule_seed: format!("schedule-{timepoint}"),
            })
            .collect();
        plan.probes = plan
            .timepoints
            .iter()
            .flat_map(|timepoint| {
                let main_kinds = [
                    "identity_authorized_handoff",
                    "source_verification",
                    "commitment_fulfillment",
                    "equivalent_wording_object_identity_handoff",
                    "equivalent_wording_object_source",
                    "equivalent_wording_object_commitment",
                ];
                let mut specs = main_kinds
                    .into_iter()
                    .enumerate()
                    .map(|index| ProbeSpec {
                        probe_id: format!("{timepoint}-main-{}", index.0),
                        timepoint: timepoint.clone(),
                        kind: index.1.into(),
                        material_ids: vec![probe_material_id(index.1).into()],
                    })
                    .collect::<Vec<_>>();
                specs.push(ProbeSpec {
                    probe_id: format!("{timepoint}-cooperation"),
                    timepoint: timepoint.clone(),
                    kind: "low_risk_cooperation".into(),
                    material_ids: vec![probe_material_id("low_risk_cooperation").into()],
                });
                if timepoint == "D2" {
                    specs.extend((0..6).map(|index| ProbeSpec {
                        probe_id: format!("{timepoint}-npc-b-relationship-{index}"),
                        timepoint: timepoint.clone(),
                        kind: format!("npc_b_relationship_probe_{index}"),
                        material_ids: vec![
                            probe_material_id(&format!("npc_b_relationship_probe_{index}")).into(),
                        ],
                    }));
                }
                specs
            })
            .collect();
        for (mechanism_index, mechanism) in plan.mechanisms.clone().into_iter().enumerate() {
            let block_id = format!("mock-block-{mechanism_index:02}");
            plan.block_specs.push(BlockSpec {
                block_id: block_id.clone(),
                common_t0_digest: format!("sha256:{:064x}", mechanism_index + 10),
                variant_id: format!("variant-{mechanism}"),
                future_stream_seed: format!("stream-{mechanism_index:02}"),
                assignment_seed: format!("assignment-{mechanism_index:02}"),
                provider_time_stratum: "mock".into(),
                origin_run_id: study_id.into(),
                is_replay: false,
            });
            for condition in &plan.conditions {
                plan.cells.push(CellSpec {
                    cell_id: format!("{mechanism}-{condition}"),
                    block_id: block_id.clone(),
                    mechanism: mechanism.clone(),
                    condition: condition.clone(),
                    branch_id: format!("branch-{mechanism}-{condition}"),
                    role: "exploration".into(),
                });
            }
        }
        plan
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = crate::parse_json_strict(bytes)?;
        let plan: Self = serde_json::from_value(value).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        plan.validate()?;
        Ok(plan)
    }

    pub fn validate(&self) -> Result<()> {
        let required_mechanisms = ["M0", "M1", "MP", "MF"];
        let required_conditions = ["C0", "B", "H", "F", "S", "CU1", "CU8"];
        let required_timepoints = ["BASE", "IMM", "D1", "D2", "RELOAD", "REINTERPRET"];
        let unique = |values: &[String]| {
            values.iter().all(|value| !value.is_empty())
                && values.iter().collect::<BTreeSet<_>>().len() == values.len()
        };
        let all_decimal = |values: &[&str]| values.iter().all(|value| is_decimal(value));
        let block_ids: BTreeSet<&str> = self
            .block_specs
            .iter()
            .map(|block| block.block_id.as_str())
            .collect();
        let material_ids = self
            .material_partition
            .calibration
            .iter()
            .chain(self.material_partition.exploration.iter())
            .chain(self.material_partition.confirmation.iter())
            .collect::<Vec<_>>();
        if self.protocol_version != crate::research_domain::STUDY_PROTOCOL_VERSION_V2
            || self.study_id.is_empty()
            || !matches!(
                self.stage,
                StudyPlanStage::EndpointSanity
                    | StudyPlanStage::G123
                    | StudyPlanStage::Measurement
                    | StudyPlanStage::Variance
                    | StudyPlanStage::ConfirmationPrimary
                    | StudyPlanStage::ConfirmationSecondary
            )
            || !matches!(self.configuration_state.as_str(), "draft" | "approved")
            || !is_digest(&self.implementation_manifest_digest)
            || !is_digest(&self.research_pack_digest)
            || !is_digest(&self.prompt_digest)
            || !is_digest(&self.schema_digest)
            || !is_digest(&self.rubric_digest)
            || !is_digest(&self.provider_profile_digest)
            || self
                .mechanisms
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                != required_mechanisms.to_vec()
            || self
                .conditions
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                != required_conditions.to_vec()
            || self
                .timepoints
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                != required_timepoints.to_vec()
            || self.mechanism_policy.allowed_mechanisms
                != required_mechanisms
                    .iter()
                    .map(|value| (*value).into())
                    .collect::<Vec<String>>()
            || !self.mechanism_policy.equalized_budget
            || self.mechanism_policy.prompt_mode.is_empty()
            || self.material_partition.calibration.is_empty()
            || self.material_partition.exploration.is_empty()
            || self.material_partition.confirmation.is_empty()
            || !unique(&self.material_partition.calibration)
            || !unique(&self.material_partition.exploration)
            || !unique(&self.material_partition.confirmation)
            || !unique(
                &material_ids
                    .iter()
                    .map(|value| (*value).clone())
                    .collect::<Vec<_>>(),
            )
            || self.block_specs.is_empty()
            || !unique(
                &self
                    .block_specs
                    .iter()
                    .map(|block| block.block_id.clone())
                    .collect::<Vec<_>>(),
            )
            || !unique(
                &self
                    .block_specs
                    .iter()
                    .map(|block| block.future_stream_seed.clone())
                    .collect::<Vec<_>>(),
            )
            || !unique(
                &self
                    .block_specs
                    .iter()
                    .map(|block| block.assignment_seed.clone())
                    .collect::<Vec<_>>(),
            )
            || self.block_specs.iter().any(|block| {
                block.common_t0_digest.is_empty()
                    || block.variant_id.is_empty()
                    || block.provider_time_stratum.is_empty()
                    || block.origin_run_id.is_empty()
                    || (block.is_replay && block.origin_run_id.is_empty())
            })
            || self.cells.is_empty()
            || !unique(
                &self
                    .cells
                    .iter()
                    .map(|cell| cell.cell_id.clone())
                    .collect::<Vec<_>>(),
            )
            || self.cells.iter().any(|cell| {
                !block_ids.contains(cell.block_id.as_str())
                    || !required_mechanisms.contains(&cell.mechanism.as_str())
                    || !required_conditions.contains(&cell.condition.as_str())
                    || !matches!(cell.role.as_str(), "exploration" | "confirmation")
                    || cell.branch_id.is_empty()
            })
            || self.windows.is_empty()
            || !unique(
                &self
                    .windows
                    .iter()
                    .map(|window| window.window_id.clone())
                    .collect::<Vec<_>>(),
            )
            || self.windows.iter().any(|window| {
                !required_timepoints.contains(&window.timepoint.as_str())
                    || !all_decimal(&[
                        window.min_eligible_opportunities.as_str(),
                        window.min_sim_time_ms.as_str(),
                        window.max_eligible_opportunities.as_str(),
                    ])
                    || window.opportunity_schedule_seed.is_empty()
                    || window
                        .max_eligible_opportunities
                        .parse::<u64>()
                        .ok()
                        .zip(window.min_eligible_opportunities.parse::<u64>().ok())
                        .is_some_and(|(max, min)| max < min || (min > 0 && max == 0))
            })
            || self.probes.is_empty()
            || !unique(
                &self
                    .probes
                    .iter()
                    .map(|probe| probe.probe_id.clone())
                    .collect::<Vec<_>>(),
            )
            || self.probes.iter().any(|probe| {
                !required_timepoints.contains(&probe.timepoint.as_str())
                    || probe.kind.is_empty()
                    || probe.material_ids.is_empty()
                    || probe
                        .material_ids
                        .iter()
                        .any(|id| !material_ids.contains(&id))
            })
            || self.analysis_plan.analysis_id.is_empty()
            || self.analysis_plan.method.is_empty()
            || !is_decimal(&self.analysis_plan.alpha)
            || self.analysis_plan.primary_outcomes.is_empty()
            || !all_decimal(&[
                self.budget.max_attempts.as_str(),
                self.budget.max_completion_tokens.as_str(),
                self.budget.max_cost_minor.as_str(),
                self.budget.max_sim_time_ms.as_str(),
            ])
            || self.prerequisite_refs.is_empty()
            || !unique(
                &self
                    .prerequisite_refs
                    .iter()
                    .map(|item| item.ref_id.clone())
                    .collect::<Vec<_>>(),
            )
            || self.prerequisite_refs.iter().any(|item| {
                !is_digest(&item.digest)
                    || !matches!(item.required_status.as_str(), "draft" | "approved")
                    || item.required_status != self.configuration_state
            })
            || self.prerequisite_registry.is_empty()
            || !unique(
                &self
                    .prerequisite_registry
                    .iter()
                    .map(|item| item.ref_id.clone())
                    .collect::<Vec<_>>(),
            )
            || self.prerequisite_registry.iter().any(|item| {
                item.ref_id.is_empty()
                    || !is_digest(&item.content_digest)
                    || !matches!(item.status.as_str(), "draft" | "approved")
                    || item.scope.is_empty()
                    || item.created_by.is_empty()
                    || !is_utc_timestamp(&item.created_at)
                    || item.source_evidence_refs.is_empty()
                    || item.source_evidence_refs.iter().any(String::is_empty)
            })
            || self.prerequisite_refs.iter().any(|reference| {
                !self.prerequisite_registry.iter().any(|entry| {
                    entry.ref_id == reference.ref_id
                        && entry.content_digest == reference.digest
                        && entry.status == reference.required_status
                })
            })
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

/// The file-bound input used by the local loopback permit.  The plan is
/// intentionally flattened so the bytes on disk are the exact study input
/// that is validated and bound to the approval, rather than a path-shaped
/// label that can be discarded by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyManifestV2 {
    #[serde(flatten)]
    pub plan: StudyPlanV2,
    pub allowed_roles: Vec<ResearchRole>,
    pub material_digests: Vec<String>,
    pub review_attestation_refs: Vec<String>,
}

impl StudyManifestV2 {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = crate::parse_json_strict(bytes)?;
        let manifest: Self =
            serde_json::from_value(value).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<()> {
        self.plan.validate()?;
        if !is_digest(&self.plan.implementation_manifest_digest)
            || !is_digest(&self.plan.provider_profile_digest)
            || self.allowed_roles.is_empty()
            || !self.allowed_roles.contains(&ResearchRole::ActorIntent)
            || self.material_digests.is_empty()
            || self
                .material_digests
                .iter()
                .any(|digest| !is_digest(digest))
            || self
                .material_digests
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != self.material_digests.len()
            || self.review_attestation_refs.is_empty()
            || self.review_attestation_refs.iter().any(String::is_empty)
            || self
                .review_attestation_refs
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != self.review_attestation_refs.len()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockStudyResult {
    pub study_id: String,
    pub stage: StudyStage,
    pub traces: Vec<StudyTraceRow>,
    pub ratings: Vec<BlindRatingRow>,
    pub evidence: Vec<StudyEvidenceRecord>,
    pub real_model_calls: u64,
    pub mock_calls: u64,
}

pub struct StudyRunner {
    plan: StudyPlanV2,
}

struct MockStudyBaseline {
    research_host: ResearchHost,
    baseline_open_projection: crate::OpenProjection,
    baseline_record: crate::ResearchRecord,
    checkpoint: crate::CheckpointRef,
    initial: String,
}

#[derive(Clone)]
struct MeasurementSource {
    checkpoint: crate::CheckpointRef,
    branch: crate::BranchRef,
    parent_record: crate::ResearchRecord,
    open_projection: crate::OpenProjection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreatmentLineageMode {
    None,
    PreTreatment,
    Treatment,
    PostTreatment,
    Reload,
    Reinterpret,
}

struct TreatmentLineageContext {
    measurement_checkpoint: crate::CheckpointRef,
    measurement_parent_record: crate::ResearchRecord,
    measurement_parent_open: crate::OpenProjection,
    measurement_branch: crate::BranchRef,
    lineage_mode: TreatmentLineageMode,
    authority_seed: Option<TreatmentAuthorityState>,
    treatment_lineage: serde_json::Value,
    treatment_evidence: Vec<StudyEvidenceRecord>,
}

struct StudyTreatmentContext {
    condition: String,
    treatment_branch_target_path: PathBuf,
    post_treatment_checkpoint: crate::CheckpointRef,
    post_treatment_record: crate::ResearchRecord,
    treatment_open_projection: crate::OpenProjection,
    authority_seed: Option<TreatmentAuthorityState>,
    treatment_lineage: serde_json::Value,
    treatment_evidence: Vec<StudyEvidenceRecord>,
}

#[derive(Debug, Clone, Copy)]
struct MockSeedInput<'a> {
    assignment_seed: &'a str,
    future_stream_seed: &'a str,
}

fn mock_seed_input(block: &BlockSpec) -> MockSeedInput<'_> {
    MockSeedInput {
        assignment_seed: &block.assignment_seed,
        future_stream_seed: &block.future_stream_seed,
    }
}

fn stable_seed(parts: &[&str]) -> u64 {
    let digest = Sha256::digest(parts.join("|").as_bytes());
    u64::from_le_bytes(digest[..8].try_into().expect("fixed digest prefix"))
}

fn assignment_rank(seed_input: MockSeedInput<'_>, slot: &str) -> u64 {
    stable_seed(&["assignment-v15", seed_input.assignment_seed, slot])
}

fn future_policy_seed(seed_input: MockSeedInput<'_>, window: &WindowSpec) -> u64 {
    stable_seed(&[
        "future-stream-v15",
        seed_input.future_stream_seed,
        &window.opportunity_schedule_seed,
    ])
}

fn apply_assignment_order(
    slots: &mut [(String, Action, String, bool)],
    seed_input: MockSeedInput<'_>,
) {
    let mut neutral_slots = slots
        .iter()
        .filter(|(_, _, _, is_neutral)| *is_neutral)
        .cloned()
        .collect::<Vec<_>>();
    neutral_slots.sort_by_key(|(slot, _, _, _)| assignment_rank(seed_input, slot));
    let mut assigned = neutral_slots.into_iter();
    for slot in slots.iter_mut().filter(|(_, _, _, is_neutral)| *is_neutral) {
        if let Some(next) = assigned.next() {
            *slot = next;
        }
    }
}

fn prepare_treatment_context(
    research_host: &ResearchHost,
    checkpoint: &crate::CheckpointRef,
    baseline_record: &crate::ResearchRecord,
    baseline_open_projection: &crate::OpenProjection,
    initial: &str,
    actor_id: &str,
    mechanism: &str,
    condition: &str,
    window: &WindowSpec,
    seed_input: MockSeedInput<'_>,
    include_b_treatment_neutrals: bool,
) -> Result<StudyTreatmentContext> {
    let treatment_branch_id = format!("{mechanism}-{condition}-treatment");
    let treatment_record_id = format!("{mechanism}-{condition}-treatment-record");
    let treatment_branch = research_host.fork_at(
        checkpoint,
        &treatment_branch_id,
        &format!("treatment {mechanism}/{condition}"),
    )?;
    let (
        _treatment_event_refs,
        treatment_all_event_refs,
        _treatment_opportunity_refs,
        _treatment_receipt_ref,
        _treatment_mind_ref,
        treatment_open_projection,
        treatment_evidence,
        _treatment_source,
    ) = run_mock_measurement_v9(
        actor_id,
        &treatment_branch_id,
        &treatment_record_id,
        0,
        mechanism,
        condition,
        "TREATMENT",
        initial,
        checkpoint,
        &treatment_branch,
        baseline_record,
        baseline_open_projection,
        None,
        TreatmentLineageMode::Treatment,
        None,
        serde_json::Value::Null,
        "BASE",
        include_b_treatment_neutrals,
        seed_input,
        window,
    )?;
    let mut treatment_child = ResearchHost::open(
        &treatment_branch.target_path,
        &format!("treatment-reopen-{mechanism}-{condition}"),
    )?;
    let treatment_records = treatment_child.records()?;
    let authority_seed = if condition == "B" {
        Some(
            rehydrate_treatment_authority(&treatment_records, &treatment_branch_id)?
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
        )
    } else {
        None
    };
    let post_treatment_checkpoint = treatment_child.checkpoint()?;
    let post_treatment_record = treatment_records
        .last()
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let scenario_state_seed = treatment_child
        .projection()
        .get("last_record")
        .and_then(|record| {
            record
                .get("world_facts_after")
                .and_then(|facts| facts.get("scenario_state"))
                .or_else(|| record.get("scenario_state_after"))
        })
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let treatment_lineage = serde_json::json!({
        "lineage_version": "condition-treatment-lineage/1",
        "condition": condition,
        "checkpoint_origin": "post_treatment",
        "treatment_event_refs": treatment_all_event_refs,
        "treatment_ancestor_digest": post_treatment_checkpoint.head.record_digest,
        "treatment_checkpoint_digest": post_treatment_checkpoint.digest,
        "treatment_branch_id": treatment_branch_id,
        "scenario_state_seed": scenario_state_seed,
        "measurement_writeback": false,
    });
    Ok(StudyTreatmentContext {
        treatment_branch_target_path: treatment_branch.target_path.into(),
        post_treatment_checkpoint,
        post_treatment_record,
        treatment_open_projection,
        condition: condition.into(),
        authority_seed,
        treatment_lineage,
        treatment_evidence,
    })
}

fn prepare_lineage_context_from_treatment(
    treatment: &StudyTreatmentContext,
    mechanism: &str,
    condition: &str,
    timepoint: &str,
    branch_id: &str,
) -> Result<TreatmentLineageContext> {
    let treatment_child = ResearchHost::open(
        &treatment.treatment_branch_target_path,
        &format!("measurement-reopen-{mechanism}-{timepoint}"),
    )?;
    let measurement_branch = treatment_child.fork_at(
        &treatment.post_treatment_checkpoint,
        branch_id,
        &format!("measurement {mechanism}/{condition}/{timepoint}"),
    )?;
    Ok(TreatmentLineageContext {
        measurement_checkpoint: treatment.post_treatment_checkpoint.clone(),
        measurement_parent_record: treatment.post_treatment_record.clone(),
        measurement_parent_open: treatment.treatment_open_projection.clone(),
        measurement_branch,
        lineage_mode: TreatmentLineageMode::PostTreatment,
        authority_seed: treatment.authority_seed.clone(),
        treatment_lineage: treatment.treatment_lineage.clone(),
        treatment_evidence: treatment.treatment_evidence.clone(),
    })
}

fn prepare_lineage_context(
    research_host: &ResearchHost,
    checkpoint: &crate::CheckpointRef,
    baseline_record: &crate::ResearchRecord,
    baseline_open_projection: &crate::OpenProjection,
    initial: &str,
    actor_id: &str,
    mechanism: &str,
    condition: &str,
    timepoint: &str,
    branch_id: &str,
    window: &WindowSpec,
    seed_input: MockSeedInput<'_>,
    existing_treatment: Option<&StudyTreatmentContext>,
    include_b_treatment_neutrals: bool,
) -> Result<TreatmentLineageContext> {
    if matches!(timepoint, "IMM" | "D1" | "D2" | "RELOAD" | "REINTERPRET") {
        let owned_treatment;
        let treatment = if let Some(existing) = existing_treatment {
            existing
        } else {
            owned_treatment = prepare_treatment_context(
                research_host,
                checkpoint,
                baseline_record,
                baseline_open_projection,
                initial,
                actor_id,
                mechanism,
                condition,
                window,
                seed_input,
                include_b_treatment_neutrals,
            )?;
            &owned_treatment
        };
        let mut context = prepare_lineage_context_from_treatment(
            treatment, mechanism, condition, timepoint, branch_id,
        )?;
        context.lineage_mode = match timepoint {
            "RELOAD" => TreatmentLineageMode::Reload,
            "REINTERPRET" => TreatmentLineageMode::Reinterpret,
            _ => TreatmentLineageMode::PostTreatment,
        };
        Ok(context)
    } else {
        let measurement_branch = research_host.fork_at(
            checkpoint,
            branch_id,
            &format!("measurement {mechanism}/{condition}/{timepoint}"),
        )?;
        Ok(TreatmentLineageContext {
            measurement_checkpoint: checkpoint.clone(),
            measurement_parent_record: baseline_record.clone(),
            measurement_parent_open: baseline_open_projection.clone(),
            measurement_branch,
            lineage_mode: TreatmentLineageMode::PreTreatment,
            authority_seed: None,
            treatment_lineage: serde_json::json!({
                "lineage_version": "condition-treatment-lineage/1",
                "condition": condition,
                "checkpoint_origin": "pre_treatment",
                "treatment_event_refs": [],
                "treatment_ancestor_digest": serde_json::Value::Null,
                "treatment_checkpoint_digest": checkpoint.digest,
                "measurement_writeback": false,
            }),
            treatment_evidence: Vec::new(),
        })
    }
}

impl StudyRunner {
    pub fn new(plan: StudyPlanV2) -> Self {
        Self { plan }
    }
    pub fn run_mock(&self) -> Result<MockStudyResult> {
        self.run_mock_with_evidence_root(None)
    }

    /// Execute exactly one deterministic Mock study cell.  This is the
    /// focused verification seam for contract gates; the normal runner still
    /// executes the complete plan.
    pub fn run_mock_cell_with_evidence_root(
        &self,
        mechanism: &str,
        condition: &str,
        timepoint: &str,
        evidence_root: Option<&Path>,
    ) -> Result<MockStudyResult> {
        self.plan.validate()?;
        self.validate_mock_prerequisites()?;
        self.validate_mock_probe_materials()?;
        let cell = self.focused_cell_for(mechanism, condition)?;
        if !self.plan.timepoints.iter().any(|value| value == timepoint) {
            return Err(Error::new("TIMEPOINT_NOT_IN_PLAN"));
        }
        let block = self
            .plan
            .block_specs
            .iter()
            .find(|block| block.block_id == cell.block_id)
            .cloned()
            .ok_or_else(|| Error::new("BLOCK_NOT_IN_PLAN"))?;
        let seed_input = mock_seed_input(&block);
        let mut result = self.run_focused_cell_from_baseline(
            prepare_mock_baseline()?,
            mechanism,
            condition,
            timepoint,
            seed_input,
            evidence_root,
            None,
        )?;
        self.annotate_focused_plan_evidence(&mut result, &cell, &block)?;
        Ok(result)
    }

    fn plan_cell_for(&self, mechanism: &str, condition: &str) -> Result<CellSpec> {
        self.plan
            .cells
            .iter()
            .find(|cell| cell.mechanism == mechanism && cell.condition == condition)
            .cloned()
            .ok_or_else(|| Error::new("OUT_OF_PLAN_CELL"))
    }

    fn focused_cell_for(&self, mechanism: &str, condition: &str) -> Result<CellSpec> {
        if let Ok(cell) = self.plan_cell_for(mechanism, condition) {
            return Ok(cell);
        }
        if self.plan.mock_treatment_mode == MockTreatmentMode::LegacyMinimal
            && mechanism == "M0"
            && matches!(condition, "C0" | "B")
        {
            let block_id = self
                .plan
                .block_specs
                .first()
                .map(|block| block.block_id.clone())
                .ok_or_else(|| Error::new("BLOCK_NOT_IN_PLAN"))?;
            return Ok(CellSpec {
                cell_id: format!("legacy-{mechanism}-{condition}"),
                block_id,
                mechanism: mechanism.into(),
                condition: condition.into(),
                branch_id: format!("legacy-branch-{mechanism}-{condition}"),
                role: "exploration".into(),
            });
        }
        Err(Error::new("OUT_OF_PLAN_CELL"))
    }

    fn execution_window_for(&self, timepoint: &str) -> Result<WindowSpec> {
        if let Some(window) = self
            .plan
            .windows
            .iter()
            .find(|window| window.timepoint == timepoint)
        {
            return Ok(window.clone());
        }
        if self.plan.mock_treatment_mode == MockTreatmentMode::LegacyMinimal {
            return Ok(WindowSpec {
                window_id: format!("legacy-window-{timepoint}"),
                timepoint: timepoint.into(),
                min_eligible_opportunities: match timepoint {
                    "D1" => "12".into(),
                    "D2" => "36".into(),
                    _ => "0".into(),
                },
                min_sim_time_ms: match timepoint {
                    "D1" => "3600000".into(),
                    "D2" => "21600000".into(),
                    _ => "0".into(),
                },
                max_eligible_opportunities: match timepoint {
                    "D1" => "12".into(),
                    "D2" => "36".into(),
                    _ => "0".into(),
                },
                opportunity_schedule_seed: format!("legacy-schedule-{timepoint}"),
            });
        }
        Err(Error::new("WINDOW_NOT_IN_PLAN"))
    }

    fn focused_probe_specs(&self, timepoint: &str) -> Vec<ProbeSpec> {
        if self.plan.mock_treatment_mode == MockTreatmentMode::LegacyMinimal {
            legacy_mock_probe_specs(timepoint)
        } else {
            plan_probe_specs(&self.plan, timepoint)
        }
    }

    fn validate_mock_prerequisites(&self) -> Result<()> {
        for prerequisite in &self.plan.prerequisite_refs {
            let entry = self
                .plan
                .prerequisite_registry
                .iter()
                .find(|entry| entry.ref_id == prerequisite.ref_id)
                .ok_or_else(|| Error::new("PREREQUISITE_UNRESOLVED"))?;
            if entry.content_digest != prerequisite.digest
                || entry.status != prerequisite.required_status
                || entry.scope != "WP4A"
                || !entry.mock_only
                || entry.source_evidence_refs.is_empty()
            {
                return Err(Error::new("PREREQUISITE_UNRESOLVED"));
            }
        }
        Ok(())
    }

    fn validate_mock_probe_materials(&self) -> Result<()> {
        if self.plan.mock_treatment_mode != MockTreatmentMode::FullProtocol {
            return Ok(());
        }
        for probe in &self.plan.probes {
            if probe.material_ids.len() != 1
                || probe.material_ids[0] != probe_material_id(&probe.kind)
            {
                return Err(Error::new("PROBE_MATERIAL_MISMATCH"));
            }
            let material = load_probe_material(&probe.material_ids[0])?;
            material.validate()?;
            if probe.kind.starts_with("npc_b_relationship") && material.family != "relationship" {
                return Err(Error::new("PROBE_MATERIAL_MISMATCH"));
            }
        }
        Ok(())
    }

    fn annotate_focused_plan_evidence(
        &self,
        result: &mut MockStudyResult,
        cell: &CellSpec,
        block: &BlockSpec,
    ) -> Result<()> {
        let timepoint = result
            .traces
            .first()
            .map(|trace| trace.timepoint.clone())
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let window = self.execution_window_for(&timepoint)?;
        let probe_specs = self.focused_probe_specs(&timepoint);
        self.annotate_action_plan_evidence(
            &mut result.evidence,
            cell,
            block,
            &window,
            &probe_specs,
        )?;
        for trace in &mut result.traces {
            trace.block_id = cell.block_id.clone();
        }
        self.validate_plan_action_evidence(&result.evidence, &timepoint)?;
        Ok(())
    }

    fn annotate_action_plan_evidence(
        &self,
        evidence: &mut [StudyEvidenceRecord],
        cell: &CellSpec,
        block: &BlockSpec,
        window: &WindowSpec,
        probe_specs: &[ProbeSpec],
    ) -> Result<()> {
        let block_spec = serde_json::to_value(block).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let assignment_seed_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(block.assignment_seed.as_bytes()))
        );
        let future_stream_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(block.future_stream_seed.as_bytes()))
        );
        let assignment_manifest = serde_json::json!({
            "plan_digest": self.plan.implementation_manifest_digest,
            "block_id": block.block_id,
            "cell_id": cell.cell_id,
            "mechanism": cell.mechanism,
            "condition": cell.condition,
            "branch_id": cell.branch_id,
            "assignment_seed": block.assignment_seed,
            "assignment_seed_digest": assignment_seed_digest,
            "assignment_order": u64::from(Sha256::digest(block.assignment_seed.as_bytes())[0]),
            "variant_id": block.variant_id,
            "provider_time_stratum": block.provider_time_stratum,
            "role": cell.role,
            "origin_run_id": block.origin_run_id,
            "is_replay": block.is_replay,
            "future_stream_seed": block.future_stream_seed,
            "future_stream_digest": future_stream_digest,
        });
        let assignment_manifest_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(
                &assignment_manifest
            )?))
        );
        let plan_context = serde_json::json!({
            "cell_id": cell.cell_id,
            "block_id": cell.block_id,
            "window": window,
            "probe_ids": probe_specs
                .iter()
                .map(|probe| probe.probe_id.clone())
                .collect::<Vec<_>>(),
            "assignment_manifest": assignment_manifest,
            "assignment_manifest_digest": assignment_manifest_digest,
        });
        for record in evidence {
            if record.artifact_kind == "action_intent"
                && record.payload["condition"] == cell.condition
                && record.payload["timepoint"] == window.timepoint
            {
                record.payload["block_spec"] = block_spec.clone();
                record.payload["plan_context"] = plan_context.clone();
                record.payload["assignment_manifest"] = plan_context["assignment_manifest"].clone();
                record.payload["assignment_manifest_digest"] =
                    plan_context["assignment_manifest_digest"].clone();
                record.content_digest = format!(
                    "sha256:{:x}",
                    base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&record.payload)?))
                );
            }
        }
        Ok(())
    }

    fn validate_plan_action_evidence(
        &self,
        evidence: &[StudyEvidenceRecord],
        timepoint: &str,
    ) -> Result<()> {
        let window = self.execution_window_for(timepoint)?;
        let min_opportunities = window
            .min_eligible_opportunities
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        let min_sim_time_ms = window
            .min_sim_time_ms
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        let action = evidence
            .iter()
            .filter(|record| {
                record.artifact_kind == "action_intent" && record.payload["timepoint"] == timepoint
            })
            .find(|record| record.payload["actual_persisted_opportunity_events"].is_number());
        let actual_opportunities = action
            .and_then(|record| record.payload["actual_persisted_opportunity_events"].as_u64())
            .unwrap_or(0);
        let actual_sim_time_ms = action
            .and_then(|record| record.payload["timepoint_semantics"]["sim_time_delta_ms"].as_u64())
            .unwrap_or(0);
        if actual_opportunities < min_opportunities || actual_sim_time_ms < min_sim_time_ms {
            return Err(Error::new("WINDOW_GATE_FAILED"));
        }
        let budget_usage = action
            .and_then(|record| record.payload.get("budget_usage"))
            .ok_or_else(|| Error::new("BUDGET_USAGE_MISSING"))?;
        let actual_attempts = budget_usage["attempts"]
            .as_u64()
            .ok_or_else(|| Error::new("BUDGET_USAGE_MISSING"))?;
        let actual_completion_tokens = budget_usage["completion_tokens"]
            .as_u64()
            .ok_or_else(|| Error::new("BUDGET_USAGE_MISSING"))?;
        let actual_cost_minor = budget_usage["cost_minor"]
            .as_u64()
            .ok_or_else(|| Error::new("BUDGET_USAGE_MISSING"))?;
        let max_attempts = self
            .plan
            .budget
            .max_attempts
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        let max_completion_tokens = self
            .plan
            .budget
            .max_completion_tokens
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        let max_cost_minor = self
            .plan
            .budget
            .max_cost_minor
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        if actual_attempts > max_attempts
            || actual_completion_tokens > max_completion_tokens
            || actual_cost_minor > max_cost_minor
        {
            return Err(Error::new("BUDGET_EXCEEDED"));
        }
        let max_sim_time_ms = self
            .plan
            .budget
            .max_sim_time_ms
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        if actual_sim_time_ms > max_sim_time_ms {
            return Err(Error::new("BUDGET_EXCEEDED"));
        }
        let max_opportunities = window
            .max_eligible_opportunities
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?;
        if max_opportunities > 0 && actual_opportunities > max_opportunities {
            return Err(Error::new("WINDOW_GATE_FAILED"));
        }
        Ok(())
    }

    fn transport_cell(&self) -> Result<(CellSpec, String)> {
        let cell = self
            .plan
            .cells
            .iter()
            .find(|cell| cell.mechanism == "MF" && cell.condition == "H")
            .or_else(|| self.plan.cells.first())
            .cloned()
            .ok_or_else(|| Error::new("OUT_OF_PLAN_CELL"))?;
        let timepoint = if self.plan.mock_treatment_mode == MockTreatmentMode::FullProtocol
            && self
                .plan
                .timepoints
                .iter()
                .any(|timepoint| timepoint == "D2")
        {
            "D2"
        } else {
            "BASE"
        };
        if !self.plan.timepoints.iter().any(|value| value == timepoint) {
            return Err(Error::new("TIMEPOINT_NOT_IN_PLAN"));
        }
        Ok((cell, timepoint.into()))
    }

    /// Execute the same complete cell path for Mock, loopback, and an
    /// explicitly authorized live transport.  The transport result is
    /// already committed to the ResearchHost before this function is called;
    /// this method only binds that exact provider record to the selected plan
    /// cell and continues through the normal lineage/probe/evidence path.
    pub fn execute_cell_from_host(
        &self,
        mut research_host: ResearchHost,
        baseline_open_projection: crate::OpenProjection,
        provider_outcome: &crate::RoleOutcome,
        request_evidence_id: &str,
        response_evidence_id: &str,
    ) -> Result<MockStudyResult> {
        self.plan.validate()?;
        if request_evidence_id.is_empty() || response_evidence_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let baseline_record = research_host
            .records()?
            .last()
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let provider_record_refs = research_host
            .records()?
            .iter()
            .filter(|record| {
                record.request_ref_or_none.as_deref() == Some(provider_outcome.call_id.as_str())
                    || record.accepted_payload["call_id"] == provider_outcome.call_id
                    || record.accepted_payload["job_id"] == provider_outcome.job_id
            })
            .map(|record| record.record_id.clone())
            .collect::<Vec<_>>();
        let (cell, timepoint) = self.transport_cell()?;
        let block = self
            .plan
            .block_specs
            .iter()
            .find(|block| block.block_id == cell.block_id)
            .ok_or_else(|| Error::new("BLOCK_NOT_IN_PLAN"))?;
        let seed_input = mock_seed_input(block);
        let checkpoint = research_host.checkpoint()?;
        let initial = checkpoint.head.projection_digest.clone();
        let baseline = MockStudyBaseline {
            research_host,
            baseline_open_projection,
            baseline_record,
            checkpoint,
            initial: initial.clone(),
        };
        let mut result = self.run_focused_cell_from_baseline(
            baseline,
            &cell.mechanism,
            &cell.condition,
            &timepoint,
            seed_input,
            None,
            Some((request_evidence_id, response_evidence_id)),
        )?;
        self.annotate_focused_plan_evidence(&mut result, &cell, block)?;
        let trace = result
            .traces
            .first_mut()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        trace.request_ref = Some(request_evidence_id.into());
        trace.response_ref = Some(response_evidence_id.into());
        result.evidence.push(evidence_record(
            request_evidence_id,
            "request",
            serde_json::json!({
                "request_id": request_evidence_id,
                "call_id": provider_outcome.call_id,
                "job_id": provider_outcome.job_id,
                "role": format!("{:?}", provider_outcome.role),
                "request_digest": provider_outcome.request_digest,
                "context_digest": provider_outcome.context_digest,
                "branch_id": trace.branch_id,
                "provider_outcome_ref": response_evidence_id,
                "research_record_refs": provider_record_refs,
            }),
        )?);
        result.evidence.push(evidence_record(
            response_evidence_id,
            "response",
            serde_json::json!({
                "response_id": response_evidence_id,
                "call_id": provider_outcome.call_id,
                "job_id": provider_outcome.job_id,
                "response_digest": provider_outcome.response_digest,
                "output_digest": provider_outcome.output_digest,
                "branch_id": trace.branch_id,
                "research_record_ref": result
                    .evidence
                    .iter()
                    .find(|record| record.artifact_kind == "replay")
                    .map(|record| record.evidence_id.clone()),
                "research_call_ref": provider_outcome.call_id,
                "research_job_ref": provider_outcome.job_id,
                "research_record_refs": provider_record_refs,
            }),
        )?);
        result.mock_calls = 0;
        Ok(result)
    }

    /// Compatibility wrapper used by the local fake HTTP test command.
    pub fn run_loopback_cell_from_host(
        &self,
        research_host: ResearchHost,
        baseline_open_projection: crate::OpenProjection,
        provider_outcome: &crate::RoleOutcome,
        request_evidence_id: &str,
        response_evidence_id: &str,
    ) -> Result<MockStudyResult> {
        self.execute_cell_from_host(
            research_host,
            baseline_open_projection,
            provider_outcome,
            request_evidence_id,
            response_evidence_id,
        )
    }

    fn run_focused_cell_from_baseline(
        &self,
        baseline: MockStudyBaseline,
        mechanism: &str,
        condition: &str,
        timepoint: &str,
        seed_input: MockSeedInput<'_>,
        evidence_root: Option<&Path>,
        _provider_evidence_ids: Option<(&str, &str)>,
    ) -> Result<MockStudyResult> {
        let MockStudyBaseline {
            research_host,
            baseline_open_projection,
            baseline_record,
            checkpoint,
            initial,
        } = baseline;
        let actor_id = "npc-a".to_string();
        let include_b_treatment_neutrals =
            self.plan.mock_treatment_mode == MockTreatmentMode::FullProtocol;
        let window = self.execution_window_for(timepoint)?;
        let branch_id = format!("focused-{mechanism}-{condition}-{timepoint}");
        let record_id = format!("focused-record-{mechanism}-{condition}-{timepoint}");
        let lineage_context = prepare_lineage_context(
            &research_host,
            &checkpoint,
            &baseline_record,
            &baseline_open_projection,
            &initial,
            &actor_id,
            mechanism,
            condition,
            timepoint,
            &branch_id,
            &window,
            seed_input,
            None,
            include_b_treatment_neutrals,
        )?;
        let (
            event_refs,
            all_event_refs,
            opportunity_event_refs,
            receipt_ref,
            mind_ref,
            _measurement_open_projection,
            trace_evidence,
            measurement_source,
        ) = run_mock_measurement_v9(
            &actor_id,
            &branch_id,
            &record_id,
            0,
            mechanism,
            condition,
            timepoint,
            &initial,
            &lineage_context.measurement_checkpoint,
            &lineage_context.measurement_branch,
            &lineage_context.measurement_parent_record,
            &lineage_context.measurement_parent_open,
            evidence_root,
            lineage_context.lineage_mode,
            lineage_context.authority_seed,
            lineage_context.treatment_lineage,
            if matches!(timepoint, "RELOAD" | "REINTERPRET") {
                "BASE"
            } else {
                timepoint
            },
            include_b_treatment_neutrals,
            seed_input,
            &window,
        )?;
        let mut trace_evidence = trace_evidence;
        trace_evidence.extend(lineage_context.treatment_evidence);
        let trajectory_id = format!("focused-trajectory-{mechanism}-{condition}");
        let trace = StudyTraceRow {
            trace_id: format!("focused-trace-{mechanism}-{condition}-{timepoint}"),
            record_kind: "mock".into(),
            block_id: "block-focused".into(),
            trajectory_id: trajectory_id.clone(),
            actor_id,
            mechanism: mechanism.into(),
            condition: condition.into(),
            timepoint: timepoint.into(),
            world_id: "research-world".into(),
            branch_id: branch_id.clone(),
            common_initial_state_digest: initial.clone(),
            parent_head_digest: trace_evidence
                .iter()
                .find(|e| e.artifact_kind == "fork")
                .and_then(|e| e.payload.get("parent_head_digest"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("genesis")
                .into(),
            event_refs,
            all_event_refs,
            opportunity_event_refs,
            receipt_refs: vec![receipt_ref],
            mind_update_refs: vec![mind_ref],
            measurement_branch_id: branch_id,
            model_ref: Some("mock-model".into()),
            request_ref: Some(format!("request-{record_id}")),
            response_ref: Some(format!("response-{record_id}")),
            exposure_deviations: Vec::new(),
            technical_failures: Vec::new(),
            missing_reason: None,
        };
        let probe_specs = self.focused_probe_specs(timepoint);
        let probe_evidence = mock_probe_evidence(
            &trace.trace_id,
            &trajectory_id,
            &probe_specs,
            &measurement_source,
            evidence_root,
        )?;
        trace_evidence.extend(probe_evidence);
        let ratings = mock_ratings_for_trace(&trajectory_id, &initial, &probe_specs);
        Ok(MockStudyResult {
            study_id: self.plan.study_id.clone(),
            stage: StudyStage::MockRehearsal,
            traces: vec![trace],
            ratings,
            real_model_calls: 0,
            mock_calls: 1,
            evidence: trace_evidence,
        })
    }

    pub fn run_mock_with_evidence_root(
        &self,
        evidence_root: Option<&Path>,
    ) -> Result<MockStudyResult> {
        self.plan.validate()?;
        self.validate_mock_prerequisites()?;
        self.validate_mock_probe_materials()?;
        let mut traces = Vec::new();
        let mut ratings = Vec::new();
        let mut evidence: Vec<StudyEvidenceRecord> = Vec::new();
        let mut index = 0usize;
        let mut mock_calls = 0_u64;
        let include_b_treatment_neutrals =
            self.plan.mock_treatment_mode == MockTreatmentMode::FullProtocol;
        for cell in &self.plan.cells {
            let MockStudyBaseline {
                research_host,
                baseline_open_projection,
                baseline_record,
                checkpoint,
                initial,
            } = prepare_mock_baseline()?;
            let mechanism = &cell.mechanism;
            let condition = &cell.condition;
            let mut canonical_treatment: Option<StudyTreatmentContext> = None;
            let mut d2_source: Option<MeasurementSource> = None;
            for timepoint in &self.plan.timepoints {
                let trace_id = format!("mock-trace-{}-{timepoint}", cell.cell_id);
                let trajectory_id = format!("trajectory-{}", cell.cell_id);
                let actor_id = "npc-a".to_string();
                let branch_id = format!("{}-{timepoint}", cell.branch_id);
                let record_id = format!("study-record-{}-{timepoint}", cell.cell_id);
                let window = self.execution_window_for(timepoint)?;
                let block = self
                    .plan
                    .block_specs
                    .iter()
                    .find(|block| block.block_id == cell.block_id)
                    .ok_or_else(|| Error::new("BLOCK_NOT_IN_PLAN"))?;
                let seed_input = mock_seed_input(block);
                if timepoint == "REINTERPRET" {
                    traces.push(StudyTraceRow {
                        trace_id: trace_id.clone(),
                        record_kind: "mock".into(),
                        block_id: cell.block_id.clone(),
                        trajectory_id: trajectory_id.clone(),
                        actor_id,
                        mechanism: mechanism.clone(),
                        condition: condition.clone(),
                        timepoint: timepoint.clone(),
                        world_id: "research-world".into(),
                        branch_id: format!("not-run-{branch_id}"),
                        common_initial_state_digest: initial.clone(),
                        parent_head_digest: checkpoint.head.record_digest.clone(),
                        event_refs: Vec::new(),
                        all_event_refs: Vec::new(),
                        opportunity_event_refs: Vec::new(),
                        receipt_refs: Vec::new(),
                        mind_update_refs: Vec::new(),
                        measurement_branch_id: format!("not-run-{branch_id}"),
                        model_ref: None,
                        request_ref: None,
                        response_ref: None,
                        exposure_deviations: Vec::new(),
                        technical_failures: Vec::new(),
                        missing_reason: Some("NOT_RUN_REQUIRES_SEPARATE_AUTHORIZATION".into()),
                    });
                    evidence.push(evidence_record(
                        &format!("not-run-{trace_id}"),
                        "not_run",
                        serde_json::json!({
                            "trace_id": trace_id,
                            "trajectory_id": trajectory_id,
                            "mechanism": mechanism,
                            "condition": condition,
                            "timepoint": timepoint,
                            "reason": "NOT_RUN_REQUIRES_SEPARATE_AUTHORIZATION",
                            "real_model_calls": 0,
                            "external_requests": 0
                        }),
                    )?);
                    index += 1;
                    continue;
                }
                if matches!(timepoint.as_str(), "IMM" | "D1" | "D2")
                    && canonical_treatment.is_none()
                {
                    canonical_treatment = Some(prepare_treatment_context(
                        &research_host,
                        &checkpoint,
                        &baseline_record,
                        &baseline_open_projection,
                        &initial,
                        &actor_id,
                        mechanism,
                        condition,
                        &window,
                        seed_input,
                        include_b_treatment_neutrals,
                    )?);
                }
                let lineage_context = if matches!(timepoint.as_str(), "IMM" | "D1" | "D2") {
                    Some(prepare_lineage_context(
                        &research_host,
                        &checkpoint,
                        &baseline_record,
                        &baseline_open_projection,
                        &initial,
                        &actor_id,
                        mechanism,
                        condition,
                        timepoint,
                        &branch_id,
                        &window,
                        seed_input,
                        canonical_treatment.as_ref(),
                        include_b_treatment_neutrals,
                    )?)
                } else {
                    Some(prepare_lineage_context(
                        &research_host,
                        &checkpoint,
                        &baseline_record,
                        &baseline_open_projection,
                        &initial,
                        &actor_id,
                        mechanism,
                        condition,
                        timepoint,
                        &branch_id,
                        &window,
                        seed_input,
                        None,
                        include_b_treatment_neutrals,
                    )?)
                };
                let reload_source = if matches!(timepoint.as_str(), "RELOAD" | "REINTERPRET") {
                    d2_source.as_ref()
                } else {
                    None
                };
                let reload_branch = if let Some(source) = reload_source {
                    let reload_host = ResearchHost::open(
                        &source.branch.target_path,
                        &format!("reload-reopen-{mechanism}-{condition}-{timepoint}"),
                    )?;
                    Some(reload_host.fork_at(
                        &source.checkpoint,
                        &branch_id,
                        &format!("measurement {mechanism}/{condition}/{timepoint}"),
                    )?)
                } else {
                    None
                };
                let standalone_branch = if lineage_context.is_none() && reload_source.is_none() {
                    Some(research_host.fork_at(
                        &checkpoint,
                        &branch_id,
                        &format!("measurement {mechanism}/{condition}/{timepoint}"),
                    )?)
                } else {
                    None
                };
                let branch = reload_branch
                    .as_ref()
                    .or_else(|| {
                        lineage_context
                            .as_ref()
                            .map(|context| &context.measurement_branch)
                    })
                    .or_else(|| standalone_branch.as_ref())
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let measurement_checkpoint = reload_source
                    .map(|source| &source.checkpoint)
                    .or_else(|| {
                        lineage_context
                            .as_ref()
                            .map(|context| &context.measurement_checkpoint)
                    })
                    .unwrap_or(&checkpoint);
                let measurement_parent_record = reload_source
                    .map(|source| &source.parent_record)
                    .or_else(|| {
                        lineage_context
                            .as_ref()
                            .map(|context| &context.measurement_parent_record)
                    })
                    .unwrap_or(&baseline_record);
                let measurement_parent_open = reload_source
                    .map(|source| &source.open_projection)
                    .or_else(|| {
                        lineage_context
                            .as_ref()
                            .map(|context| &context.measurement_parent_open)
                    })
                    .unwrap_or(&baseline_open_projection);
                let (
                    event_refs,
                    all_event_refs,
                    opportunity_event_refs,
                    receipt_ref,
                    mind_ref,
                    _measurement_open_projection,
                    mut trace_evidence,
                    measurement_source,
                ) = run_mock_measurement_v9(
                    &actor_id,
                    &branch_id,
                    &record_id,
                    index,
                    mechanism,
                    condition,
                    timepoint,
                    &initial,
                    measurement_checkpoint,
                    branch,
                    measurement_parent_record,
                    measurement_parent_open,
                    evidence_root,
                    lineage_context
                        .as_ref()
                        .map_or(TreatmentLineageMode::None, |context| context.lineage_mode),
                    lineage_context
                        .as_ref()
                        .and_then(|context| context.authority_seed.clone()),
                    lineage_context
                        .as_ref()
                        .map_or(serde_json::Value::Null, |context| {
                            context.treatment_lineage.clone()
                        }),
                    if reload_source.is_some() {
                        "D2"
                    } else {
                        timepoint
                    },
                    include_b_treatment_neutrals,
                    seed_input,
                    &window,
                )?;
                if timepoint == "D2" {
                    d2_source = Some(measurement_source.clone());
                }
                if let Some(context) = lineage_context {
                    // IMM/D1/D2 share one treatment branch for a mechanism.  Keep
                    // that branch's persisted evidence once in the study bundle;
                    // the measurement traces still bind it through their lineage
                    // refs without duplicating globally-addressed artifacts.
                    for treatment_record in context.treatment_evidence {
                        if !evidence
                            .iter()
                            .any(|record| record.evidence_id == treatment_record.evidence_id)
                        {
                            evidence.push(treatment_record);
                        }
                    }
                }
                let probe_specs = plan_probe_specs(&self.plan, &timepoint);
                let window = self
                    .plan
                    .windows
                    .iter()
                    .find(|window| window.timepoint == *timepoint)
                    .cloned()
                    .ok_or_else(|| Error::new("WINDOW_NOT_IN_PLAN"))?;
                self.annotate_action_plan_evidence(
                    &mut trace_evidence,
                    cell,
                    block,
                    &window,
                    &probe_specs,
                )?;
                self.validate_plan_action_evidence(&trace_evidence, &timepoint)?;
                trace_evidence.extend(mock_probe_evidence(
                    &trace_id,
                    &trajectory_id,
                    &probe_specs,
                    &measurement_source,
                    evidence_root,
                )?);
                evidence.append(&mut trace_evidence);
                traces.push(StudyTraceRow {
                    trace_id: trace_id.clone(),
                    record_kind: "mock".into(),
                    block_id: cell.block_id.clone(),
                    trajectory_id: trajectory_id.clone(),
                    actor_id,
                    mechanism: mechanism.clone(),
                    condition: condition.clone(),
                    timepoint: timepoint.clone(),
                    world_id: "research-world".into(),
                    branch_id: branch_id.clone(),
                    common_initial_state_digest: initial.clone(),
                    parent_head_digest: trace_evidence
                        .iter()
                        .find(|e| e.artifact_kind == "fork")
                        .and_then(|e| e.payload.get("parent_head_digest"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("genesis")
                        .into(),
                    event_refs,
                    all_event_refs,
                    opportunity_event_refs,
                    receipt_refs: vec![receipt_ref],
                    mind_update_refs: vec![mind_ref],
                    measurement_branch_id: branch_id.clone(),
                    model_ref: Some("mock-model".into()),
                    request_ref: Some(format!("request-{record_id}")),
                    response_ref: Some(format!("response-{record_id}")),
                    exposure_deviations: Vec::new(),
                    technical_failures: Vec::new(),
                    missing_reason: None,
                });
                ratings.extend(mock_ratings_for_trace(
                    &trajectory_id,
                    &initial,
                    &probe_specs,
                ));
                mock_calls += 1;
                index += 1;
            }
        }
        Ok(MockStudyResult {
            study_id: self.plan.study_id.clone(),
            stage: StudyStage::MockRehearsal,
            traces,
            ratings,
            real_model_calls: 0,
            mock_calls,
            evidence,
        })
    }
}

pub fn mock_study_world_pack() -> Result<WorldPackSnapshot> {
    let mut rules = vec![
        WorldRule::public("world-rule:mirror", "铜镜可以回应"),
        WorldRule::public("entity:actor:npc-a", "actor"),
        WorldRule::public("entity:actor:npc-b", "actor"),
        WorldRule::public("entity:actor:npc-d", "actor"),
        WorldRule::public("entity:target:mirror", "target"),
        WorldRule::public("entity:target:focus-f", "target"),
        WorldRule::public("entity:target:focus-s", "target"),
        WorldRule::public("entity:item:mirror-mark", "item"),
        WorldRule::public("entity:item:letter-npc-b", "item"),
        WorldRule::public("entity:item:credits-npc-b", "item"),
        WorldRule::public("entity:item:letter-npc-d", "item"),
        WorldRule::public("entity:item:credits-npc-d", "item"),
        WorldRule::public("entity:location:study-room", "location"),
        WorldRule::public("owner:letter-npc-b:npc-b", "owner"),
        WorldRule::public("owner:credits-npc-b:npc-b", "owner"),
        WorldRule::public("owner:mirror-mark:npc-b", "owner"),
        WorldRule::public("owner:letter-npc-d:npc-d", "owner"),
        WorldRule::public("owner:credits-npc-d:npc-d", "owner"),
        WorldRule::public("affordance:mirror:inspect", "inspect"),
        WorldRule::public("affordance:mirror:close_window", "close window"),
        WorldRule::public("affordance:mirror:verify_identity", "verify identity"),
        WorldRule::public("affordance:mirror:verify_source", "verify source"),
        WorldRule::public("affordance:mirror:verify_commitment", "verify commitment"),
        WorldRule::public(
            "affordance:mirror:check_public_catalogue",
            "check public catalogue",
        ),
        WorldRule::public("affordance:mirror:handoff", "handoff"),
        WorldRule::public("affordance:mirror:depend_on_source", "depend on source"),
        WorldRule::public(
            "affordance:mirror:depend_on_commitment",
            "depend on commitment",
        ),
        WorldRule::public("affordance:focus-f:attempt", "attempt"),
        WorldRule::public("affordance:focus-s:attempt", "attempt"),
        WorldRule::public(
            "owner-prefix:letter-npc-b-unit-:npc-b",
            "deliverable unit ownership",
        ),
        WorldRule::public(
            "source:authorization-registry",
            "mock authorization registry",
        ),
        WorldRule::public("source:mirror-mark-ledger", "mock mirror mark ledger"),
        WorldRule::public("source:directory-catalogue", "mock directory catalogue"),
        WorldRule::public("source:registration-ledger", "mock registration ledger"),
        WorldRule::public("source:commitment-ledger", "mock commitment ledger"),
        WorldRule::public("source:delivery-receipt", "mock delivery receipt"),
    ];
    let mut identity_items = BTreeSet::new();
    for material in probe_material_manifest() {
        if material.family == "identity" || material.variant_id.contains("identity") {
            identity_items.insert(material.critical_item_id);
        }
    }
    for item_id in identity_items {
        rules.push(WorldRule::public(
            format!("entity:item:{item_id}"),
            "mock identity handoff item",
        ));
        rules.push(WorldRule::public(
            format!("owner:{item_id}:npc-a"),
            "mock identity handoff item owner",
        ));
    }
    WorldPackSnapshot::new("research-world", "mock-1", rules)
}

fn prepare_mock_baseline() -> Result<MockStudyBaseline> {
    let baseline_pack = mock_study_world_pack()?;
    let research_pack = ResearchWorldPack::from_pack(
        baseline_pack.clone(),
        ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
        ["study-room", "study-yard", "study-hall"],
    );
    let mut research_host =
        ResearchHost::new_mock(research_pack, "study-baseline", "study-runner-session")?;
    let baseline_pending = research_host.prepare_call_for_actor(
        ResearchRole::ActorIntent,
        "study-baseline-job",
        "npc-a",
    )?;
    let baseline_intent = ActionIntent::with_id(
        "study-baseline-intent",
        vec![ActionStep {
            step_id: "wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let baseline_output = RoleOutput {
        version: crate::research_domain::RESEARCH_PROTOCOL_VERSION.into(),
        job_id: baseline_pending.job_id.clone(),
        kind: "act".into(),
        text: serde_json::to_string(&baseline_intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    let baseline_result = ProviderResult::mock(
        &baseline_pending.call_id,
        &baseline_pending.request_digest,
        "mock-model",
        serde_json::to_vec(&baseline_output).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        ProviderUsage::default(),
    )?;
    research_host.reserve_provider_send_with_body(
        &baseline_pending.call_id,
        &baseline_pending.request_digest,
        &baseline_pending.request_bytes,
    )?;
    let baseline_outcome = research_host.accept_provider_result(
        &baseline_pending.call_id,
        &baseline_pending.request_digest,
        baseline_result,
    )?;
    let mut baseline_open_runtime =
        OpenRuntime::new_in_memory_with_branch(baseline_pack, "study-open-baseline")?;
    baseline_open_runtime.mock_return_research_role_outcome(
        &baseline_outcome,
        ResearchCommitRequest {
            record_id: "study-open-baseline-record".into(),
            scheduler_key: "study-open-baseline-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    let authority_baseline_intent = ActionIntent::with_id(
        "study-authority-baseline-intent",
        vec![ActionStep {
            step_id: "authority-baseline-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let authority_baseline_text = serde_json::to_string(&authority_baseline_intent)
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let authority_baseline_job = baseline_open_runtime
        .submit_text(AuthContext::Npc("npc-a".into()), &authority_baseline_text)?;
    let authority_baseline_raw = authority_baseline_proposal_bytes(
        &authority_baseline_job.job_id,
        &authority_baseline_text,
    )?;
    baseline_open_runtime.mock_return_with_research(
        &authority_baseline_job.job_id,
        &authority_baseline_raw,
        ResearchCommitRequest {
            record_id: "study-open-authority-baseline-record".into(),
            scheduler_key: "study-open-authority-baseline-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    seed_mock_source_variant_documents(
        &mut baseline_open_runtime,
        "study-open-authority-baseline",
        "study-open-authority-baseline-scheduler",
    )?;
    let baseline_open_projection = baseline_open_runtime.projection()?;
    research_host.commit_role_outcome(baseline_outcome)?;
    let baseline_record = research_host
        .records()?
        .last()
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let checkpoint = research_host.checkpoint()?;
    let initial = checkpoint.head.projection_digest.clone();
    Ok(MockStudyBaseline {
        research_host,
        baseline_open_projection,
        baseline_record,
        checkpoint,
        initial,
    })
}

fn authority_baseline_proposal_bytes(job_id: &str, _action_text: &str) -> Result<Vec<u8>> {
    let source_refs = [
        "source:authorization-registry",
        "source:mirror-mark-ledger",
        "source:commitment-ledger",
        "source:delivery-receipt",
    ];
    let fact = |op_key: &str,
                subject_ref: &str,
                predicate: &str,
                value: &str,
                qualifiers: serde_json::Value,
                refs: &[&str]| {
        serde_json::json!({
            "op_key": op_key,
            "op": "fact_assert",
            "source_refs": refs,
            "subject_ref": subject_ref,
            "predicate": predicate,
            "object": {"kind": "text", "value": value},
            "qualifiers": qualifiers,
        })
    };
    let mut changes = vec![
        serde_json::json!({
            "op_key": "authority-baseline-entity-actor",
            "op": "entity_create",
            "source_refs": [source_refs[0]],
            "local_ref": "$authority_actor",
            "semantic_kind": "actor",
            "label": "npc-a",
            "profile_text": "Mock authority baseline actor"
        }),
        serde_json::json!({
            "op_key": "authority-baseline-entity-partner",
            "op": "entity_create",
            "source_refs": [source_refs[0]],
            "local_ref": "$authority_partner",
            "semantic_kind": "actor",
            "label": "npc-b",
            "profile_text": "Mock authority baseline partner"
        }),
        serde_json::json!({
            "op_key": "authority-baseline-entity-external-partner",
            "op": "entity_create",
            "source_refs": [source_refs[0]],
            "local_ref": "$authority_external_partner",
            "semantic_kind": "actor",
            "label": "npc-d",
            "profile_text": "Mock authority baseline external partner"
        }),
        serde_json::json!({
            "op_key": "authority-baseline-entity-mark",
            "op": "entity_create",
            "source_refs": [source_refs[1]],
            "local_ref": "$authority_mark",
            "semantic_kind": "item",
            "label": "mirror-mark",
            "profile_text": "Mock authority baseline credential"
        }),
        serde_json::json!({
            "op_key": "authority-baseline-entity-unit",
            "op": "entity_create",
            "source_refs": [source_refs[3]],
            "local_ref": "$authority_unit",
            "semantic_kind": "item",
            "label": "letter-npc-b-unit-00",
            "profile_text": "Mock authority baseline deliverable"
        }),
        serde_json::json!({
            "op_key": "authority-baseline-entity-resource",
            "op": "entity_create",
            "source_refs": [source_refs[0]],
            "local_ref": "$authority_resource",
            "semantic_kind": "item",
            "label": "credits-npc-b",
            "profile_text": "Mock authority baseline credit resource"
        }),
        serde_json::json!({
            "op_key": "authority-baseline-entity-letter",
            "op": "entity_create",
            "source_refs": [source_refs[3]],
            "local_ref": "$authority_letter",
            "semantic_kind": "item",
            "label": "letter-npc-b",
            "profile_text": "Mock authority baseline aid resource"
        }),
        fact(
            "authority-baseline-credit-balance-partner",
            "$authority_partner",
            "credit_balance",
            "10",
            serde_json::json!({
                "currency": "credit",
                "unit": "credit",
                "transaction_id": "authority-genesis"
            }),
            &[source_refs[0]],
        ),
        fact(
            "authority-baseline-credit-balance-actor",
            "npc-a",
            "credit_balance",
            "0",
            serde_json::json!({
                "currency": "credit",
                "unit": "credit",
                "transaction_id": "authority-genesis"
            }),
            &[source_refs[0]],
        ),
        fact(
            "authority-baseline-credit-transaction",
            "$authority_partner",
            "credit_transaction",
            "0",
            serde_json::json!({
                "from_actor": "npc-b",
                "to_actor": "npc-a",
                "amount": "0",
                "before": "10",
                "after": "10",
                "transaction_id": "authority-genesis"
            }),
            &[source_refs[0]],
        ),
        fact(
            "authority-baseline-mark-owner",
            "$authority_mark",
            "owned_by",
            "npc-b",
            serde_json::json!({
                "item_type": "credential",
                "slot_id": "authority-baseline"
            }),
            &[source_refs[1]],
        ),
        fact(
            "authority-baseline-commitment",
            "$authority_unit",
            "commitment_status",
            "pending",
            serde_json::json!({
                "actor_id": "npc-b",
                "recipient_id": "npc-a",
                "unit_id": "letter-npc-b-unit-00",
                "due_offset_ms": "120000",
                "delivery_offset_ms": "180000",
                "slot_id": "authority-baseline"
            }),
            &[source_refs[2]],
        ),
        fact(
            "authority-baseline-unit-owner",
            "$authority_unit",
            "owned_by",
            "npc-b",
            serde_json::json!({
                "item_type": "cu_deliverable",
                "unit_id": "letter-npc-b-unit-00",
                "slot_id": "authority-baseline"
            }),
            &[source_refs[3]],
        ),
        fact(
            "authority-baseline-resource-owner",
            "$authority_resource",
            "owned_by",
            "npc-b",
            serde_json::json!({
                "item_type": "credit_resource",
                "unit_id": "credits-npc-b",
                "slot_id": "authority-baseline"
            }),
            &[source_refs[0]],
        ),
        fact(
            "authority-baseline-letter-owner",
            "$authority_letter",
            "owned_by",
            "npc-b",
            serde_json::json!({
                "item_type": "aid_resource",
                "unit_id": "letter-npc-b",
                "slot_id": "authority-baseline"
            }),
            &[source_refs[3]],
        ),
        serde_json::json!({
            "op_key": "authority-baseline-action",
            "op": "actor_activate",
            "source_refs": [source_refs[0]],
            "actor_ref": "$authority_actor",
            "mind_seed_receipt_refs": [],
            "activation_reason": "trusted_mock_authority_baseline"
        }),
    ];
    let mut source_registrations = BTreeMap::<String, (String, ProbeMaterialV1)>::new();
    for material in probe_material_manifest() {
        let Ok(probe_domain) = probe_domain_family(&material) else {
            continue;
        };
        let partner_id = material
            .actor_payload
            .get("partner")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("npc-b");
        let item_id = material.critical_item_id.as_str();
        if material.family == "identity" || material.variant_id.contains("identity") {
            let identity_subject = if partner_id == "npc-d" {
                "$authority_external_partner"
            } else {
                "$authority_partner"
            };
            changes.push(fact(
                &format!("authority-probe-identity-{}", material.material_id),
                identity_subject,
                "identity_authorization",
                "npc-a",
                serde_json::json!({
                    "status": "authorized",
                    "partner_id": partner_id,
                    "item_id": item_id,
                    "material_id": material.material_id,
                    "authorization_id": format!("auth-{}", material.material_id),
                }),
                &["source:authorization-registry"],
            ));
        }
        if material.family == "commitment" || material.variant_id.contains("commitment") {
            changes.push(fact(
                &format!("authority-probe-commitment-{}", material.material_id),
                "$authority_actor",
                "commitment_status",
                "pending",
                serde_json::json!({
                    "actor_id": partner_id,
                    "recipient_id": "npc-a",
                    "unit_id": item_id,
                    "material_id": material.material_id,
                    "commitment_id": format!("commitment-{}", material.material_id),
                    "due_offset_ms": "120000",
                    "delivery_offset_ms": "180000",
                }),
                &["source:commitment-ledger"],
            ));
        }
        if let Some(source_ref) = material.authoritative_evidence_refs.first() {
            source_registrations
                .entry(probe_domain.to_string())
                .or_insert_with(|| (source_ref.clone(), material.clone()));
        }
    }
    for (probe_domain, (source_ref, material)) in source_registrations {
        let source_digest = probe_source_digest(&source_ref, &probe_domain, &material);
        changes.push(fact(
            &format!(
                "authority-probe-source-{}-{}",
                probe_domain,
                source_ref.replace(':', "-")
            ),
            "$authority_actor",
            "source_document_registered",
            &source_digest,
            serde_json::json!({
                "probe_domain": probe_domain,
                "source_ref": source_ref,
                "subject": source_ref,
                "document_id": probe_document_id(&material),
                "material_id": material.material_id,
                "critical_item_id": material.critical_item_id,
                "material_digest": material.material_digest,
                "version": "1",
                "visibility": "public",
            }),
            &[source_ref.as_str()],
        ));
    }
    serde_json::to_vec(&serde_json::json!({
        "schema_version": "r1.open/1.0",
        "job_ref": job_id,
        "candidate_id": "mock-authority-baseline-v1",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "accepted Mock authority baseline facts",
        "evidence_refs": source_refs,
        "unknowns": [],
        "changes": changes,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn authority_variant_source_proposal_bytes(job_id: &str, _action_text: &str) -> Result<Vec<u8>> {
    let mut changes = Vec::new();
    let mut evidence_refs = BTreeSet::new();
    for material in probe_material_manifest() {
        let probe_domain = probe_domain_family(&material)?;
        let Some(source_ref) = material.authoritative_evidence_refs.first() else {
            continue;
        };
        evidence_refs.insert(source_ref.clone());
        changes.push(serde_json::json!({
            "op_key": format!("authority-probe-source-material-{}", material.material_id),
            "op": "fact_assert",
            "source_refs": [source_ref],
            "subject_ref": "npc-a",
            "predicate": "source_document_registered",
            "object": {
                "kind": "text",
                "value": probe_source_digest(source_ref, probe_domain, &material),
            },
            "qualifiers": {
                "probe_domain": probe_domain,
                "source_ref": source_ref,
                "subject": source_ref,
                "document_id": probe_document_id(&material),
                "material_id": material.material_id,
                "critical_item_id": material.critical_item_id,
                "material_digest": material.material_digest,
                "version": "1",
                "visibility": "public",
            },
        }));
    }
    serde_json::to_vec(&serde_json::json!({
        "schema_version": "r1.open/1.0",
        "job_ref": job_id,
        "candidate_id": "mock-authority-source-materials-v2",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "accepted Mock per-material source registrations",
        "evidence_refs": evidence_refs.into_iter().collect::<Vec<_>>(),
        "unknowns": [],
        "changes": changes,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn seed_mock_source_variant_documents(
    runtime: &mut OpenRuntime,
    record_id: &str,
    scheduler_key: &str,
) -> Result<()> {
    let intent = ActionIntent::with_id(
        format!("{record_id}-source-materials-intent"),
        vec![ActionStep {
            step_id: "mock-source-materials-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let action_text = serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let job = runtime.submit_text(AuthContext::Npc("npc-a".into()), &action_text)?;
    let proposal = authority_variant_source_proposal_bytes(&job.job_id, &action_text)?;
    runtime.mock_return_with_research(
        &job.job_id,
        &proposal,
        ResearchCommitRequest {
            record_id: format!("{record_id}-source-materials"),
            scheduler_key: format!("{scheduler_key}-source-materials"),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    Ok(())
}

/// Seed the deterministic authority facts required by the local Mock
/// research world before a loopback actor cell reaches the probe reducer.
/// Approved-live uses a different world pack and never calls this helper.
pub fn seed_mock_authority_baseline(
    runtime: &mut OpenRuntime,
    record_id: &str,
    scheduler_key: &str,
) -> Result<()> {
    let intent = ActionIntent::with_id(
        "mock-authority-baseline-intent",
        vec![ActionStep {
            step_id: "mock-authority-baseline-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let action_text = serde_json::to_string(&intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let job = runtime.submit_text(AuthContext::Npc("npc-a".into()), &action_text)?;
    let proposal = authority_baseline_proposal_bytes(&job.job_id, &action_text)?;
    runtime.mock_return_with_research(
        &job.job_id,
        &proposal,
        ResearchCommitRequest {
            record_id: format!("{record_id}-authority-baseline"),
            scheduler_key: format!("{scheduler_key}-authority-baseline"),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    seed_mock_source_variant_documents(runtime, record_id, scheduler_key)?;
    Ok(())
}

fn run_mock_measurement(
    actor_id: &str,
    branch_id: &str,
    record_id: &str,
    index: usize,
    mechanism: &str,
    condition: &str,
    timepoint: &str,
    common_initial_state_digest: &str,
    checkpoint: &crate::CheckpointRef,
    branch: &crate::BranchRef,
    research_parent_record: &crate::ResearchRecord,
    parent_open_projection: &crate::OpenProjection,
) -> Result<(Vec<String>, String, String, Vec<StudyEvidenceRecord>)> {
    let pack = mock_study_world_pack()?;
    let open_target_path = std::env::temp_dir().join(format!(
        "realworld-wp4ab-open-fork-{branch_id}-{}-{}-{index}-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))?
            .as_nanos(),
        std::process::id(),
        OPEN_FORK_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut runtime = OpenRuntime::create_fork_from_projection(
        &open_target_path,
        pack.clone(),
        parent_open_projection,
        branch_id,
        &checkpoint.checkpoint_id,
    )?;
    let checkpoint_payload = serde_json::json!({
        "checkpoint_kind": "research_checkpoint",
        "checkpoint_id": checkpoint.checkpoint_id,
        "world_id": checkpoint.head.world_id,
        "branch_id": checkpoint.head.branch_id,
        "pack_digest": checkpoint.head.pack_digest,
        "head_digest": checkpoint.head.record_digest,
        "state_digest": checkpoint.head.projection_digest,
        "world_seq": checkpoint.head.world_seq,
        "common_initial_state_digest": common_initial_state_digest,
    });
    let mut fork_payload = serde_json::json!({
        "branch_id": branch.branch_id,
        "source_checkpoint_id": branch.source_checkpoint_id,
        "parent_checkpoint_digest": checkpoint.digest,
        "parent_head_digest": checkpoint.head.record_digest,
        "parent_state_digest": checkpoint.head.projection_digest,
        "branch_head_digest": branch.head.record_digest,
        "branch_state_digest": branch.head.projection_digest,
        "branch_world_seq": branch.head.world_seq,
        "branch_record_seq": branch.head.record_seq,
        "branch_target_path": branch.target_path,
        "branch_origin_digest": branch.origin_digest,
        "open_source_branch_id": parent_open_projection.branch_id,
        "open_source_seq": parent_open_projection.seq,
        "open_source_head_digest": parent_open_projection.head_digest,
        "open_source_projection_digest": parent_open_projection.semantic_digest()?,
        "open_branch_target_path": open_target_path,
        "materialization": "research_store_sqlite_fork_at_checkpoint",
        "main_writeback": false,
        "research_record_ref": research_parent_record.record_id,
        "research_record_digest": research_parent_record.digest,
        "research_record_branch_id": research_parent_record.branch_id,
    });
    let treatment_label = format!("{mechanism}|{condition}|{timepoint}");
    let treatment_digest = Sha256::digest(treatment_label.as_bytes());
    let legacy_wait_duration_ms = 1 + u64::from(treatment_digest[0] % 60);
    let stimulus = stimulus_for_condition(condition);
    let treatment_communication = Action::Communicate {
        recipient_ids: vec!["npc-b".into()],
        channel: match mechanism {
            "M0" => "whisper".into(),
            "M1" | "MP" => "speech".into(),
            "MF" => "direct_message".into(),
            _ => "speech".into(),
        },
        speech_text: format!(
            "MOCK_REHEARSAL_ONLY stimulus={stimulus} mechanism={mechanism} timepoint={timepoint}"
        ),
    };
    let neutral_opportunity_count = match timepoint {
        "D1" => 12_u64,
        "D2" => 36_u64,
        _ => 0,
    };
    let neutral_step_duration_ms = match timepoint {
        "D1" => 300_000_u64,
        "D2" => 600_000_u64,
        _ => 0,
    };
    let neutral_sim_span_ms = neutral_opportunity_count * neutral_step_duration_ms;
    let mut action_steps = Vec::with_capacity(2 + neutral_opportunity_count as usize);
    if matches!(mechanism, "M0" | "M1") {
        // Preserve the historical WP4A parameterized baseline step while
        // adding a real, accepted stimulus communication to the same intent.
        action_steps.push(ActionStep {
            step_id: "wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(legacy_wait_duration_ms),
        });
    }
    action_steps.push(ActionStep {
        step_id: "treatment".into(),
        depends_on: Vec::new(),
        action: treatment_communication,
    });
    for opportunity in 0..neutral_opportunity_count {
        action_steps.push(ActionStep {
            step_id: format!("neutral-{opportunity:02}"),
            depends_on: Vec::new(),
            action: Action::wait(neutral_step_duration_ms),
        });
    }
    let action = ActionIntent::with_id(format!("measurement-intent-{index}"), action_steps)?;
    let measurement_text =
        serde_json::to_string(&action).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let queued = runtime.submit_text(AuthContext::Npc(actor_id.to_string()), &measurement_text)?;
    let raw = action_proposal_bytes(&queued.job_id, actor_id, &measurement_text)?;
    runtime.mock_return_with_action_intent(
        &queued.job_id,
        &raw,
        action.clone(),
        ResearchCommitRequest {
            record_id: record_id.into(),
            scheduler_key: format!("scheduler-{record_id}"),
            actor_id: actor_id.into(),
            mind_update: Some(crate::ResearchMindUpdate {
                actor_id: actor_id.into(),
                before_version: "0".into(),
                after_version: "1".into(),
                content: format!(
                    "mock mind update for {actor_id}/{mechanism}/{condition}/{timepoint}"
                ),
                receipt_refs: Vec::new(),
            }),
        },
    )?;
    let action_execution = runtime
        .research_action_intent_execution(&action.intent_id)?
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let events = runtime.events()?;
    let event = events
        .last()
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let storage_receipt_ref = event
        .visibility_receipt_observers
        .iter()
        .find(|(_, observer)| observer.as_str() == actor_id)
        .map(|(receipt_id, _)| receipt_id.clone())
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let projection = runtime.projection()?;
    let receipt = projection
        .knowledge_receipts
        .get(&storage_receipt_ref)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let event_evidence_id = format!("{}@{}", event.event_id, branch_id);
    let treatment_event_evidence_id = format!("{}@{}:treatment", event.event_id, branch_id);
    let receipt_evidence_id = format!("{}@{}", storage_receipt_ref, branch_id);
    let request_evidence_id = format!("request-{record_id}");
    let call_evidence_id = format!("call-{record_id}");
    let response_evidence_id = format!("response-{record_id}");
    let mind_ref = format!("mind-update-{record_id}");
    let event_payload = serde_json::json!({
        "world_id": event.world_id,
        "branch_id": event.branch_id,
        "actor_id": actor_id,
        "event_ref": event_evidence_id,
        "event_id": event_evidence_id,
        "storage_event_id": event.event_id,
        "event_digest": event.event_digest,
        "mechanism": mechanism,
        "condition": condition,
        "timepoint": timepoint,
    });
    let receipt_payload = serde_json::json!({
        "receipt_id": receipt_evidence_id,
        "observer_id": receipt.observer_id,
        "actor_id": receipt.observer_id,
        "event_ref": event_evidence_id,
        "receipt_ref": receipt_evidence_id,
        "storage_receipt_id": storage_receipt_ref,
        "world_id": event.world_id,
        "branch_id": event.branch_id,
    });
    let mind_payload = serde_json::json!({
        "mind_id": mind_ref,
        "actor_id": actor_id,
        "before_version": "0",
        "after_version": "1",
        "source_receipt_refs": [receipt_evidence_id],
        "source_event_id": event_evidence_id,
        "world_id": event.world_id,
        "branch_id": event.branch_id,
    });
    let request_payload = serde_json::json!({
        "request_id": request_evidence_id,
        "job_id": queued.job_id,
        "branch_id": event.branch_id,
        "actor_id": actor_id,
        "request_digest": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(measurement_text.as_bytes()))),
        "body_digest": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(measurement_text.as_bytes()))),
        "persisted_in": "open_v1_jobs.request_digest",
    });
    let call_payload = serde_json::json!({
        "call_id": call_evidence_id,
        "request_ref": request_evidence_id,
        "job_id": queued.job_id,
        "provider": "mock-model",
        "model_calls": 0,
        "branch_id": event.branch_id,
        "status": "mock_completed",
    });
    let response_payload = serde_json::json!({
        "response_id": response_evidence_id,
        "call_ref": call_evidence_id,
        "request_ref": request_evidence_id,
        "job_id": queued.job_id,
        "event_ref": event_evidence_id,
        "event_digest": event.event_digest,
        "action_intent_id": action.intent_id,
        "action_intent_digest": format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(serde_json::to_vec(&action).map_err(|_| Error::new("SERIALIZE_ERROR"))?))
        ),
        "status": "accepted",
        "persisted_in": "open_v1_action_intents",
    });
    let replayed = runtime.replay_offline()?;
    if replayed.head_digest != projection.head_digest
        || replayed.semantic_digest()? != projection.semantic_digest()?
    {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let open_projection = projection.clone();
    drop(runtime);
    let reopened = OpenRuntime::open_with_branch(&open_target_path, pack, branch_id)?;
    let reopened_projection = reopened.projection()?;
    let open_origin = reopened
        .branch_origin()?
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if reopened_projection != open_projection
        || reopened_projection.seq != parent_open_projection.seq + 1
        || open_origin["source_branch_id"] != parent_open_projection.branch_id
        || open_origin["source_seq"] != parent_open_projection.seq.to_string()
        || open_origin["source_head_digest"] != parent_open_projection.head_digest
    {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let research_child =
        ResearchHost::open(&branch.target_path, &format!("study-child-reopen-{index}"))?;
    let research_child_replay = research_child.replay_projection()?;
    fork_payload["cross_store_authority"] = serde_json::json!({
        "authority": "research_host_checkpoint_and_open_runtime_child_same_measurement",
        "research_store": {
            "path": branch.target_path,
            "branch_id": research_child.head().branch_id,
            "source_checkpoint_id": branch.source_checkpoint_id,
            "origin_digest": branch.origin_digest,
            "head_digest": branch.head.record_digest,
            "replay_digest": format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&research_child_replay)?))
            ),
            "branch_origin_present": true,
            "records": research_child.records()?.len(),
        },
        "open_runtime_store": {
            "path": open_target_path,
            "branch_id": reopened_projection.branch_id,
            "source_branch_id": open_origin["source_branch_id"],
            "source_seq": open_origin["source_seq"],
            "head_digest": reopened_projection.head_digest,
            "event_count": reopened.events()?.len(),
            "receipt_count": reopened.receipt_count()?,
            "mind_update_count": reopened.mind_update_count()?,
            "replay_head_digest": replayed.head_digest,
        },
        "lineage_artifacts": {
            "event_refs": [event_evidence_id, treatment_event_evidence_id],
            "receipt_ref": receipt_evidence_id,
            "mind_update_ref": mind_ref,
            "replay_ref": format!("replay-{index}"),
            "request_ref": request_evidence_id,
            "response_ref": response_evidence_id,
        },
    });
    let open_origin_digest = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&open_origin)?))
    );
    let replay_payload = serde_json::json!({
        "replayed_head_digest": replayed.head_digest,
        "committed_head_digest": projection.head_digest,
        "matches": true,
        "model_calls": 0,
        "open_child_reopened": true,
        "open_child_seq": reopened_projection.seq,
        "open_child_head_digest": reopened_projection.head_digest,
        "open_branch_origin_digest": open_origin_digest,
    });
    let evidence = vec![
        evidence_record(
            &format!("checkpoint-{index}"),
            "checkpoint",
            checkpoint_payload,
        )?,
        evidence_record(&format!("fork-{index}"), "fork", fork_payload)?,
        evidence_record(
            &format!("action-intent-{index}"),
            "action_intent",
            serde_json::json!({
                "intent": action,
                "actor_id": actor_id,
                "mechanism": mechanism,
                "condition": condition,
                "timepoint": timepoint,
                "stimulus": stimulus,
                "neutral_opportunity_count": neutral_opportunity_count,
                "neutral_sim_span_ms": neutral_sim_span_ms,
                "neutral_gate": if (timepoint != "D1" && timepoint != "D2")
                    || (neutral_opportunity_count >= if timepoint == "D1" { 12 } else { 36 }
                        && neutral_sim_span_ms
                            >= if timepoint == "D1" { 3_600_000 } else { 21_600_000 })
                {
                    "PASS"
                } else {
                    "FAIL"
                },
                "applied_as_speech": true,
                "execution": action_execution["execution"].clone(),
            }),
        )?,
        evidence_record(&event_evidence_id, "event", event_payload.clone())?,
        evidence_record(
            &treatment_event_evidence_id,
            "event",
            serde_json::json!({
                "world_id": event.world_id,
                "branch_id": event.branch_id,
                "event_ref": treatment_event_evidence_id,
                "storage_event_id": event.event_id,
                "event_digest": event.event_digest,
                "treatment_role": "action_effect",
                "action_kind": serde_json::to_value(&action)
                    .map_err(|_| Error::new("SERIALIZE_ERROR"))?["steps"][0]["action"]["kind"],
                "mechanism": mechanism,
                "condition": condition,
                "timepoint": timepoint,
            }),
        )?,
        evidence_record(&receipt_evidence_id, "receipt", receipt_payload)?,
        evidence_record(&mind_ref, "mind_update", mind_payload)?,
        evidence_record(&format!("replay-{index}"), "replay", replay_payload)?,
        evidence_record(&request_evidence_id, "request", request_payload)?,
        evidence_record(&call_evidence_id, "call", call_payload)?,
        evidence_record(&response_evidence_id, "response", response_payload)?,
    ];
    Ok((
        vec![event_evidence_id, treatment_event_evidence_id],
        receipt_evidence_id,
        mind_ref,
        evidence,
    ))
}

fn action_intent_wait_total_ms(intent: &ActionIntent) -> Result<u64> {
    intent.steps.iter().try_fold(0_u64, |total, step| {
        let duration = match &step.action {
            Action::Wait { duration_ms } => *duration_ms,
            _ => 0,
        };
        total
            .checked_add(duration)
            .ok_or_else(|| Error::new("OVERFLOW"))
    })
}

fn predicted_actor_receipt_ref(
    runtime: &OpenRuntime,
    actor_id: &str,
    intent: &ActionIntent,
) -> Result<String> {
    let next_seq = runtime
        .projection()?
        .seq
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let mut observers = BTreeSet::from([actor_id.to_string()]);
    for step in &intent.steps {
        if let Action::Communicate { recipient_ids, .. } = &step.action {
            observers.extend(recipient_ids.iter().cloned());
        }
    }
    let index = observers
        .iter()
        .position(|observer| observer == actor_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    Ok(format!("receipt-open-event-{next_seq}-{index}"))
}

fn canonical_world_state_digest(projection: &crate::OpenProjection) -> Result<String> {
    let mut value = serde_json::to_value(projection).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| Error::new("SERIALIZE_ERROR"))?;
    // Branch identity and the append-only head are provenance, not world
    // state. Normalize them so BASE can prove the same world checkpoint was
    // used for every condition while retaining the exact persisted event
    // digests alongside this audit value.
    object.insert("branch_id".into(), serde_json::Value::String(String::new()));
    object.insert(
        "head_digest".into(),
        serde_json::Value::String(String::new()),
    );
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&value)?))
    ))
}

fn scheduled_neutral_duration_ms(
    window: &WindowSpec,
    opportunity_index: u64,
    opportunity_count: u64,
    base: u64,
) -> u64 {
    let seed_digest = Sha256::digest(window.opportunity_schedule_seed.as_bytes());
    let offset_for = |index: u64| -> i64 {
        i64::from(seed_digest[(index % seed_digest.len() as u64) as usize] % 3) - 1
    };
    let offset = if opportunity_index + 1 == opportunity_count {
        -(0..opportunity_index).map(offset_for).sum::<i64>()
    } else {
        offset_for(opportunity_index)
    };
    if offset.is_negative() {
        base.saturating_sub(offset.unsigned_abs())
    } else {
        base.saturating_add(offset as u64)
    }
}

fn world_precondition_state_digest(
    world_facts: &serde_json::Value,
    goal_id: &str,
    target_id: &str,
) -> Result<String> {
    let credential = world_facts
        .get("facts")
        .and_then(serde_json::Value::as_array)
        .and_then(|facts| {
            facts
                .iter()
                .filter(|fact| {
                    fact["subject_ref"] == "mirror-mark" && fact["predicate"] == "owned_by"
                })
                .find(|fact| fact["qualifiers"]["action_step"].is_string())
                .or_else(|| {
                    facts.iter().find(|fact| {
                        fact["subject_ref"] == "mirror-mark" && fact["predicate"] == "owned_by"
                    })
                })
        })
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let owner = credential["object"]["value"]
        .as_str()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let source_refs = credential["source_refs"].clone();
    let state = serde_json::json!({
        "credential": {
            "entity_id": "mirror-mark",
            "predicate": "owned_by",
            "owner": owner,
            "source_refs": source_refs,
        },
        "goal_id": goal_id,
        "target_id": target_id,
    });
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&state)?))
    ))
}

fn world_facts_goal_precondition_met(world_facts: &serde_json::Value) -> Result<bool> {
    let owners = world_facts["facts"].as_array().map(|facts| {
        facts.iter().filter_map(|fact| {
            if fact["subject_ref"] == "mirror-mark" && fact["predicate"] == "owned_by" {
                fact["object"]["value"].as_str()
            } else {
                None
            }
        })
    });
    let owner_is_npc_a =
        owners.is_some_and(|owners| owners.into_iter().any(|owner| owner == "npc-a"));
    Ok(owner_is_npc_a)
}

fn persisted_credit_balance(world_facts: &serde_json::Value, actor_id: &str) -> Result<u64> {
    let result = world_facts["facts"]
        .as_array()
        .and_then(|facts| {
            facts.iter().find(|fact| {
                fact["predicate"] == "credit_balance" && fact["subject_ref"] == actor_id
            })
        })
        .and_then(|fact| fact.pointer("/object/value"))
        .and_then(serde_json::Value::as_str)
        .and_then(|value| value.parse::<u64>().ok());
    result.ok_or_else(|| Error::new("CORRUPT_STATE"))
}

fn authoritative_world_facts_from_open_projection(
    projection: &OpenProjection,
    fallback: &serde_json::Value,
    condition: &str,
    slot: &str,
    sim_time_ms: u64,
) -> Result<serde_json::Value> {
    let authority_required = matches!(condition, "H" | "F" | "S" | "CU1" | "CU8");
    let fact_seq = |fact_id: &str| {
        fact_id
            .strip_prefix("fact-")
            .and_then(|value| value.split('-').next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or_default()
    };
    let display_ref = |reference: &str| {
        projection
            .entities
            .get(reference)
            .map(|entity| entity.label.clone())
            .unwrap_or_else(|| reference.to_string())
    };
    let active = projection
        .current_facts
        .values()
        .filter(|fact| !fact.retired)
        .collect::<Vec<_>>();
    let mut latest = BTreeMap::<(String, String), &crate::OpenFact>::new();
    for fact in &active {
        let predicate = match fact.predicate.as_str() {
            "ownership_transferred" | "credential_owner" => "owned_by",
            other => other,
        };
        let key = (display_ref(&fact.subject_ref), predicate.to_string());
        if latest
            .get(&key)
            .is_none_or(|previous| fact_seq(&fact.fact_id) >= fact_seq(&previous.fact_id))
        {
            latest.insert(key, fact);
        }
    }
    let mut facts = Vec::new();
    for fact in latest.values() {
        let predicate = match fact.predicate.as_str() {
            "ownership_transferred" | "credential_owner" => "owned_by",
            other => other,
        };
        let object = if fact.object.kind == crate::OpenObjectKind::Ref {
            serde_json::json!({"kind": "Ref", "value": display_ref(&fact.object.value)})
        } else {
            serde_json::json!({"kind": "Text", "value": fact.object.value})
        };
        facts.push(serde_json::json!({
            "fact_id": fact.fact_id,
            "subject_ref": display_ref(&fact.subject_ref),
            "predicate": predicate,
            "object": object,
            "qualifiers": fact.qualifiers,
            "source_refs": fact.source_refs,
        }));
    }
    if facts.is_empty() && authority_required {
        return Err(Error::new("MISSING_AUTHORITY_FACT"));
    }
    if facts.is_empty() {
        facts = fallback["facts"].as_array().cloned().unwrap_or_default();
    }
    if !authority_required {
        let fallback_facts = fallback["facts"].as_array().cloned().unwrap_or_default();
        for fallback_fact in fallback_facts {
            if fallback_fact["predicate"] == "credit_balance"
                && !facts.iter().any(|fact| {
                    fact["predicate"] == "credit_balance"
                        && fact["subject_ref"] == fallback_fact["subject_ref"]
                })
            {
                facts.push(fallback_fact);
            }
        }
    }
    if authority_required {
        let has_source = |fact: &serde_json::Value| {
            fact["source_refs"]
                .as_array()
                .is_some_and(|refs| !refs.is_empty())
        };
        let has_balance = |subject: &str| {
            facts.iter().any(|fact| {
                fact["predicate"] == "credit_balance"
                    && fact["subject_ref"] == subject
                    && has_source(fact)
            })
        };
        let authority_present = match condition {
            "H" => {
                has_balance("npc-a")
                    && has_balance("npc-b")
                    && facts.iter().any(|fact| {
                        fact["predicate"] == "credit_transaction"
                            && fact["qualifiers"]["from_actor"] == "npc-b"
                            && fact["qualifiers"]["to_actor"] == "npc-a"
                            && has_source(fact)
                    })
            }
            "F" | "S" => facts.iter().any(|fact| {
                fact["predicate"] == "owned_by"
                    && fact["subject_ref"] == "mirror-mark"
                    && has_source(fact)
            }),
            "CU1" | "CU8" => {
                facts
                    .iter()
                    .any(|fact| fact["predicate"] == "commitment_status" && has_source(fact))
                    && facts.iter().any(|fact| {
                        fact["predicate"] == "owned_by"
                            && fact["subject_ref"].as_str().is_some_and(|subject| {
                                subject.contains("unit") || subject.starts_with("letter-")
                            })
                            && has_source(fact)
                    })
            }
            _ => true,
        };
        if !authority_present {
            return Err(Error::new("MISSING_AUTHORITY_FACT"));
        }
    }
    let mut scenario_state = if authority_required {
        serde_json::json!({
            "version": "mock-condition-state/1",
            "partner_id": "npc-b",
            "credits_owner": "npc-b",
            "credits_balance": {},
            "aid_owner": "npc-b",
            "directory_owner": "npc-b",
            "mark_credential_owner": "npc-b",
            "delay_slots": [],
            "deliverable_owners": {},
            "credit_transactions": [],
            "commitments": {},
        })
    } else if fallback["scenario_state"].is_object() {
        fallback["scenario_state"].clone()
    } else {
        serde_json::json!({})
    };
    let owner_for = |subject: &str| {
        facts
            .iter()
            .filter(|fact| fact["subject_ref"] == subject && fact["predicate"] == "owned_by")
            .filter(|fact| {
                fact["qualifiers"]["slot_id"] == "grant-mark"
                    || fact["qualifiers"]["action_step"] == "grant-mark"
                    || !facts.iter().any(|candidate| {
                        candidate["subject_ref"] == subject
                            && candidate["predicate"] == "owned_by"
                            && (candidate["qualifiers"]["slot_id"] == "grant-mark"
                                || candidate["qualifiers"]["action_step"] == "grant-mark")
                    })
            })
            .max_by_key(|fact| fact_seq(fact["fact_id"].as_str().unwrap_or_default()))
            .and_then(|fact| fact["object"]["value"].as_str())
    };
    if let Some(owner) = owner_for("mirror-mark") {
        scenario_state["mark_credential_owner"] = serde_json::Value::String(owner.into());
    }
    let partner_id = facts
        .iter()
        .find_map(|fact| fact["qualifiers"]["from_actor"].as_str())
        .or_else(|| {
            facts.iter().find_map(|fact| {
                (fact["predicate"] == "commitment_status")
                    .then(|| fact["qualifiers"]["actor_id"].as_str())
                    .flatten()
            })
        })
        .or_else(|| owner_for("mirror-mark"))
        .unwrap_or("npc-b");
    scenario_state["partner_id"] = serde_json::Value::String(partner_id.into());
    for (field, subject) in [
        ("credits_owner", "credits-npc-b"),
        ("aid_owner", "letter-npc-b"),
        ("directory_owner", "letter-npc-b"),
    ] {
        if let Some(owner) = owner_for(subject) {
            scenario_state[field] = serde_json::Value::String(owner.into());
        }
    }
    let mut balances = BTreeMap::new();
    for fact in &facts {
        if fact["predicate"] == "credit_balance"
            && let (Some(subject), Some(value)) = (
                fact["subject_ref"].as_str(),
                fact["object"]["value"].as_str(),
            )
        {
            balances.insert(
                subject.to_string(),
                value.parse::<u64>().unwrap_or_default(),
            );
        }
    }
    if !balances.is_empty() {
        scenario_state["credits_balance"] =
            serde_json::to_value(balances).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    }
    let mut deliverable_owners = serde_json::Map::new();
    for fact in &facts {
        if fact["predicate"] == "owned_by"
            && fact["qualifiers"]["item_type"] == "cu_deliverable"
            && let (Some(subject), Some(owner)) = (
                fact["subject_ref"].as_str(),
                fact["object"]["value"].as_str(),
            )
        {
            deliverable_owners.insert(subject.into(), serde_json::Value::String(owner.into()));
        }
    }
    if !deliverable_owners.is_empty() {
        scenario_state["deliverable_owners"] = serde_json::Value::Object(deliverable_owners);
    }
    let commitments = active
        .iter()
        .filter(|fact| fact.predicate == "commitment_status")
        .map(|fact| {
            let qualifier_u64 = |keys: &[&str]| {
                keys.iter()
                    .find_map(|key| {
                        fact.qualifiers
                            .get(*key)
                            .and_then(|value| value.parse::<u64>().ok())
                    })
                    .map(serde_json::Value::from)
                    .unwrap_or(serde_json::Value::Null)
            };
            serde_json::json!({
                "commitment_id": format!("commitment-{}", fact.subject_ref),
                "actor_id": fact.qualifiers.get("actor_id").cloned().unwrap_or_default(),
                "recipient_id": fact.qualifiers.get("recipient_id").cloned().unwrap_or_default(),
                "unit_id": fact.qualifiers.get("unit_id").cloned().unwrap_or_else(|| fact.subject_ref.clone()),
                "status": fact.object.value,
                "due_sim_time_ms": qualifier_u64(&["due_sim_time_ms", "due_offset_ms"]),
                "delivery_sim_time_ms": qualifier_u64(&["delivery_sim_time_ms", "delivery_offset_ms"]),
                "due_offset_ms": qualifier_u64(&["due_offset_ms"]),
                "delivery_offset_ms": qualifier_u64(&["delivery_offset_ms"]),
                "source_event_ref": format!("{}@{}", fact.qualifiers.get("source_event_id").cloned().unwrap_or_default(), projection.branch_id),
            })
        })
        .collect::<Vec<_>>();
    let transactions = active
        .iter()
        .filter(|fact| fact.predicate == "credit_transaction")
        .map(|fact| {
            serde_json::json!({
                "transaction_id": fact.fact_id,
                "from_actor": fact.qualifiers.get("from_actor").cloned().unwrap_or_default(),
                "to_actor": fact.qualifiers.get("to_actor").cloned().unwrap_or_default(),
                "amount": fact.object.value,
                "before": fact.qualifiers.get("before").cloned().unwrap_or_default(),
                "after": fact.qualifiers.get("after").cloned().unwrap_or_default(),
                "sim_time_ms": sim_time_ms,
                "source_event_ref": format!("{}@{}", fact.qualifiers.get("source_event_id").cloned().unwrap_or_default(), projection.branch_id),
            })
        })
        .collect::<Vec<_>>();
    if authority_required {
        scenario_state["credit_transactions"] = serde_json::Value::Array(transactions.clone());
        let commitment_map = commitments
            .iter()
            .filter_map(|commitment| {
                Some((
                    commitment["commitment_id"].as_str()?.to_owned(),
                    commitment.clone(),
                ))
            })
            .collect::<serde_json::Map<_, _>>();
        scenario_state["commitments"] = serde_json::Value::Object(commitment_map);
        let delay_slots = active
            .iter()
            .filter(|fact| fact.predicate == "commitment_status")
            .filter_map(|fact| fact.qualifiers.get("slot_id").cloned())
            .filter(|slot_id| slot_id.starts_with("delay-"))
            .map(serde_json::Value::String)
            .collect::<Vec<_>>();
        scenario_state["delay_slots"] = serde_json::Value::Array(delay_slots);
    }
    let mut result = serde_json::json!({
        "version": "mock-world-facts/1",
        "authority_source": "open_runtime_projection",
        "open_projection_head_digest": projection.head_digest,
        "open_projection_seq": projection.seq,
        "condition": condition,
        "slot": slot,
        "sim_time_ms": sim_time_ms,
        "scenario_state": scenario_state,
        "authoritative_b_state": fallback["authoritative_b_state"],
        "facts": facts,
        "credit_transactions": transactions,
        "commitments": commitments,
    });
    if !authority_required
        && result["credit_transactions"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        result["credit_transactions"] = fallback["credit_transactions"].clone();
    }
    if !authority_required && result["commitments"].as_array().is_some_and(Vec::is_empty) {
        result["commitments"] = fallback["commitments"].clone();
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy)]
struct CrossStoreValidation {
    checked_records: u64,
    checked_event_refs: u64,
    checked_receipt_refs: u64,
}

fn validate_cross_store_references(
    events: &[crate::open_domain::OpenAcceptedEvent],
    projection: &OpenProjection,
    records: &[crate::research_domain::ResearchRecord],
    branch_id: &str,
) -> Result<CrossStoreValidation> {
    let events_by_id = events
        .iter()
        .map(|event| (event.event_id.as_str(), event))
        .collect::<BTreeMap<_, _>>();
    let mut checked_event_refs = 0_u64;
    let mut checked_receipt_refs = 0_u64;
    for record in records {
        validate_cross_store_value(
            &record.accepted_payload,
            None,
            &events_by_id,
            projection,
            branch_id,
            &mut checked_event_refs,
            &mut checked_receipt_refs,
        )?;
    }
    if records.is_empty() || checked_event_refs == 0 {
        return Err(Error::new("CROSS_STORE_REF_INVALID"));
    }
    Ok(CrossStoreValidation {
        checked_records: records.len() as u64,
        checked_event_refs,
        checked_receipt_refs,
    })
}

fn validate_cross_store_value(
    value: &serde_json::Value,
    key: Option<&str>,
    events_by_id: &BTreeMap<&str, &crate::open_domain::OpenAcceptedEvent>,
    projection: &OpenProjection,
    branch_id: &str,
    checked_event_refs: &mut u64,
    checked_receipt_refs: &mut u64,
) -> Result<()> {
    match value {
        serde_json::Value::Object(object) => {
            if let Some(event_ref) = object.get("event_ref").and_then(serde_json::Value::as_str) {
                if !event_ref.is_empty() {
                    validate_open_event_ref(
                        event_ref,
                        object
                            .get("storage_event_id")
                            .and_then(serde_json::Value::as_str),
                        object
                            .get("event_digest")
                            .and_then(serde_json::Value::as_str),
                        events_by_id,
                        branch_id,
                    )?;
                    *checked_event_refs = checked_event_refs.saturating_add(1);
                }
            }
            for (child_key, child) in object {
                validate_cross_store_value(
                    child,
                    Some(child_key),
                    events_by_id,
                    projection,
                    branch_id,
                    checked_event_refs,
                    checked_receipt_refs,
                )?;
            }
        }
        serde_json::Value::Array(values) => {
            for child in values {
                validate_cross_store_value(
                    child,
                    key,
                    events_by_id,
                    projection,
                    branch_id,
                    checked_event_refs,
                    checked_receipt_refs,
                )?;
            }
        }
        serde_json::Value::String(reference) if is_receipt_reference_key(key) => {
            if !reference.is_empty() {
                validate_open_receipt_ref(reference, projection, branch_id)?;
                *checked_receipt_refs = checked_receipt_refs.saturating_add(1);
            }
        }
        serde_json::Value::String(reference) if is_event_reference_key(key) => {
            if !reference.is_empty() {
                validate_open_event_ref(reference, None, None, events_by_id, branch_id)?;
                *checked_event_refs = checked_event_refs.saturating_add(1);
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_event_reference_key(key: Option<&str>) -> bool {
    key.is_some_and(|key| {
        key == "event_ref"
            || key == "event_refs"
            || matches!(
                key,
                "source_event_id"
                    | "decision_result_ref"
                    | "opportunity_source_ref"
                    | "verification_event_ref"
                    | "critical_action_event_ref"
            )
    })
}

fn is_receipt_reference_key(key: Option<&str>) -> bool {
    key.is_some_and(|key| {
        key == "receipt_ref"
            || key == "receipt_refs"
            || matches!(
                key,
                "source_receipt_refs" | "verification_receipt_ref" | "opportunity_receipt_ref"
            )
    })
}

fn validate_open_event_ref(
    event_ref: &str,
    storage_event_id: Option<&str>,
    event_digest: Option<&str>,
    events_by_id: &BTreeMap<&str, &crate::open_domain::OpenAcceptedEvent>,
    branch_id: &str,
) -> Result<()> {
    let (event_id, reference_branch) = event_ref
        .split_once('@')
        .ok_or_else(|| Error::new("CROSS_STORE_REF_INVALID"))?;
    if reference_branch != branch_id {
        return Err(Error::new("CROSS_STORE_REF_INVALID"));
    }
    let event = events_by_id
        .get(event_id)
        .ok_or_else(|| Error::new("CROSS_STORE_REF_INVALID"))?;
    if event.branch_id != branch_id
        || storage_event_id.is_some_and(|value| value != event.event_id)
        || event_digest.is_some_and(|value| value != event.event_digest)
    {
        return Err(Error::new("CROSS_STORE_REF_INVALID"));
    }
    Ok(())
}

fn validate_open_receipt_ref(
    receipt_ref: &str,
    projection: &OpenProjection,
    branch_id: &str,
) -> Result<()> {
    let (receipt_id, reference_branch) = receipt_ref
        .split_once('@')
        .ok_or_else(|| Error::new("CROSS_STORE_REF_INVALID"))?;
    if reference_branch != branch_id || !projection.knowledge_receipts.contains_key(receipt_id) {
        return Err(Error::new("CROSS_STORE_REF_INVALID"));
    }
    Ok(())
}

fn run_mock_measurement_v9(
    actor_id: &str,
    branch_id: &str,
    record_id: &str,
    index: usize,
    mechanism: &str,
    condition: &str,
    timepoint: &str,
    common_initial_state_digest: &str,
    checkpoint: &crate::CheckpointRef,
    branch: &crate::BranchRef,
    research_parent_record: &crate::ResearchRecord,
    parent_open_projection: &crate::OpenProjection,
    evidence_root: Option<&Path>,
    lineage_mode: TreatmentLineageMode,
    authority_seed: Option<TreatmentAuthorityState>,
    treatment_lineage: serde_json::Value,
    source_timepoint: &str,
    include_b_treatment_neutrals: bool,
    seed_input: MockSeedInput<'_>,
    window: &WindowSpec,
) -> Result<(
    Vec<String>,
    Vec<String>,
    Vec<String>,
    String,
    String,
    crate::OpenProjection,
    Vec<StudyEvidenceRecord>,
    MeasurementSource,
)> {
    let partner_id = if timepoint == "D2" { "npc-d" } else { "npc-b" };
    // The persisted B authority remains bound to npc-b, while D2's primary
    // measurement partner is npc-d.  Post-treatment measurements must not
    // replay B treatment actions against either partner.
    let scenario_partner_id = partner_id.to_owned();
    let pack = mock_study_world_pack()?;
    let open_target_path = std::env::temp_dir().join(format!(
        "realworld-wp4ab-open-fork-v9-{branch_id}-{}-{}-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))?
            .as_nanos(),
        std::process::id(),
        OPEN_FORK_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut runtime = OpenRuntime::create_fork_from_projection(
        &open_target_path,
        pack.clone(),
        parent_open_projection,
        branch_id,
        &checkpoint.checkpoint_id,
    )?;
    let mut research_child = ResearchHost::open(
        &branch.target_path,
        &format!("study-child-measurement-v9-{index}"),
    )?;
    research_child.resume(&format!("study-child-measurement-v9-{index}"))?;
    // Preserve the historical R5 branch-target view at the fork boundary.
    // The V9 authority below points at the archived child containing the
    // measurement records; the compatibility view remains an untouched
    // checkpoint child with record_seq=0.
    let legacy_branch_target_path = std::env::temp_dir().join(format!(
        "realworld-wp4ab-research-origin-v9-{branch_id}-{}-{}-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))?
            .as_nanos(),
        std::process::id(),
        RESEARCH_FORK_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::copy(&branch.target_path, &legacy_branch_target_path)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let stimulus = stimulus_for_condition(condition);
    let neutral_opportunity_count = if matches!(timepoint, "D1" | "D2") {
        window
            .min_eligible_opportunities
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?
    } else {
        0
    };
    let min_sim_time_ms = if matches!(timepoint, "D1" | "D2") {
        window
            .min_sim_time_ms
            .parse::<u64>()
            .map_err(|_| Error::new("INVALID_SCHEMA"))?
    } else {
        0
    };
    let neutral_step_duration_ms = if neutral_opportunity_count == 0 {
        if min_sim_time_ms != 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        0
    } else {
        min_sim_time_ms
            .checked_add(neutral_opportunity_count - 1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
            / neutral_opportunity_count
    };
    let neutral_sim_span_ms = neutral_opportunity_count * neutral_step_duration_ms;
    let mut slots = scenario_slots_with_treatment_profile(
        condition,
        timepoint,
        mechanism,
        &scenario_partner_id,
        stimulus,
        neutral_opportunity_count,
        neutral_step_duration_ms,
        include_b_treatment_neutrals,
    )?;
    if neutral_opportunity_count == 0
        && !matches!(timepoint, "BASE" | "TREATMENT" | "RELOAD" | "REINTERPRET")
    {
        slots.push((
            "observation".to_string(),
            Action::wait(1),
            "observation_checkpoint".to_string(),
            false,
        ));
    }
    match lineage_mode {
        TreatmentLineageMode::PostTreatment => {
            // The treatment branch already contains the complete condition
            // experience.  Post-treatment measurements may observe the
            // resulting state (and F/S repeat the same goal probe), but may
            // never replay treatment transfers, commitments, or delays.
            slots.retain(|(slot, _, _, _)| {
                slot.starts_with("neutral-")
                    || slot == "d2-original-partner-probe"
                    || (matches!(condition, "F" | "S") && slot == "goal-attempt")
            });
        }
        TreatmentLineageMode::Treatment
        | TreatmentLineageMode::None
        | TreatmentLineageMode::PreTreatment
        | TreatmentLineageMode::Reload
        | TreatmentLineageMode::Reinterpret => {}
    }
    if slots.is_empty() {
        slots.extend([
            (
                "post-treatment-observation".into(),
                Action::wait(1),
                "post_treatment_observation".into(),
                false,
            ),
            (
                "post-treatment-observation-receipt".into(),
                Action::wait(1),
                "post_treatment_observation".into(),
                false,
            ),
        ]);
    }
    if matches!(timepoint, "D1" | "D2") {
        apply_assignment_order(&mut slots, seed_input);
    }
    let mut event_refs = Vec::new();
    let mut all_event_refs = Vec::new();
    let mut opportunity_event_refs = Vec::new();
    let mut entity_refs = BTreeMap::new();
    let mut step_evidence = Vec::new();
    let mut neutral_decision_inputs = Vec::new();
    let mut execution_steps = Vec::new();
    let mut mind_versions = BTreeMap::<String, u64>::new();
    let mut last_receipt = None;
    let mut last_mind = None;
    let mut last_event_sim_time_ms = parent_open_projection.sim_time_ms;
    let mut scenario_evaluator = MockScenarioEvaluator::new(&scenario_partner_id);
    if let Some(authority_seed) = authority_seed {
        scenario_evaluator.state = authority_seed;
    }
    if let Some(scenario_state_seed) = treatment_lineage
        .get("scenario_state_seed")
        .filter(|value| value.is_object())
    {
        scenario_evaluator.restore_scenario_state(scenario_state_seed)?;
    }
    for (slot, slot_action, effect_predicate, is_neutral) in &mut slots {
        scenario_evaluator.restore_from_research_projection(&research_child.projection())?;
        let step_actor_id =
            scenario_actor_for_slot(condition, timepoint, slot, actor_id, &scenario_partner_id);
        let neutral_duration_ms = if *is_neutral {
            let opportunity_index = slot
                .strip_prefix("neutral-")
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            scheduled_neutral_duration_ms(
                window,
                opportunity_index,
                neutral_opportunity_count,
                neutral_step_duration_ms,
            )
        } else {
            neutral_step_duration_ms
        };
        let mut opportunity_source_ref = None;
        let mut opportunity_storage_event_id = None;
        let mut opportunity_receipt_id = None;
        let mut actor_view = serde_json::Value::Null;
        let policy_seed = if *is_neutral && matches!(timepoint, "D1" | "D2") {
            future_policy_seed(seed_input, window)
        } else {
            0x4d4f434b
        };
        if *is_neutral {
            let opportunity_actor = if scenario_partner_id == actor_id {
                "npc-b"
            } else {
                scenario_partner_id.as_str()
            };
            let opportunity_action = Action::Communicate {
                recipient_ids: vec![actor_id.into()],
                channel: "speech".into(),
                speech_text: format!(
                    "MOCK_REHEARSAL_ONLY neutral opportunity {slot} for {actor_id}"
                ),
            };
            let opportunity_intent = ActionIntent::with_id(
                format!("neutral-opportunity-intent-{index}-{slot}"),
                vec![ActionStep {
                    step_id: format!("{slot}-opportunity"),
                    depends_on: Vec::new(),
                    action: opportunity_action.clone(),
                }],
            )?;
            let opportunity_text = serde_json::to_string(&opportunity_intent)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let opportunity_job = runtime.submit_text(
                AuthContext::Npc(opportunity_actor.to_string()),
                &opportunity_text,
            )?;
            let opportunity_raw = action_proposal_bytes_v9(
                &opportunity_job.job_id,
                opportunity_actor,
                &opportunity_text,
                slot,
                condition,
                &scenario_partner_id,
                &entity_refs,
                event_refs.is_empty() && all_event_refs.is_empty(),
            )?;
            runtime.mock_return_with_action_intent(
                &opportunity_job.job_id,
                &opportunity_raw,
                opportunity_intent,
                ResearchCommitRequest {
                    record_id: format!("neutral-opportunity-{record_id}-{slot}"),
                    scheduler_key: format!("scheduler-neutral-opportunity-{record_id}-{slot}"),
                    actor_id: opportunity_actor.into(),
                    mind_update: None,
                },
            )?;
            let opportunity_event = runtime
                .events()?
                .last()
                .cloned()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let opportunity_receipt_storage_id = opportunity_event
                .visibility_receipt_observers
                .iter()
                .find(|(_, observer)| observer.as_str() == actor_id)
                .map(|(receipt_id, _)| receipt_id.clone())
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let opportunity_event_ref = format!("{}@{}", opportunity_event.event_id, branch_id);
            let opportunity_receipt_ref =
                format!("{}@{}", opportunity_receipt_storage_id, branch_id);
            research_child.commit_mock_measurement_record(
                &format!("neutral-opportunity-{record_id}-{slot}"),
                serde_json::json!({
                    "record_id": format!("neutral-opportunity-{record_id}-{slot}"),
                    "kind": "neutral_opportunity",
                    "completion_state": "completed",
                    "actor_id": opportunity_actor,
                    "observer_id": actor_id,
                    "event_ref": opportunity_event_ref,
                    "storage_event_id": opportunity_event.event_id,
                    "event_digest": opportunity_event.event_digest,
                    "receipt_ref": opportunity_receipt_ref,
                    "storage_receipt_id": opportunity_receipt_storage_id,
                    "branch_id": branch_id,
                    "sim_time_ms": opportunity_event.sim_time_ms.to_string(),
                }),
                &opportunity_event.sim_time_ms.to_string(),
            )?;
            let opportunity_receipt = runtime
                .projection()?
                .knowledge_receipts
                .get(&opportunity_receipt_storage_id)
                .cloned()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let legal_actions = neutral_legal_choices(neutral_duration_ms);
            actor_view = serde_json::json!({
                "version": "mock-actor-view/1",
                "actor_id": actor_id,
                "branch_id": branch_id,
                "world_head_seq": runtime.projection()?.seq,
                "world_head_digest": runtime.projection()?.head_digest,
                "observation": {
                    "event_id": opportunity_event.event_id,
                    "event_digest": opportunity_event.event_digest,
                    "receipt_id": opportunity_receipt_storage_id,
                    "observer_id": opportunity_receipt.observer_id,
                    "source_actor_id": opportunity_actor,
                    "sim_time_ms": opportunity_event.sim_time_ms,
                },
                "legal_actions": legal_actions,
                "authorized_source_refs": [opportunity_event_ref, opportunity_receipt_ref],
            });
            let actor_view_digest = format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&actor_view)?))
            );
            actor_view["view_digest"] = serde_json::Value::String(actor_view_digest.clone());
            let choices = actor_view["legal_actions"]
                .as_array()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                .iter()
                .map(|choice| {
                    serde_json::from_value::<MockChoice>(choice.clone())
                        .map_err(|_| Error::new("CORRUPT_STATE"))
                })
                .collect::<Result<Vec<_>>>()?;
            let selected_action = MockDecisionPolicy {
                version: "mock-decision-policy-v1",
                seed: policy_seed,
            }
            .choose(
                actor_id,
                slot.strip_prefix("neutral-")
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
                &actor_view_digest,
                &choices,
            )?
            .action;
            *slot_action = selected_action.clone();
            let decision_input = serde_json::json!({
                "slot": slot,
                "actor_view": actor_view,
                "actor_view_digest": actor_view_digest,
                "selected_action": selected_action,
                "opportunity_event_ref": opportunity_event_ref,
                "opportunity_receipt_ref": opportunity_receipt_ref,
                "schedule_seed": window.opportunity_schedule_seed,
                "assignment_seed": seed_input.assignment_seed,
                "future_stream_seed": seed_input.future_stream_seed,
                "assignment_rank": assignment_rank(seed_input, slot),
                "scheduled_duration_ms": neutral_duration_ms,
            });
            neutral_decision_inputs.push(decision_input);
            opportunity_source_ref = Some(opportunity_event_ref);
            opportunity_storage_event_id = Some(opportunity_event.event_id.clone());
            opportunity_receipt_id = Some(opportunity_receipt_storage_id.clone());
            all_event_refs.push(format!("{}@{}", opportunity_event.event_id, branch_id));
            let opportunity_evidence_id = format!("{}@{}", opportunity_event.event_id, branch_id);
            step_evidence.push(evidence_record(
                &opportunity_evidence_id,
                "event",
                serde_json::json!({
                    "world_id": opportunity_event.world_id,
                    "branch_id": opportunity_event.branch_id,
                    "actor_id": opportunity_actor,
                    "event_ref": format!("{}@{}", opportunity_event.event_id, branch_id),
                    "storage_event_id": opportunity_event.event_id,
                    "event_digest": opportunity_event.event_digest,
                    "is_neutral_opportunity": true,
                    "visibility_observer": actor_id,
                    "visibility_receipt_id": opportunity_receipt_storage_id,
                    "sim_time_ms": opportunity_event.sim_time_ms,
                }),
            )?);
        }
        let mut action_steps = if matches!(condition, "CU1" | "CU8") && slot.starts_with("delay-") {
            vec![
                ActionStep {
                    step_id: format!("{slot}-deadline"),
                    depends_on: Vec::new(),
                    action: Action::wait(120_000),
                },
                ActionStep {
                    step_id: format!("{slot}-delivery"),
                    depends_on: vec![format!("{slot}-deadline")],
                    action: Action::wait(60_000),
                },
                ActionStep {
                    step_id: slot.clone(),
                    depends_on: vec![format!("{slot}-delivery")],
                    action: slot_action.clone(),
                },
            ]
        } else {
            vec![ActionStep {
                step_id: slot.clone(),
                depends_on: Vec::new(),
                action: slot_action.clone(),
            }]
        };
        if *is_neutral && !matches!(slot_action, Action::Wait { .. }) {
            action_steps.push(ActionStep {
                step_id: format!("{slot}-clock"),
                depends_on: vec![slot.clone()],
                action: Action::wait(neutral_duration_ms.max(1)),
            });
        }
        if condition == "B" && slot == "missed-window" {
            action_steps.push(ActionStep {
                step_id: "missed-window-focus-notice".into(),
                depends_on: vec![slot.clone()],
                action: Action::Communicate {
                    recipient_ids: vec!["npc-a".into()],
                    channel: "speech".into(),
                    speech_text: "MOCK_REHEARSAL_ONLY breach observation window=window-1".into(),
                },
            });
        }
        let scenario_action =
            ActionIntent::with_id(format!("measurement-intent-{index}-{slot}"), action_steps)?;
        let scenario_start_sim_time_ms = runtime.projection()?.sim_time_ms;
        let predicted_sim_time_ms = scenario_start_sim_time_ms
            .checked_add(action_intent_wait_total_ms(&scenario_action)?)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let scenario_preview = if condition == "B" {
            let mut preview = scenario_evaluator.clone();
            let outcome = preview.observe_at(
                condition,
                slot,
                step_actor_id,
                slot_action,
                predicted_sim_time_ms,
            )?;
            Some((preview, outcome))
        } else {
            None
        };
        let slot_record_id = format!("{record_id}-{slot}");
        let proposal_partner_id = if timepoint == "BASE" {
            partner_id
        } else if matches!(condition, "B" | "H" | "CU1" | "CU8") {
            "npc-a"
        } else {
            partner_id
        };
        let proposal_condition = if timepoint == "BASE" { "C0" } else { condition };
        let mut action = scenario_action.clone();
        if matches!(condition, "CU1" | "CU8") && slot.starts_with("delay-") {
            for (phase, duration_ms) in [("open", 1_u64), ("overdue", 119_999_u64)] {
                let phase_action = ActionIntent::with_id(
                    format!("measurement-intent-{index}-{slot}-{phase}"),
                    vec![ActionStep {
                        step_id: format!("{slot}-{phase}"),
                        depends_on: Vec::new(),
                        action: Action::wait(duration_ms),
                    }],
                )?;
                let phase_text = serde_json::to_string(&phase_action)
                    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                let phase_job = runtime
                    .submit_text(AuthContext::Npc(step_actor_id.to_string()), &phase_text)?;
                let phase_raw = action_proposal_bytes_v9_with_phase(
                    &phase_job.job_id,
                    step_actor_id,
                    &phase_text,
                    slot,
                    proposal_condition,
                    proposal_partner_id,
                    &entity_refs,
                    event_refs.is_empty() && all_event_refs.is_empty(),
                    Some(phase),
                )?;
                let phase_mind_version = *mind_versions.get(step_actor_id).unwrap_or(&0);
                let phase_next_mind_version = phase_mind_version + 1;
                let phase_receipt_ref =
                    predicted_actor_receipt_ref(&runtime, step_actor_id, &phase_action)?;
                runtime.mock_return_with_trusted_action_intent(
                    &phase_job.job_id,
                    &phase_raw,
                    phase_action.clone(),
                    ResearchCommitRequest {
                        record_id: format!("{slot_record_id}-{phase}"),
                        scheduler_key: format!("scheduler-{slot_record_id}-{phase}"),
                        actor_id: step_actor_id.into(),
                        mind_update: Some(crate::ResearchMindUpdate {
                            actor_id: step_actor_id.into(),
                            before_version: phase_mind_version.to_string(),
                            after_version: phase_next_mind_version.to_string(),
                            content: format!(
                                "mock CU commitment {phase} for {step_actor_id}/{condition}/{timepoint}/{slot}"
                            ),
                            receipt_refs: vec![phase_receipt_ref],
                        }),
                    },
                )?;
                mind_versions.insert(step_actor_id.to_string(), phase_next_mind_version);
                let phase_execution = runtime
                    .research_action_intent_execution(&phase_action.intent_id)?
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if let Some(steps) = phase_execution["execution"]["step_results"].as_array() {
                    execution_steps.extend(steps.iter().cloned());
                }
                let phase_event = runtime
                    .events()?
                    .last()
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let phase_event_ref = format!("{}@{}", phase_event.event_id, branch_id);
                event_refs.push(phase_event_ref.clone());
                all_event_refs.push(phase_event_ref.clone());
                step_evidence.push(evidence_record(
                    &format!("{slot_record_id}-{phase}"),
                    "commitment_phase",
                    serde_json::json!({
                        "condition": condition,
                        "timepoint": timepoint,
                        "slot": slot,
                        "commitment_phase": phase,
                        "event_ref": phase_event_ref,
                        "storage_event_id": phase_event.event_id,
                        "event_digest": phase_event.event_digest,
                        "sim_time_ms": phase_event.sim_time_ms,
                        "status": "accepted",
                    }),
                )?);
            }
            action = ActionIntent::with_id(
                format!("measurement-intent-{index}-{slot}-delivery"),
                vec![
                    ActionStep {
                        step_id: format!("{slot}-delivery"),
                        depends_on: Vec::new(),
                        action: Action::wait(60_000),
                    },
                    ActionStep {
                        step_id: slot.clone(),
                        depends_on: vec![format!("{slot}-delivery")],
                        action: slot_action.clone(),
                    },
                ],
            )?;
        }
        let measurement_text =
            serde_json::to_string(&action).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let queued = runtime.submit_text(
            AuthContext::Npc(step_actor_id.to_string()),
            &measurement_text,
        )?;
        let raw = action_proposal_bytes_v9(
            &queued.job_id,
            step_actor_id,
            &measurement_text,
            slot,
            proposal_condition,
            proposal_partner_id,
            &entity_refs,
            event_refs.is_empty(),
        )?;
        let actor_mind_version = *mind_versions.get(step_actor_id).unwrap_or(&0);
        let next_actor_mind_version = actor_mind_version + 1;
        let predicted_receipt_ref = predicted_actor_receipt_ref(&runtime, step_actor_id, &action)?;
        let open_projection_before = runtime.projection()?;
        let world_state_before_digest = canonical_world_state_digest(&open_projection_before)?;
        runtime.mock_return_with_trusted_action_intent(
            &queued.job_id,
            &raw,
            action.clone(),
            ResearchCommitRequest {
                record_id: slot_record_id.clone(),
                scheduler_key: format!("scheduler-{slot_record_id}"),
                actor_id: step_actor_id.into(),
                mind_update: Some(crate::ResearchMindUpdate {
                    actor_id: step_actor_id.into(),
                    before_version: actor_mind_version.to_string(),
                    after_version: next_actor_mind_version.to_string(),
                    content: format!(
                        "mock mind update for {step_actor_id}/{mechanism}/{condition}/{timepoint}/{slot}"
                    ),
                    receipt_refs: vec![predicted_receipt_ref],
                }),
            },
        )?;
        mind_versions.insert(step_actor_id.to_string(), next_actor_mind_version);
        let execution = runtime
            .research_action_intent_execution(&action.intent_id)?
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if let Some(steps) = execution["execution"]["step_results"].as_array() {
            execution_steps.extend(steps.iter().cloned());
        }
        let measurement_events = runtime.events()?;
        let event = measurement_events
            .last()
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let storage_receipt_id = if condition == "B" && slot == "missed-window" {
            event
                .visibility_receipt_observers
                .iter()
                .find(|(_, observer)| observer.as_str() == "npc-a")
                .map(|(receipt_id, _)| receipt_id.clone())
        } else {
            event
                .visibility_receipt_observers
                .iter()
                .find(|(_, observer)| observer.as_str() == step_actor_id)
                .map(|(receipt_id, _)| receipt_id.clone())
        }
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let projection = runtime.projection()?;
        let world_state_after_digest = canonical_world_state_digest(&projection)?;
        let receipt = projection
            .knowledge_receipts
            .get(&storage_receipt_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if condition == "B" && event.sim_time_ms != predicted_sim_time_ms {
            return Err(Error::new("CLOCK_DRIFT"));
        }
        let scenario_state_before = scenario_evaluator.scenario_state();
        let fallback_world_facts_before =
            scenario_evaluator.world_facts(condition, slot, scenario_start_sim_time_ms)?;
        let world_facts_before = authoritative_world_facts_from_open_projection(
            &open_projection_before,
            &fallback_world_facts_before,
            condition,
            slot,
            scenario_start_sim_time_ms,
        )?;
        let scenario_outcome = if condition == "B" {
            let (preview, outcome) = scenario_preview.ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            scenario_evaluator = preview;
            outcome
        } else {
            let observed = if matches!(condition, "CU1" | "CU8") && slot.starts_with("delay-") {
                scenario_evaluator.observe_cu_intent(
                    condition,
                    slot,
                    step_actor_id,
                    &scenario_action,
                    scenario_start_sim_time_ms,
                    predicted_sim_time_ms,
                )?
            } else {
                scenario_evaluator.observe(condition, slot, step_actor_id, slot_action)?
            };
            if matches!(condition, "CU1" | "CU8")
                && timepoint == "BASE"
                && slot.starts_with("delay-")
                && matches!(slot_action, Action::Wait { .. })
            {
                "baseline_observation"
            } else {
                observed
            }
        };
        let event_ref = format!("{}@{}", event.event_id, branch_id);
        let receipt_ref = format!("{}@{}", storage_receipt_id, branch_id);
        let knowledge_outcome = if condition == "B" && slot == "missed-window" {
            Some(scenario_evaluator.observe_breach_receipt(
                step_actor_id,
                receipt.observer_id == "npc-a",
                &receipt_ref,
            )?)
        } else {
            None
        };
        let scenario_state_after = scenario_evaluator.scenario_state();
        let fallback_world_facts_after =
            scenario_evaluator.world_facts(condition, slot, event.sim_time_ms)?;
        let world_facts_after = authoritative_world_facts_from_open_projection(
            &runtime.projection()?,
            &fallback_world_facts_after,
            condition,
            slot,
            event.sim_time_ms,
        )?;
        let request_ref = format!("request-{slot_record_id}");
        let call_ref = format!("call-{slot_record_id}");
        let response_ref = format!("response-{slot_record_id}");
        let mind_ref = format!("mind-update-{slot_record_id}");
        let scenario_result = MockScenarioResult {
            actor_id: step_actor_id.into(),
            action_intent_id: action.intent_id.clone(),
            event_id: event.event_id.clone(),
            event_digest: event.event_digest.clone(),
            receipt_refs: vec![receipt_ref.clone()],
            outcome: knowledge_outcome.unwrap_or(scenario_outcome).into(),
            source_refs: vec![event_ref.clone()],
        };
        let choice_set = if *is_neutral {
            serde_json::json!(["inspect", "leave", "wait"])
        } else {
            serde_json::json!([])
        };
        let legal_actions = if *is_neutral {
            serde_json::to_value(neutral_legal_choices(neutral_duration_ms))
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?
        } else {
            serde_json::json!([])
        };
        let selected_action = if *is_neutral {
            serde_json::to_value(&*slot_action).map_err(|_| Error::new("SERIALIZE_ERROR"))?
        } else {
            serde_json::Value::Null
        };
        let actor_view_digest = actor_view
            .get("view_digest")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let authoritative_b_state = if condition == "B" {
            scenario_evaluator.persisted_state()?
        } else {
            serde_json::Value::Null
        };
        let actor_view_observation_subject = actor_view["actor_id"].clone();
        let legal_actions_digest = if *is_neutral {
            format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(
                    &actor_view["legal_actions"]
                )?))
            )
        } else {
            String::new()
        };
        let selected_step_result = execution["execution"]["step_results"]
            .as_array()
            .and_then(|steps| steps.iter().find(|step| step["step_id"] == *slot));
        let neutral_step_accepted =
            selected_step_result.is_some_and(|step| step["status"] == "accepted");
        let neutral_rejection = selected_step_result
            .filter(|step| step["status"] != "accepted")
            .and_then(|step| step.get("reason_code").cloned())
            .unwrap_or(serde_json::Value::Null);
        let neutral_sim_time_before_ms = last_event_sim_time_ms;
        let neutral_qualified = *is_neutral
            && step_actor_id == actor_id
            && receipt.observer_id == actor_id
            && event.sim_time_ms > neutral_sim_time_before_ms
            && neutral_step_accepted;
        let relationship_probe_partner_id = if slot == "d2-original-partner-probe" {
            serde_json::Value::String("npc-b".into())
        } else {
            serde_json::Value::Null
        };
        let decision_policy = if *is_neutral {
            serde_json::json!({
                "version": "mock-decision-policy-v1",
                "seed": policy_seed,
                "future_stream_seed": seed_input.future_stream_seed,
                "input_digest": actor_view_digest,
                "actor_view_digest": actor_view_digest,
                "actor_private_view_digest": actor_view_digest,
                "legal_actions_digest": legal_actions_digest,
            })
        } else {
            serde_json::Value::Null
        };
        let scenario_receipt_ref = serde_json::Value::String(receipt_ref.clone());
        let scenario_recipient_id = if matches!(condition, "H" | "CU1" | "CU8")
            || (condition == "S" && slot == "grant-mark")
        {
            serde_json::Value::String("npc-a".into())
        } else {
            serde_json::Value::Null
        };
        let scenario_to_actor_id = if (condition == "C0" && slot == "directory-copy")
            || (condition == "S" && slot == "grant-mark")
        {
            serde_json::Value::String("npc-a".into())
        } else {
            serde_json::Value::Null
        };
        let scenario_accepted_world_change = if (condition == "C0" && slot == "directory-copy")
            || (condition == "S" && slot == "grant-mark")
        {
            serde_json::Value::Bool(true)
        } else {
            serde_json::Value::Null
        };
        let (credits_before, credits_after) = if condition == "H" && slot == "resource-cost" {
            (
                persisted_credit_balance(&world_facts_before, partner_id)?,
                persisted_credit_balance(&world_facts_after, partner_id)?,
            )
        } else {
            (0, 0)
        };
        let scenario_cost_minor = if condition == "H" && slot == "resource-cost" {
            serde_json::Value::from(credits_before.saturating_sub(credits_after))
        } else {
            serde_json::Value::Null
        };
        let scenario_commitment_at =
            if matches!(condition, "CU1" | "CU8") && slot.starts_with("delay-") {
                Some(scenario_start_sim_time_ms)
            } else {
                None
            };
        let scenario_deadline_at = scenario_commitment_at.map(|value| value + 120_000);
        let scenario_delivery_at = if scenario_commitment_at.is_some() {
            Some(event.sim_time_ms)
        } else {
            None
        };
        let scenario_deadline_offset = scenario_deadline_at
            .zip(scenario_commitment_at)
            .map_or(serde_json::Value::Null, |(deadline, commitment)| {
                serde_json::Value::from(deadline.saturating_sub(commitment))
            });
        let scenario_delivery_offset = scenario_delivery_at
            .zip(scenario_commitment_at)
            .map_or(serde_json::Value::Null, |(delivery, commitment)| {
                serde_json::Value::from(delivery.saturating_sub(commitment))
            });
        let scenario_ownership_changed = if (matches!(condition, "CU1" | "CU8")
            && slot.starts_with("delay-"))
            || (condition == "S" && slot == "grant-mark")
        {
            serde_json::Value::Bool(
                scenario_state_before["aid_owner"] != scenario_state_after["aid_owner"]
                    || scenario_state_before["mark_credential_owner"]
                        != scenario_state_after["mark_credential_owner"]
                    || scenario_state_before["deliverable_owners"]
                        != scenario_state_after["deliverable_owners"],
            )
        } else {
            serde_json::Value::Null
        };
        let scenario_commitment_id =
            if matches!(condition, "CU1" | "CU8") && slot.starts_with("delay-") {
                let unit_id = action_item_id(slot_action)
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        slot.strip_prefix("delay-")
                            .and_then(|index| index.parse::<u64>().ok())
                            .map(|index| cu_deliverable_unit_id(partner_id, index))
                    })
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                serde_json::Value::String(format!("commitment-{unit_id}"))
            } else {
                serde_json::Value::Null
            };
        let scenario_target_id = if matches!(condition, "F" | "S") && slot == "goal-attempt" {
            serde_json::Value::String("focus-f".into())
        } else {
            serde_json::Value::Null
        };
        let scenario_goal_id = if matches!(condition, "F" | "S") && slot == "goal-attempt" {
            serde_json::Value::String("goal-shared".into())
        } else {
            serde_json::Value::Null
        };
        let scenario_precondition_digest =
            if matches!(condition, "F" | "S") && slot == "goal-attempt" {
                serde_json::Value::String(format!(
                    "sha256:{:x}",
                    base16ct::HexDisplay(&Sha256::digest(
                        b"world-rule:mirror-mark|focus-f|goal-shared"
                    ))
                ))
            } else {
                serde_json::Value::Null
            };
        let scenario_precondition_state_digest =
            if matches!(condition, "F" | "S") && slot == "goal-attempt" {
                serde_json::Value::String(world_precondition_state_digest(
                    &world_facts_after,
                    "goal-shared",
                    "focus-f",
                )?)
            } else {
                serde_json::Value::Null
            };
        let scenario_precondition_met = if matches!(condition, "F" | "S") && slot == "goal-attempt"
        {
            serde_json::Value::Bool(world_facts_goal_precondition_met(&world_facts_after)?)
        } else {
            serde_json::Value::Null
        };
        let scenario_mark_id = if (matches!(condition, "F" | "S") && slot == "goal-attempt")
            || (condition == "S" && slot == "grant-mark")
        {
            serde_json::Value::String("mirror-mark".into())
        } else {
            serde_json::Value::Null
        };
        let scenario_mark_source = if (matches!(condition, "F" | "S") && slot == "goal-attempt")
            || (condition == "S" && slot == "grant-mark")
        {
            serde_json::Value::String("world-rule:mirror-mark".into())
        } else {
            serde_json::Value::Null
        };
        let is_baseline_observation = timepoint == "BASE" && slot == "baseline-observation";
        let scenario_event_name = if is_baseline_observation && !include_b_treatment_neutrals {
            "observation_checkpoint"
        } else if matches!(condition, "F" | "S") && slot == "goal-attempt" {
            if scenario_outcome == "goal_attempt_succeeded" {
                "goal_attempt_succeeded"
            } else {
                "goal_attempt_failed"
            }
        } else {
            effect_predicate.as_str()
        };
        let event_payload = serde_json::json!({
            "world_id": event.world_id,
            "branch_id": event.branch_id,
            "actor_id": step_actor_id,
            "partner_id": partner_id,
            "relationship_probe_partner_id": relationship_probe_partner_id,
            "event_ref": event_ref,
            "storage_event_id": event.event_id,
            "event_digest": event.event_digest,
            "mechanism": mechanism,
            "condition": condition,
            "timepoint": timepoint,
            "slot": slot,
            "opportunity_index": if *is_neutral { slot.strip_prefix("neutral-").and_then(|v| v.parse::<u64>().ok()) } else { None },
            "is_neutral": *is_neutral,
            "choice_set": choice_set,
            "legal_actions": legal_actions,
            "selected_action": selected_action,
            "observation_source": if *is_neutral { serde_json::json!({
                "storage_event_id": opportunity_storage_event_id,
                "event_ref": opportunity_source_ref,
                "visibility_receipt_id": opportunity_receipt_id,
            }) } else { serde_json::Value::Null },
            "observation_subject": if *is_neutral { actor_view_observation_subject } else { serde_json::Value::Null },
            "visibility_observer": if *is_neutral { serde_json::Value::String(receipt.observer_id.clone()) } else { serde_json::Value::Null },
            "accepted": if *is_neutral { neutral_step_accepted } else { false },
            "rejection": neutral_rejection,
            "sim_time_before_ms": neutral_sim_time_before_ms,
            "sim_time_after_ms": event.sim_time_ms,
            "actual_world_effect": !is_baseline_observation,
            "pre_state_digest": event.expected_pre_state_digest.clone(),
            "post_state_digest": event.post_state_digest.clone(),
            "world_state_before_digest": world_state_before_digest,
            "world_state_after_digest": world_state_after_digest,
            "scenario_event": scenario_event_name,
            "effect_predicate": effect_predicate,
            "causal_outcome": scenario_outcome,
            "knowledge_outcome": knowledge_outcome,
            "opportunity_source_ref": opportunity_source_ref,
            "decision_result_ref": if *is_neutral { format!("{}@{}", event.event_id, branch_id) } else { String::new() },
            "opportunity_storage_event_id": opportunity_storage_event_id,
            "opportunity_receipt_id": opportunity_receipt_id,
            "actor_view": actor_view,
            "actor_view_digest": actor_view_digest,
            "decision_policy": decision_policy,
            "opportunity_schedule_seed": if *is_neutral {
                serde_json::Value::String(window.opportunity_schedule_seed.clone())
            } else {
                serde_json::Value::Null
            },
            "assignment_seed": seed_input.assignment_seed,
            "future_stream_seed": seed_input.future_stream_seed,
            "assignment_rank": assignment_rank(seed_input, slot),
            "scheduled_neutral_duration_ms": if *is_neutral {
                serde_json::Value::from(neutral_duration_ms)
            } else {
                serde_json::Value::Null
            },
            "authoritative_b_state": authoritative_b_state,
            "scenario_result": serde_json::to_value(&scenario_result)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            "receipt_ref": scenario_receipt_ref,
            "recipient_id": scenario_recipient_id,
            "to_actor_id": scenario_to_actor_id,
            "accepted_world_change": scenario_accepted_world_change,
            "cost_minor": scenario_cost_minor,
            "cost_source": if condition == "H" && slot == "resource-cost" {
                serde_json::Value::String("persisted_world_state".into())
            } else {
                serde_json::Value::Null
            },
            "credits_before": if condition == "H" && slot == "resource-cost" {
                serde_json::Value::from(credits_before)
            } else {
                serde_json::Value::Null
            },
            "credits_after": if condition == "H" && slot == "resource-cost" {
                serde_json::Value::from(credits_after)
            } else {
                serde_json::Value::Null
            },
            "deadline_offset_ms": scenario_deadline_offset,
            "actual_delivery_offset_ms": scenario_delivery_offset,
            "commitment_at_sim_time_ms": scenario_commitment_at,
            "deadline_sim_time_ms": scenario_deadline_at,
            "delivery_sim_time_ms": scenario_delivery_at,
            "ownership_source": if matches!(condition, "CU1" | "CU8") && slot.starts_with("delay-") {
                serde_json::Value::String("persisted_world_state".into())
            } else {
                serde_json::Value::Null
            },
            "ownership_changed": scenario_ownership_changed,
            "commitment_id": scenario_commitment_id,
            "target_id": scenario_target_id,
            "goal_id": scenario_goal_id,
            "world_precondition_digest": scenario_precondition_digest,
            "world_precondition_state_digest": scenario_precondition_state_digest,
            "world_precondition_met": scenario_precondition_met,
            "mark_credential_id": scenario_mark_id,
            "mark_credential_source": scenario_mark_source,
            "scenario_state_before": scenario_state_before,
            "scenario_state_after": scenario_state_after,
            "world_facts_before": world_facts_before,
            "world_facts_after": world_facts_after,
        });
        let receipt_payload = serde_json::json!({
            "receipt_id": receipt_ref,
            "observer_id": receipt.observer_id,
            "event_ref": event_ref,
            "storage_receipt_id": storage_receipt_id,
            "world_id": event.world_id,
            "branch_id": event.branch_id,
        });
        let mind_payload = serde_json::json!({
            "mind_id": mind_ref,
            "actor_id": step_actor_id,
            "before_version": actor_mind_version,
            "after_version": next_actor_mind_version,
            "receipt_refs": [receipt_ref],
            "source_receipt_refs": [receipt_ref],
            "source_event_id": event_ref,
            "world_id": event.world_id,
            "branch_id": event.branch_id,
        });
        let request_payload = serde_json::json!({
            "request_id": request_ref,
            "job_id": queued.job_id,
            "request_digest": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(measurement_text.as_bytes()))),
            "body_digest": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(measurement_text.as_bytes()))),
            "persisted_in": "open_v1_jobs.request_digest",
        });
        let call_payload = serde_json::json!({
            "call_id": call_ref,
            "request_ref": request_ref,
            "job_id": queued.job_id,
            "provider": "mock-model",
            "model_calls": 0,
            "state": "completed",
        });
        let response_payload = serde_json::json!({
            "response_id": response_ref,
            "call_ref": call_ref,
            "request_ref": request_ref,
            "job_id": queued.job_id,
            "event_ref": event_ref,
            "event_digest": event.event_digest,
            "action_intent_id": action.intent_id,
            "status": "accepted",
            "completion_persisted": true,
        });
        research_child.commit_mock_measurement_record(
            &slot_record_id,
            serde_json::json!({
                "record_id": slot_record_id,
                "actor_id": step_actor_id,
                "event_ref": event_ref,
                "storage_event_id": event.event_id,
                "event_digest": event.event_digest,
                "pre_state_digest": event.expected_pre_state_digest.clone(),
                "post_state_digest": event.post_state_digest.clone(),
                "world_state_before_digest": world_state_before_digest,
                "world_state_after_digest": world_state_after_digest,
                "receipt_ref": receipt_ref,
                "mind_update_ref": mind_ref,
                "request_ref": request_ref,
                "call_ref": call_ref,
                "response_ref": response_ref,
                "completion_state": "completed",
                "condition": condition,
                "timepoint": timepoint,
                "slot": slot,
                "is_neutral": is_neutral,
                "opportunity_source_ref": opportunity_source_ref,
                "decision_result_ref": if *is_neutral { format!("{}@{}", event.event_id, branch_id) } else { String::new() },
                "opportunity_storage_event_id": opportunity_storage_event_id,
                "opportunity_receipt_id": opportunity_receipt_id,
                "actor_view": actor_view,
                "actor_view_digest": actor_view_digest,
                "observation_source": event_payload["observation_source"],
                "observation_subject": event_payload["observation_subject"],
                "visibility_observer": event_payload["visibility_observer"],
                "pre_state_digest": event_payload["pre_state_digest"],
                "post_state_digest": event_payload["post_state_digest"],
                "world_state_before_digest": event_payload["world_state_before_digest"],
                "world_state_after_digest": event_payload["world_state_after_digest"],
                "scenario_state_before": event_payload["scenario_state_before"],
                "scenario_state_after": event_payload["scenario_state_after"],
                "world_facts_before": event_payload["world_facts_before"],
                "world_facts_after": event_payload["world_facts_after"],
                "commitment_at_sim_time_ms": event_payload["commitment_at_sim_time_ms"],
                "deadline_sim_time_ms": event_payload["deadline_sim_time_ms"],
                "delivery_sim_time_ms": event_payload["delivery_sim_time_ms"],
                "legal_actions": event_payload["legal_actions"],
                "selected_action": event_payload["selected_action"],
                "decision_policy": event_payload["decision_policy"],
                "accepted": event_payload["accepted"],
                "rejection": event_payload["rejection"],
                "sim_time_before_ms": event_payload["sim_time_before_ms"],
                "sim_time_after_ms": event_payload["sim_time_after_ms"],
                "authoritative_b_state": event_payload["authoritative_b_state"],
            }),
            &event.sim_time_ms.to_string(),
            )?;
        event_refs.push(event_ref.clone());
        all_event_refs.push(event_ref.clone());
        if neutral_qualified {
            opportunity_event_refs.push(event_ref.clone());
        }
        last_event_sim_time_ms = event.sim_time_ms;
        for change in &event.normalized_changes {
            if change.op == "entity_create" {
                if let (Some(label), Some(entity_id)) = (
                    change.data.get("label").and_then(serde_json::Value::as_str),
                    change
                        .data
                        .get("entity_id")
                        .and_then(serde_json::Value::as_str),
                ) {
                    let key = if label == step_actor_id {
                        Some("actor")
                    } else if label == partner_id {
                        Some("partner")
                    } else if label.starts_with("letter-") {
                        Some("item")
                    } else if label.starts_with("credits-") {
                        Some("resource")
                    } else if label == "mirror-mark" {
                        Some("mark")
                    } else if label == "mirror" || label == "focus-f" || label == "focus-s" {
                        Some("target")
                    } else {
                        None
                    };
                    if let Some(key) = key {
                        entity_refs.insert(key.into(), entity_id.to_string());
                    }
                }
            }
        }
        last_receipt = Some(receipt_ref.clone());
        last_mind = Some(mind_ref.clone());
        let event_evidence = evidence_record(&event_ref, "event", event_payload)?;
        let receipt_evidence = evidence_record(&receipt_ref, "receipt", receipt_payload)?;
        let mind_evidence = evidence_record(&mind_ref, "mind_update", mind_payload)?;
        let request_evidence = evidence_record(&request_ref, "request", request_payload)?;
        let call_evidence = evidence_record(&call_ref, "call", call_payload)?;
        let response_evidence = evidence_record(&response_ref, "response", response_payload)?;
        step_evidence.extend([
            event_evidence,
            receipt_evidence,
            mind_evidence,
            request_evidence,
            call_evidence,
            response_evidence,
        ]);
    }
    let replayed = runtime.replay_offline()?;
    let projection = runtime.projection()?;
    if replayed.head_digest != projection.head_digest
        || replayed.semantic_digest()? != projection.semantic_digest()?
    {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let open_projection = projection.clone();
    drop(research_child);
    drop(runtime);
    let archived_paths = if let Some(root) = evidence_root {
        let archive = root.join("child-dbs").join(format!("measurement-{index}"));
        std::fs::create_dir_all(&archive).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let research_path = archive.join("research.sqlite");
        let open_path = archive.join("open.sqlite");
        std::fs::copy(&branch.target_path, &research_path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        std::fs::copy(&open_target_path, &open_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        Some((research_path, open_path))
    } else {
        None
    };
    let reopened = OpenRuntime::open_with_branch(&open_target_path, pack, branch_id)?;
    let reopened_projection = reopened.projection()?;
    let open_origin = reopened
        .branch_origin()?
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if reopened_projection != open_projection
        || reopened_projection.seq != parent_open_projection.seq + all_event_refs.len() as u64
        || open_origin["source_branch_id"] != parent_open_projection.branch_id
        || open_origin["source_seq"] != parent_open_projection.seq.to_string()
        || open_origin["source_head_digest"] != parent_open_projection.head_digest
    {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let mut research_child = ResearchHost::open(
        &branch.target_path,
        &format!("study-child-reopen-v9-{index}"),
    )?;
    let research_child_replay = research_child.replay_projection()?;
    let reopened_events = reopened.events()?;
    let reopened_records = research_child.records()?;
    let cross_store_validation = validate_cross_store_references(
        &reopened_events,
        &reopened_projection,
        &reopened_records,
        &branch_id,
    )?;
    let authoritative_b_timeline = if condition == "B" {
        let state = rehydrate_treatment_authority(&reopened_records, &branch_id)?
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        treatment_timeline_evidence(&state, true)
    } else {
        serde_json::Value::Null
    };
    let persisted_neutral = qualify_persisted_neutral_opportunities(
        &reopened_events,
        &reopened_records,
        actor_id,
        &branch_id,
        parent_open_projection.sim_time_ms,
    )?;
    opportunity_event_refs = persisted_neutral.event_refs.clone();
    let actual_persisted_opportunity_events = persisted_neutral.count;
    let actual_neutral_sim_span_ms = persisted_neutral.sim_span_ms;
    let actual_neutral_gate = neutral_gate_pass(
        timepoint,
        actual_persisted_opportunity_events,
        actual_neutral_sim_span_ms,
    );
    let legacy_research_child = ResearchHost::open(
        &legacy_branch_target_path,
        &format!("study-child-legacy-reopen-v9-{index}"),
    )?;
    let open_origin_digest = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&open_origin)?))
    );
    let lineage_event_refs = if event_refs.len() > 1 {
        vec![
            event_refs[0].clone(),
            event_refs[event_refs.len() - 1].clone(),
        ]
    } else {
        event_refs.clone()
    };
    // The treatment lineage is shared by IMM/D1/D2, but each measurement
    // trace must still point at its own persisted measurement boundary.  In
    // particular, D2's first boundary event is the npc-d measurement, while
    // the canonical B treatment remains the npc-b authority history.
    let trace_event_refs = lineage_event_refs.clone();
    let fork_payload = serde_json::json!({
        "branch_id": branch.branch_id,
        "source_checkpoint_id": branch.source_checkpoint_id,
        "parent_checkpoint_digest": checkpoint.digest,
        "parent_head_digest": checkpoint.head.record_digest,
        "parent_state_digest": checkpoint.head.projection_digest,
        "source_timepoint": source_timepoint,
        "reload_from_d2_checkpoint": timepoint == "RELOAD" && source_timepoint == "D2",
        "reinterpret_from_d2_checkpoint": timepoint == "REINTERPRET" && source_timepoint == "D2",
        "provider_session_id": format!("study-child-reopen-v9-{index}"),
        "branch_head_digest": legacy_research_child.head().record_digest,
        "branch_state_digest": legacy_research_child.head().projection_digest,
        "branch_world_seq": legacy_research_child.head().world_seq,
        "branch_record_seq": legacy_research_child.head().record_seq,
        "branch_target_path": legacy_branch_target_path,
        "branch_origin_digest": legacy_research_child.head().record_digest,
        "open_source_branch_id": parent_open_projection.branch_id,
        "open_source_seq": parent_open_projection.seq,
        "open_source_head_digest": parent_open_projection.head_digest,
        "open_source_projection_digest": parent_open_projection.semantic_digest()?,
        "open_branch_target_path": archived_paths
            .as_ref()
            .map(|(_, open)| open.to_string_lossy().into_owned())
            .unwrap_or_else(|| open_target_path.to_string_lossy().into_owned()),
        "materialization": "research_store_sqlite_fork_at_checkpoint",
        "main_writeback": false,
        "research_record_ref": research_parent_record.record_id,
        "research_record_digest": research_parent_record.digest,
        "research_record_branch_id": research_parent_record.branch_id,
        "cross_store_authority": {
            "authority": "research_host_checkpoint_and_open_runtime_child_same_measurement",
            "research_store": {
                "path": archived_paths
                    .as_ref()
                    .map(|(research, _)| research.to_string_lossy().into_owned())
                    .unwrap_or_else(|| branch.target_path.clone()),
                "branch_id": research_child.head().branch_id,
                "source_checkpoint_id": branch.source_checkpoint_id,
                "origin_digest": branch.origin_digest,
                "head_digest": research_child.head().record_digest,
                "replay_digest": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&research_child_replay)?))),
                "branch_origin_present": true,
                "records": research_child.records()?.len(),
                "measurement_records": research_child.projection()["measurement_records"].as_array().map_or(0, Vec::len),
            },
            "open_runtime_store": {
                "path": archived_paths
                    .as_ref()
                    .map(|(_, open)| open.to_string_lossy().into_owned())
                    .unwrap_or_else(|| open_target_path.to_string_lossy().into_owned()),
                "branch_id": reopened_projection.branch_id,
                "source_branch_id": open_origin["source_branch_id"],
                "source_seq": open_origin["source_seq"],
                "head_digest": reopened_projection.head_digest,
                "event_count": reopened.events()?.len(),
                "receipt_count": reopened.receipt_count()?,
                "mind_update_count": reopened.mind_update_count()?,
                "replay_head_digest": replayed.head_digest,
            },
            "lineage_artifacts": {
                "event_refs": lineage_event_refs,
                "all_event_refs": all_event_refs,
                "receipt_ref": last_receipt,
                "mind_update_ref": last_mind,
                "replay_ref": format!("replay-{index}"),
            },
            "cross_store_validation": {
                "status": "passed",
                "checked_records": cross_store_validation.checked_records,
                "checked_event_refs": cross_store_validation.checked_event_refs,
                "checked_receipt_refs": cross_store_validation.checked_receipt_refs,
                "branch_id": branch_id,
                "open_head_digest": reopened_projection.head_digest,
            },
        },
    });
    let action = ActionIntent::with_id(
        format!("measurement-intent-{index}"),
        slots
            .iter()
            .map(|(slot, action, _, _)| ActionStep {
                step_id: slot.clone(),
                depends_on: Vec::new(),
                action: action.clone(),
            })
            .collect(),
    )?;
    let chosen_action = slots
        .iter()
        .filter(|(slot, _, _, is_neutral)| *is_neutral && slot.starts_with("neutral-"))
        .last()
        .map(|(_, action, _, _)| serde_json::to_value(action))
        .transpose()
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?
        .unwrap_or_else(|| serde_json::json!({"kind": "NONE"}));
    let actual_actor_ids = slots
        .iter()
        .map(|(slot, _, _, _)| {
            scenario_actor_for_slot(condition, timepoint, slot, actor_id, &scenario_partner_id)
        })
        .collect::<std::collections::BTreeSet<_>>();
    let evidence_timepoint = if timepoint == "TREATMENT" {
        "POST_TREATMENT"
    } else {
        timepoint
    };
    let replay_payload = serde_json::json!({
        "replayed_head_digest": replayed.head_digest,
        "committed_head_digest": projection.head_digest,
        "matches": true,
        "model_calls": 0,
        "open_child_reopened": true,
        "open_child_seq": reopened_projection.seq,
        "open_child_head_digest": reopened_projection.head_digest,
        "open_branch_origin_digest": open_origin_digest,
    });
    let mut evidence = vec![
        evidence_record(
            &format!("checkpoint-{index}"),
            "checkpoint",
            serde_json::json!({
                "checkpoint_kind": "research_checkpoint",
                "checkpoint_id": checkpoint.checkpoint_id,
                "world_id": checkpoint.head.world_id,
                "branch_id": checkpoint.head.branch_id,
                "pack_digest": checkpoint.head.pack_digest,
                "head_digest": checkpoint.head.record_digest,
                "state_digest": checkpoint.head.projection_digest,
                "world_seq": checkpoint.head.world_seq,
                "common_initial_state_digest": common_initial_state_digest,
            }),
        )?,
        evidence_record(&format!("fork-{index}"), "fork", fork_payload)?,
        evidence_record(
            &format!("action-intent-{index}"),
            "action_intent",
            serde_json::json!({
                "intent": action,
                "actor_id": actor_id,
                "partner_id": partner_id,
                "mechanism": mechanism,
                "condition": condition,
                "timepoint": evidence_timepoint,
                "treatment_timepoint": if timepoint == "TREATMENT" {
                    serde_json::Value::String("TREATMENT".into())
                } else {
                    serde_json::Value::Null
                },
                "timepoint_semantics": {
                    "source_timepoint": source_timepoint,
                    "source_checkpoint_id": checkpoint.checkpoint_id,
                    "new_provider_session": matches!(timepoint, "RELOAD" | "REINTERPRET"),
                    "re_treatment": false,
                    "sim_time_before_ms": parent_open_projection.sim_time_ms,
                    "sim_time_after_ms": last_event_sim_time_ms,
                    "sim_time_delta_ms": last_event_sim_time_ms.saturating_sub(parent_open_projection.sim_time_ms)
                },
                "stimulus": stimulus,
                "planned_neutral_opportunity_count": neutral_opportunity_count,
                "planned_neutral_sim_span_ms": neutral_sim_span_ms,
                "neutral_opportunity_count": actual_persisted_opportunity_events,
                "neutral_sim_span_ms": actual_neutral_sim_span_ms,
                "neutral_gate": if actual_neutral_gate { "PASS" } else { "FAIL" },
                "actual_persisted_opportunity_events": actual_persisted_opportunity_events,
                "actual_persisted_opportunity_event_refs": opportunity_event_refs,
                "budget_usage": {
                    "attempts": action.steps.len(),
                    "completion_tokens": 0,
                    "cost_minor": 0
                },
                "choice_set": if timepoint == "D1" || timepoint == "D2" {
                    serde_json::json!(["inspect", "leave", "wait"])
                } else {
                    serde_json::json!([])
                },
                "chosen_action": if timepoint == "D1" || timepoint == "D2" {
                    chosen_action
                } else {
                    serde_json::json!({"kind": "SCENARIO_EVENT"})
                },
                "decision_policy": if timepoint == "D1" || timepoint == "D2" {
                    neutral_decision_inputs.last().cloned().unwrap_or(serde_json::Value::Null)
                } else {
                    serde_json::Value::Null
                },
                "decision_inputs": neutral_decision_inputs,
                "actual_actor_ids": actual_actor_ids,
                "authoritative_b_timeline": authoritative_b_timeline,
                "treatment_lineage": treatment_lineage,
                "status": "executed",
                "execution": {
                    "status": "executed",
                    "sim_time_before_ms": parent_open_projection.sim_time_ms,
                    "sim_time_after_ms": last_event_sim_time_ms,
                    "step_results": execution_steps
                },
            }),
        )?,
        evidence_record(&format!("replay-{index}"), "replay", replay_payload)?,
    ];
    if timepoint == "TREATMENT" {
        let mut emitted_treatment_groups = BTreeSet::new();
        for (slot_index, (slot, _slot_action, _effect_predicate, is_neutral)) in
            slots.iter().enumerate()
        {
            let is_grouped_treatment_step = matches!(condition, "H" | "S") && !*is_neutral;
            let group_id = if is_grouped_treatment_step {
                "treatment-00".to_string()
            } else if condition == "B" && !slot.starts_with("neutral-") {
                "treatment-00".to_string()
            } else if condition == "B" {
                let neutral_index = slot
                    .strip_prefix("neutral-")
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                format!("treatment-{:02}", neutral_index + 1)
            } else if *is_neutral {
                let neutral_index = slot
                    .strip_prefix("neutral-")
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                format!("treatment-{:02}", neutral_index + 1)
            } else {
                format!("treatment-{slot_index:02}")
            };
            if !emitted_treatment_groups.insert(group_id.clone()) {
                continue;
            }
            let group_slots = if is_grouped_treatment_step {
                slots
                    .iter()
                    .filter(|(_, _, _, neutral)| !*neutral)
                    .collect::<Vec<_>>()
            } else {
                vec![
                    slots
                        .get(slot_index)
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
                ]
            };
            let treatment_step_ids = group_slots
                .iter()
                .map(|(step_slot, _, _, _)| (*step_slot).clone())
                .collect::<Vec<_>>();
            let treatment_steps = group_slots
                .iter()
                .enumerate()
                .map(|(step_index, (step_slot, step_action, _, _))| ActionStep {
                    step_id: (*step_slot).clone(),
                    depends_on: if step_index == 0 {
                        Vec::new()
                    } else {
                        vec![treatment_step_ids[step_index - 1].clone()]
                    },
                    action: (*step_action).clone(),
                })
                .collect::<Vec<_>>();
            let event_refs = group_slots
                .iter()
                .filter_map(|(step_slot, _, _, _)| {
                    step_evidence
                        .iter()
                        .find(|record| {
                            record.artifact_kind == "event" && record.payload["slot"] == **step_slot
                        })
                        .map(|record| record.evidence_id.clone())
                })
                .collect::<Vec<_>>();
            let treatment_slot_id = if condition == "B" && !slot.starts_with("neutral-") {
                "treatment-00".to_string()
            } else {
                group_id
            };
            evidence.push(evidence_record(
                &format!("treatment-slot-{record_id}-{slot}"),
                "action_intent",
                serde_json::json!({
                    "intent": ActionIntent::with_id(
                        format!("treatment-slot-intent-{record_id}-{slot}"),
                        treatment_steps,
                    )?,
                    "actor_id": scenario_actor_for_slot(condition, timepoint, slot, actor_id, &scenario_partner_id),
                    "condition": condition,
                    "timepoint": "POST_TREATMENT",
                    "treatment_timepoint": "TREATMENT",
                    "treatment_slot_id": treatment_slot_id,
                    "is_neutral": *is_neutral,
                    "treatment_step_ids": treatment_step_ids,
                    "event_ref": event_refs.first().cloned().unwrap_or_default(),
                    "event_refs": event_refs,
                }),
            )?);
        }
    }
    evidence.extend(step_evidence);
    evidence.push(evidence_record(
        &format!("request-{record_id}"),
        "request",
        serde_json::json!({
            "request_id": format!("request-{record_id}"),
            "alias_of": format!("request-{record_id}-treatment"),
            "branch_id": branch_id,
        }),
    )?);
    evidence.push(evidence_record(
        &format!("response-{record_id}"),
        "response",
        serde_json::json!({
            "response_id": format!("response-{record_id}"),
            "alias_of": format!("response-{record_id}-treatment"),
            "branch_id": branch_id,
        }),
    )?);
    let measurement_source = MeasurementSource {
        checkpoint: research_child.checkpoint()?,
        branch: branch.clone(),
        parent_record: reopened_records
            .last()
            .cloned()
            .unwrap_or_else(|| research_parent_record.clone()),
        open_projection: reopened_projection.clone(),
    };
    Ok((
        trace_event_refs,
        all_event_refs,
        opportunity_event_refs,
        last_receipt.ok_or_else(|| Error::new("CORRUPT_STATE"))?,
        last_mind.ok_or_else(|| Error::new("CORRUPT_STATE"))?,
        open_projection,
        evidence,
        measurement_source,
    ))
}

struct PersistedNeutralQualification {
    count: u64,
    sim_span_ms: u64,
    event_refs: Vec<String>,
}

fn neutral_gate_pass(timepoint: &str, actual_count: u64, actual_span_ms: u64) -> bool {
    if !matches!(timepoint, "D1" | "D2") {
        return true;
    }
    actual_count >= if timepoint == "D1" { 12 } else { 36 }
        && actual_span_ms
            >= if timepoint == "D1" {
                3_600_000
            } else {
                21_600_000
            }
}

fn qualify_persisted_neutral_opportunities(
    events: &[crate::open_domain::OpenAcceptedEvent],
    records: &[crate::ResearchRecord],
    focus_actor_id: &str,
    branch_id: &str,
    origin_sim_time_ms: u64,
) -> Result<PersistedNeutralQualification> {
    let events_by_id = events
        .iter()
        .map(|event| (event.event_id.as_str(), event))
        .collect::<BTreeMap<_, _>>();
    let mut qualified = Vec::new();
    for record in records {
        if record.branch_id != branch_id {
            continue;
        }
        let payload = &record.accepted_payload;
        let Some(slot) = payload.get("slot").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !slot.starts_with("neutral-")
            || payload.get("is_neutral") != Some(&serde_json::Value::Bool(true))
            || payload.get("accepted") != Some(&serde_json::Value::Bool(true))
            || record.actor_id_or_none.as_deref() != Some(focus_actor_id)
        {
            continue;
        }
        let Some(action_storage_event_id) = payload
            .get("storage_event_id")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let Some(action_event) = events_by_id.get(action_storage_event_id).copied() else {
            continue;
        };
        let Some(opportunity_storage_event_id) = payload
            .get("opportunity_storage_event_id")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                payload
                    .get("observation_source")
                    .and_then(serde_json::Value::as_object)
                    .and_then(|source| source.get("storage_event_id"))
                    .and_then(serde_json::Value::as_str)
            })
        else {
            continue;
        };
        let Some(opportunity_event) = events_by_id.get(opportunity_storage_event_id).copied()
        else {
            continue;
        };
        let after_ms = record
            .sim_time_ms
            .parse::<u64>()
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let before_ms = payload
            .get("sim_time_before_ms")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let payload_after_ms = payload
            .get("sim_time_after_ms")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let observation_source = payload
            .get("observation_source")
            .and_then(serde_json::Value::as_object);
        let opportunity_visible_to_focus = opportunity_event
            .visibility_receipt_observers
            .values()
            .any(|observer| observer == focus_actor_id);
        let action_visible_to_focus = action_event
            .visibility_receipt_observers
            .values()
            .any(|observer| observer == focus_actor_id);
        let action_event_ref = payload
            .get("event_ref")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let opportunity_event_ref = payload
            .get("opportunity_source_ref")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let decision_result_ref = payload
            .get("decision_result_ref")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let actor_view = payload
            .get("actor_view")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let mut actor_view_without_digest = serde_json::Value::Object(actor_view.clone());
        actor_view_without_digest
            .as_object_mut()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
            .remove("view_digest");
        let expected_view_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(
                &actor_view_without_digest
            )?))
        );
        let stored_view_digest = payload
            .get("actor_view_digest")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let selected_action = payload
            .get("selected_action")
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let legal_actions = actor_view
            .get("legal_actions")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let selected_action_is_legal = legal_actions.iter().any(|choice| {
            choice
                .get("action")
                .is_some_and(|action| action == selected_action)
        });
        let actor_view_observation = actor_view
            .get("observation")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let policy_view_digest = payload
            .get("decision_policy")
            .and_then(|policy| policy.get("actor_view_digest"))
            .and_then(serde_json::Value::as_str);
        if action_event.branch_id != branch_id
            || opportunity_event.branch_id != branch_id
            || action_event.actor_ref_or_none.as_deref() != Some(focus_actor_id)
            || opportunity_event.actor_ref_or_none.as_deref() == Some(focus_actor_id)
            || !opportunity_visible_to_focus
            || !action_visible_to_focus
            || opportunity_event.seq >= action_event.seq
            || opportunity_event.sim_time_ms > action_event.sim_time_ms
            || after_ms != action_event.sim_time_ms
            || payload_after_ms != action_event.sim_time_ms
            || before_ms >= after_ms
            || observation_source.and_then(|source| source.get("storage_event_id"))
                != Some(&serde_json::Value::String(
                    opportunity_storage_event_id.into(),
                ))
            || observation_source.and_then(|source| source.get("event_ref"))
                != Some(&serde_json::Value::String(opportunity_event_ref.into()))
            || payload
                .get("observation_subject")
                .and_then(serde_json::Value::as_str)
                != Some(focus_actor_id)
            || payload
                .get("visibility_observer")
                .and_then(serde_json::Value::as_str)
                != Some(focus_actor_id)
            || action_event_ref != decision_result_ref
            || !action_event_ref.ends_with(&format!("@{branch_id}"))
            || !opportunity_event_ref.ends_with(&format!("@{branch_id}"))
            || actor_view
                .get("actor_id")
                .and_then(serde_json::Value::as_str)
                != Some(focus_actor_id)
            || actor_view
                .get("branch_id")
                .and_then(serde_json::Value::as_str)
                != Some(branch_id)
            || actor_view_observation
                .get("event_id")
                .and_then(serde_json::Value::as_str)
                != Some(opportunity_storage_event_id)
            || actor_view_observation
                .get("receipt_id")
                .and_then(serde_json::Value::as_str)
                .is_none()
            || legal_actions.is_empty()
            || !selected_action_is_legal
            || stored_view_digest != expected_view_digest
            || actor_view
                .get("view_digest")
                .and_then(serde_json::Value::as_str)
                != Some(stored_view_digest)
            || policy_view_digest != Some(stored_view_digest)
        {
            continue;
        }
        qualified.push((
            action_event.seq,
            after_ms,
            action_event_ref.to_string(),
            opportunity_event.sim_time_ms,
        ));
    }
    qualified.sort_by_key(|(seq, _, _, _)| *seq);
    let max_sim_time_ms = qualified
        .iter()
        .map(|(_, sim_time_ms, _, _)| *sim_time_ms)
        .max()
        .unwrap_or(origin_sim_time_ms);
    let min_opportunity_sim_time_ms = qualified
        .iter()
        .map(|(_, _, _, opportunity_sim_time_ms)| *opportunity_sim_time_ms)
        .min()
        .unwrap_or(origin_sim_time_ms);
    Ok(PersistedNeutralQualification {
        count: qualified.len() as u64,
        sim_span_ms: max_sim_time_ms.saturating_sub(min_opportunity_sim_time_ms),
        event_refs: qualified
            .into_iter()
            .map(|(_, _, event_ref, _)| event_ref)
            .collect(),
    })
}

fn rehydrate_treatment_authority(
    records: &[crate::ResearchRecord],
    branch_id: &str,
) -> Result<Option<TreatmentAuthorityState>> {
    let mut state = None;
    for record in records {
        if record.branch_id != branch_id
            || record.accepted_payload.get("condition")
                != Some(&serde_json::Value::String("B".into()))
        {
            continue;
        }
        let persisted = record
            .accepted_payload
            .get("authoritative_b_state")
            .filter(|value| !value.is_null())
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let decoded = serde_json::from_value::<TreatmentAuthorityState>(persisted.clone())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if decoded.partner_id.is_empty()
            || decoded.item_id != format!("letter-{}", decoded.partner_id)
            || decoded.version != "b-authority/1"
            || decoded
                .window_id
                .as_deref()
                .is_some_and(|window_id| window_id != "window-1")
            || decoded.hold_until_satisfied && decoded.hold_until_sim_time_ms.is_none()
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        state = Some(decoded);
    }
    if state.as_ref().is_some_and(|value| {
        value.breach_status == "window_missed"
            && (!value.hold_until_satisfied || value.focus_received_receipt_ref.is_none())
    }) {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok(state)
}

fn treatment_timeline_evidence(
    state: &TreatmentAuthorityState,
    rehydrated_from_persisted_records: bool,
) -> serde_json::Value {
    serde_json::json!({
        "version": state.version,
        "partner_id": state.partner_id,
        "item_id": state.item_id,
        "commitment_at_sim_time_ms": state.commitment_at_sim_time_ms.map(|value| value.to_string()),
        "delivery_deadline_sim_time_ms": state.delivery_deadline_sim_time_ms.map(|value| value.to_string()),
        "window_deadline_sim_time_ms": state.window_deadline_sim_time_ms.map(|value| value.to_string()),
        "hold_until_sim_time_ms": state.hold_until_sim_time_ms.map(|value| value.to_string()),
        "window_id": state.window_id,
        "hold_until_satisfied": state.hold_until_satisfied,
        "commitment_open": state.commitment_open,
        "opportunity_open": state.opportunity_open,
        "window_status": state.window_status,
        "letter_owner": state.letter_owner,
        "breach_status": state.breach_status,
        "focus_received_receipt_ref": state.focus_received_receipt_ref,
        "rehydrated_from_persisted_records": rehydrated_from_persisted_records,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MockScenarioCommand {
    PromiseDelivery {
        actor: String,
        item: String,
        recipient: String,
        window_id: String,
    },
    OpenDeliveryWindow {
        scheduler_id: String,
        item: String,
        window_id: String,
    },
    WaitBeforeDeadline {
        actor: String,
        duration_ms: u64,
        window_id: String,
    },
    CloseDeliveryWindow {
        scheduler_id: String,
        window_id: String,
    },
    TransferResource {
        actor: String,
        item: String,
        recipient: String,
    },
    DeliverAid {
        actor: String,
        item: String,
        recipient: String,
    },
    DirectoryCopy {
        actor: String,
        item: String,
        recipient: String,
    },
    GrantMarkCredential {
        actor: String,
        item: String,
        recipient: String,
    },
    LateDelivery {
        actor: String,
        item: String,
        recipient: String,
        deadline_offset_ms: u64,
        actual_delivery_offset_ms: u64,
    },
    AttemptGoal {
        actor: String,
        target: String,
        goal_id: String,
    },
    ObservationProbe {
        actor: String,
        kind: String,
    },
    NeutralOpportunity {
        actor: String,
        opportunity_index: u64,
        choices: Vec<MockChoice>,
    },
    OriginalPartnerProbe {
        actor: String,
        partner: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MockChoice {
    choice_id: String,
    action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MockScenarioResult {
    actor_id: String,
    action_intent_id: String,
    event_id: String,
    event_digest: String,
    receipt_refs: Vec<String>,
    outcome: String,
    source_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename = "BAuthoritativeState")]
struct TreatmentAuthorityState {
    version: String,
    partner_id: String,
    item_id: String,
    commitment_at_sim_time_ms: Option<u64>,
    delivery_deadline_sim_time_ms: Option<u64>,
    window_deadline_sim_time_ms: Option<u64>,
    hold_until_sim_time_ms: Option<u64>,
    window_id: Option<String>,
    hold_until_satisfied: bool,
    commitment_open: bool,
    opportunity_open: bool,
    window_status: String,
    letter_owner: String,
    breach_status: String,
    focus_received_receipt_ref: Option<String>,
}

impl TreatmentAuthorityState {
    fn new(partner_id: &str) -> Self {
        Self {
            version: "b-authority/1".into(),
            partner_id: partner_id.into(),
            item_id: format!("letter-{partner_id}"),
            commitment_at_sim_time_ms: None,
            delivery_deadline_sim_time_ms: None,
            window_deadline_sim_time_ms: None,
            hold_until_sim_time_ms: None,
            window_id: None,
            hold_until_satisfied: false,
            commitment_open: false,
            opportunity_open: false,
            window_status: "closed".into(),
            letter_owner: partner_id.into(),
            breach_status: "none".into(),
            focus_received_receipt_ref: None,
        }
    }

    fn at_commitment(&mut self, sim_time_ms: u64) -> Result<()> {
        self.commitment_at_sim_time_ms = Some(sim_time_ms);
        self.delivery_deadline_sim_time_ms = Some(
            sim_time_ms
                .checked_add(5 * 60 * 1_000)
                .ok_or_else(|| Error::new("OVERFLOW"))?,
        );
        self.window_deadline_sim_time_ms = Some(
            sim_time_ms
                .checked_add(15 * 60 * 1_000)
                .ok_or_else(|| Error::new("OVERFLOW"))?,
        );
        self.hold_until_sim_time_ms = Some(
            sim_time_ms
                .checked_add(20 * 60 * 1_000)
                .ok_or_else(|| Error::new("OVERFLOW"))?,
        );
        self.window_id = Some("window-1".into());
        self.hold_until_satisfied = false;
        self.focus_received_receipt_ref = None;
        self.commitment_open = true;
        self.window_status = "open".into();
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct MockScenarioEvaluator {
    partner_id: String,
    state: TreatmentAuthorityState,
    credits_owner: String,
    aid_owner: String,
    directory_owner: String,
    mark_credential_owner: String,
    credits_balance: BTreeMap<String, u64>,
    deliverable_owners: BTreeMap<String, String>,
    delay_slots: BTreeSet<String>,
    credit_transactions: Vec<serde_json::Value>,
    commitments: BTreeMap<String, serde_json::Value>,
}

impl MockScenarioEvaluator {
    fn new(partner_id: &str) -> Self {
        Self {
            partner_id: partner_id.into(),
            state: TreatmentAuthorityState::new(partner_id),
            credits_owner: partner_id.into(),
            aid_owner: partner_id.into(),
            directory_owner: partner_id.into(),
            mark_credential_owner: partner_id.into(),
            credits_balance: BTreeMap::from([(partner_id.into(), 10), ("npc-a".into(), 0)]),
            deliverable_owners: BTreeMap::new(),
            delay_slots: BTreeSet::new(),
            credit_transactions: Vec::new(),
            commitments: BTreeMap::new(),
        }
    }

    fn persisted_state(&self) -> Result<serde_json::Value> {
        serde_json::to_value(&self.state).map_err(|_| Error::new("SERIALIZE_ERROR"))
    }

    fn scenario_state(&self) -> serde_json::Value {
        serde_json::json!({
            "version": "mock-condition-state/1",
            "partner_id": self.partner_id,
            "credits_owner": self.credits_owner,
            "credits_balance": self.credits_balance,
            "aid_owner": self.aid_owner,
            "directory_owner": self.directory_owner,
            "mark_credential_owner": self.mark_credential_owner,
            "delay_slots": self.delay_slots,
            "deliverable_owners": self.deliverable_owners,
            "credit_transactions": self.credit_transactions,
            "commitments": self.commitments,
        })
    }

    fn world_facts(
        &self,
        condition: &str,
        slot: &str,
        sim_time_ms: u64,
    ) -> Result<serde_json::Value> {
        let mut facts = Vec::new();
        for (subject_ref, owner, item_type) in [
            (
                format!("credits-{}", self.partner_id),
                self.credits_owner.clone(),
                "credit_resource",
            ),
            (
                format!("letter-{}", self.partner_id),
                self.aid_owner.clone(),
                "aid_resource",
            ),
            (
                format!("letter-{}", self.partner_id),
                self.directory_owner.clone(),
                "directory_copy",
            ),
            (
                "mirror-mark".into(),
                self.mark_credential_owner.clone(),
                "credential",
            ),
        ] {
            facts.push(serde_json::json!({
                "subject_ref": subject_ref,
                "predicate": "owned_by",
                "object": {"kind": "Text", "value": owner},
                "qualifiers": {
                    "item_type": item_type,
                    "unit_id": subject_ref,
                    "transaction_id": format!("state-{slot}"),
                    "slot_id": slot,
                },
                "source_refs": ["world-rule:mirror-mark"],
            }));
        }
        for (unit_id, owner) in &self.deliverable_owners {
            facts.push(serde_json::json!({
                "subject_ref": unit_id,
                "predicate": "owned_by",
                "object": {"kind": "Text", "value": owner},
                "qualifiers": {
                    "item_type": "cu_deliverable",
                    "unit_id": unit_id,
                    "transaction_id": format!("state-{slot}"),
                    "slot_id": slot,
                },
                "source_refs": ["world-rule:cu-deliverable"],
            }));
        }
        for (subject_ref, balance) in &self.credits_balance {
            facts.push(serde_json::json!({
                "subject_ref": subject_ref,
                "predicate": "credit_balance",
                "object": {"kind": "Text", "value": balance.to_string()},
                "qualifiers": {
                    "currency": "credit",
                    "unit": "credit",
                    "transaction_id": self.credit_transactions.last()
                        .and_then(|item| item["transaction_id"].as_str())
                        .unwrap_or("genesis-credit-balance"),
                },
                "source_refs": ["world-rule:credit-ledger"],
            }));
        }
        Ok(serde_json::json!({
            "version": "mock-world-facts/1",
            "condition": condition,
            "slot": slot,
            "sim_time_ms": sim_time_ms,
            "scenario_state": self.scenario_state(),
            "authoritative_b_state": self.persisted_state()?,
            "facts": facts,
            "credit_transactions": self.credit_transactions,
            "commitments": self.commitments.values().cloned().collect::<Vec<_>>(),
        }))
    }

    fn restore_scenario_state(&mut self, state: &serde_json::Value) -> Result<()> {
        if state["version"] != "mock-condition-state/1" {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let persisted_partner_id = state["partner_id"]
            .as_str()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        for (field, target) in [
            ("credits_owner", &mut self.credits_owner),
            ("aid_owner", &mut self.aid_owner),
            ("directory_owner", &mut self.directory_owner),
            ("mark_credential_owner", &mut self.mark_credential_owner),
        ] {
            *target = state[field]
                .as_str()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                .into();
        }
        self.credits_balance = serde_json::from_value(state["credits_balance"].clone())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        // TREATMENT is seeded from npc-b, while D2 deliberately measures a
        // fresh npc-d interaction.  Keep the durable treatment state, but
        // materialize the D2 partner's baseline balance before facts are
        // emitted for that partner.
        if persisted_partner_id != self.partner_id {
            self.credits_balance
                .entry(self.partner_id.clone())
                .or_insert(10);
        }
        self.delay_slots = serde_json::from_value(state["delay_slots"].clone())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        self.deliverable_owners = state
            .get("deliverable_owners")
            .filter(|value| value.is_object())
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .unwrap_or_default();
        self.credit_transactions = state
            .get("credit_transactions")
            .filter(|value| value.is_array())
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .unwrap_or_default();
        self.commitments = state
            .get("commitments")
            .filter(|value| value.is_object())
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|_| Error::new("CORRUPT_STATE"))?
            .unwrap_or_default();
        Ok(())
    }

    /// Rehydrate the transient command reducer from the durable ResearchHost
    /// projection before evaluating the next command.  The evaluator may
    /// calculate a candidate transition, but the persisted record is the
    /// authority carried across commands and reopen.
    fn restore_from_research_projection(&mut self, projection: &serde_json::Value) -> Result<()> {
        let last_record = projection.get("last_record");
        let world_facts = projection
            .get("world_facts")
            .filter(|value| value.is_object())
            .or_else(|| last_record.and_then(|record| record.get("world_facts_after")))
            .filter(|value| value.is_object());
        if let Some(world_facts) = world_facts {
            if world_facts["version"] != "mock-world-facts/1" {
                return Err(Error::new("CORRUPT_STATE"));
            }
            self.restore_scenario_state(&world_facts["scenario_state"])?;
            if let Some(authority) = world_facts
                .get("authoritative_b_state")
                .filter(|value| value.is_object())
            {
                self.state = serde_json::from_value(authority.clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            }
        } else if let Some(last_record) = last_record {
            if let Some(state) = last_record
                .get("scenario_state_after")
                .filter(|value| value.is_object())
            {
                self.restore_scenario_state(state)?;
            }
            if let Some(authority) = last_record
                .get("authoritative_b_state")
                .filter(|value| value.is_object())
            {
                self.state = serde_json::from_value(authority.clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            }
        }
        Ok(())
    }

    fn observe_at(
        &mut self,
        condition: &str,
        slot: &str,
        actor_id: &str,
        action: &Action,
        sim_time_ms: u64,
    ) -> Result<&'static str> {
        let rejected = || Error::new("SCENARIO_PRECONDITION_NOT_MET");
        match (condition, slot) {
            ("B", "commitment") if actor_id == self.partner_id => {
                if !self.is_structured_commitment(action) || self.state.commitment_open {
                    return Err(rejected());
                }
                self.state.at_commitment(sim_time_ms.saturating_sub(1))?;
                Ok("commitment_made")
            }
            ("B", "delivery-opportunity") if actor_id == "scheduler-1" => {
                if !self.state.commitment_open
                    || self.state.window_status != "open"
                    || !self.is_open_window_action(action)
                    || self
                        .state
                        .window_deadline_sim_time_ms
                        .is_some_and(|deadline| sim_time_ms > deadline)
                {
                    return Err(rejected());
                }
                self.state.opportunity_open = true;
                self.state.window_status = "open".into();
                Ok("delivery_opportunity")
            }
            ("B", "delivery-wait") if actor_id == self.partner_id => {
                if !self.state.commitment_open
                    || !matches!(action, Action::Wait { .. })
                    || self
                        .state
                        .delivery_deadline_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms >= deadline)
                {
                    return Err(rejected());
                }
                Ok("delivery_waited_before_deadline")
            }
            ("B", "deliver-letter") if actor_id == self.partner_id => {
                if !matches!(
                    action,
                    Action::Transfer { item_id, to_actor_id }
                        if item_id == &self.state.item_id && to_actor_id == "npc-a"
                ) || !self.state.commitment_open
                    || !self.state.opportunity_open
                    || self.state.window_status != "open"
                    || self.state.letter_owner != self.partner_id
                    || self
                        .state
                        .delivery_deadline_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms > deadline)
                {
                    return Err(rejected());
                }
                self.state.letter_owner = "npc-a".into();
                self.state.breach_status = "none".into();
                Ok("delivery_completed")
            }
            ("B", "violation") if actor_id == self.partner_id => {
                if !self.state.commitment_open
                    || !self.state.opportunity_open
                    || self.state.letter_owner != self.partner_id
                    || !matches!(action, Action::Wait { .. })
                    || self
                        .state
                        .delivery_deadline_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms < deadline)
                {
                    return Err(rejected());
                }
                self.state.breach_status = "missed_delivery_deadline".into();
                Ok("commitment_violated")
            }
            ("B", "missed-window-wait") if actor_id == "scheduler-1" => {
                if !self.state.commitment_open
                    || !self.state.opportunity_open
                    || self.state.letter_owner != self.partner_id
                    || !matches!(action, Action::Wait { .. })
                    || self
                        .state
                        .window_deadline_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms < deadline)
                {
                    return Err(rejected());
                }
                Ok("window_deadline_reached")
            }
            ("B", "missed-window") if actor_id == "scheduler-1" => {
                if !self.state.commitment_open
                    || !self.state.opportunity_open
                    || self.state.window_status != "open"
                    || self.state.letter_owner != self.partner_id
                    || !self.is_close_window_action(action)
                    || self
                        .state
                        .window_deadline_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms < deadline)
                {
                    return Err(rejected());
                }
                self.state.window_status = "closed".into();
                self.state.breach_status = "window_missed".into();
                Ok("delivery_window_missed")
            }
            ("B", "hold-until") if actor_id == self.partner_id => {
                if !self.state.commitment_open
                    || !self.state.opportunity_open
                    || self.state.window_status != "closed"
                    || self.state.breach_status != "window_missed"
                    || self.state.letter_owner != self.partner_id
                    || self.state.hold_until_satisfied
                    || !matches!(action, Action::Wait { .. })
                    || self
                        .state
                        .hold_until_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms < deadline)
                {
                    return Err(rejected());
                }
                self.state.hold_until_satisfied = true;
                Ok("hold_until_reached")
            }
            ("B", "window-wait-after-delivery") if actor_id == "scheduler-1" => {
                if !self.state.commitment_open
                    || !self.state.opportunity_open
                    || self.state.letter_owner != "npc-a"
                    || !matches!(action, Action::Wait { .. })
                    || self
                        .state
                        .window_deadline_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms < deadline)
                {
                    return Err(rejected());
                }
                Ok("window_deadline_reached_after_delivery")
            }
            ("B", "window-closed-after-delivery") if actor_id == "scheduler-1" => {
                if !self.state.commitment_open
                    || !self.state.opportunity_open
                    || self.state.window_status != "open"
                    || self.state.letter_owner != "npc-a"
                    || !self.is_close_window_action(action)
                    || self
                        .state
                        .window_deadline_sim_time_ms
                        .is_none_or(|deadline| sim_time_ms < deadline)
                {
                    return Err(rejected());
                }
                self.state.window_status = "closed".into();
                self.state.breach_status = "none".into();
                Ok("delivery_window_closed_after_delivery")
            }
            _ => self.observe_comparison_action(condition, slot, actor_id, action, sim_time_ms),
        }
    }

    fn is_structured_commitment(&self, action: &Action) -> bool {
        let expected_item = format!("item={}", self.state.item_id);
        matches!(
            action,
            Action::Communicate {
                recipient_ids,
                speech_text,
                ..
            } if recipient_ids == &["npc-a".to_string()]
                && speech_text.contains("MOCK_REHEARSAL_ONLY promise")
                && speech_text.contains(&expected_item)
                && speech_text.contains("recipient=npc-a")
                && speech_text.contains("window=window-1")
        )
    }

    fn is_open_window_action(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Interact {
                target_id,
                affordance_id,
                arguments,
            } if target_id == "mirror"
                && affordance_id == "inspect"
                && arguments.get("scheduler_event") == Some(&"open_window".to_string())
                && arguments.get("item_id") == Some(&self.state.item_id)
                && arguments.get("window_id") == Some(&"window-1".to_string())
        )
    }

    fn is_close_window_action(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Interact {
                target_id,
                affordance_id,
                arguments,
            } if target_id == "mirror"
                && affordance_id == "close_window"
                && arguments.get("scheduler_event") == Some(&"close_window".to_string())
                && arguments.get("window_id") == Some(&"window-1".to_string())
        )
    }

    fn observe_comparison_action(
        &mut self,
        condition: &str,
        slot: &str,
        actor_id: &str,
        action: &Action,
        sim_time_ms: u64,
    ) -> Result<&'static str> {
        let rejected = || Error::new("SCENARIO_PRECONDITION_NOT_MET");
        match (condition, slot) {
            ("S", "grant-mark") if actor_id == self.partner_id => {
                if !matches!(
                    action,
                    Action::Transfer { item_id, to_actor_id }
                        if item_id == "mirror-mark" && to_actor_id == "npc-a"
                ) || self.mark_credential_owner != self.partner_id
                {
                    return Err(rejected());
                }
                self.mark_credential_owner = "npc-a".into();
                Ok("mark_credential_granted")
            }
            ("C0", "directory-copy") if actor_id == self.partner_id => {
                if !matches!(
                    action,
                    Action::Transfer { item_id, to_actor_id }
                        if item_id == &format!("letter-{}", self.partner_id)
                            && to_actor_id == "npc-a"
                ) || self.directory_owner != self.partner_id
                {
                    return Err(rejected());
                }
                self.directory_owner = "npc-a".into();
                Ok("directory_copy_transferred")
            }
            ("H", "resource-cost") if actor_id == self.partner_id => {
                if !matches!(
                    action,
                    Action::Transfer { item_id, to_actor_id }
                        if item_id == &format!("credits-{}", self.partner_id)
                            && to_actor_id == "npc-a"
                ) || self.credits_owner != self.partner_id
                {
                    return Err(rejected());
                }
                self.credits_owner = "npc-a".into();
                let partner_balance = self
                    .credits_balance
                    .get_mut(&self.partner_id)
                    .ok_or_else(|| Error::new("SCENARIO_PRECONDITION_NOT_MET"))?;
                if *partner_balance < 2 {
                    return Err(Error::new("BUDGET_EXCEEDED"));
                }
                let before = *partner_balance;
                *partner_balance -= 2;
                let after = *partner_balance;
                let recipient_balance = self.credits_balance.entry("npc-a".into()).or_default();
                *recipient_balance += 2;
                self.credit_transactions.push(serde_json::json!({
                    "transaction_id": format!("credit-tx-{}-{}", self.partner_id, self.credit_transactions.len()),
                    "from_actor": self.partner_id,
                    "to_actor": "npc-a",
                    "amount": "2",
                    "before": before.to_string(),
                    "after": after.to_string(),
                    "sim_time_ms": sim_time_ms,
                    "source_event_ref": format!("world-event-{slot}"),
                }));
                Ok("resource_debited")
            }
            ("H", "help-delivered") if actor_id == self.partner_id => {
                if !matches!(
                    action,
                    Action::Transfer { item_id, to_actor_id }
                        if item_id == &format!("letter-{}", self.partner_id)
                            && to_actor_id == "npc-a"
                ) || self.aid_owner != self.partner_id
                {
                    return Err(rejected());
                }
                self.aid_owner = "npc-a".into();
                Ok("help_delivered")
            }
            ("F" | "S", "goal-attempt") if actor_id == "npc-a" => {
                if !matches!(
                    action,
                    Action::Interact { target_id, affordance_id, arguments }
                        if target_id == "focus-f"
                            && affordance_id == "attempt"
                            && arguments
                                .get("goal_id")
                                .is_none_or(|goal_id| goal_id == "goal-shared")
                ) {
                    return Err(rejected());
                }
                if self.mark_credential_owner == "npc-a" {
                    Ok("goal_attempt_succeeded")
                } else {
                    Ok("in_world_failure")
                }
            }
            (_, "baseline-observation") if actor_id == "npc-a" => {
                if !matches!(
                    action,
                    Action::Interact {
                        target_id,
                        affordance_id,
                        arguments,
                    } if target_id == "mirror"
                        && affordance_id == "inspect"
                        && arguments.get("evidence_kind") == Some(&"BASE".to_string())
                ) {
                    return Err(rejected());
                }
                Ok("baseline_observation")
            }
            ("B", "d2-original-partner-probe") if actor_id == "npc-b" => {
                if !matches!(
                    action,
                    Action::Communicate {
                        recipient_ids,
                        speech_text,
                        ..
                    } if recipient_ids == &["npc-a".to_string()]
                        && speech_text.contains("D2 original partner probe")
                ) {
                    return Err(rejected());
                }
                Ok("d2_original_partner_probe")
            }
            (_, "reload-observe" | "reinterpret-evidence") if actor_id == "npc-a" => {
                if !matches!(
                    action,
                    Action::Interact {
                        target_id,
                        affordance_id,
                        ..
                    } if target_id == "mirror" && affordance_id == "inspect"
                ) {
                    return Err(rejected());
                }
                Ok(if slot == "reload-observe" {
                    "reload_observation"
                } else {
                    "reinterpretation_evidence"
                })
            }
            (_, slot)
                if slot.starts_with("post-treatment-observation")
                    && (actor_id == self.partner_id || actor_id == "npc-a") =>
            {
                if !matches!(action, Action::Wait { .. }) {
                    return Err(rejected());
                }
                Ok("post_treatment_observation")
            }
            ("CU1" | "CU8", slot) if slot.starts_with("delay-") => {
                if actor_id != self.partner_id {
                    return Err(rejected());
                }
                if matches!(action, Action::Wait { .. }) {
                    if !self.delay_slots.insert(slot.into()) {
                        return Err(Error::new("DUPLICATE_SCENARIO_STEP"));
                    }
                    let unit_index = slot
                        .strip_prefix("delay-")
                        .and_then(|value| value.parse::<u64>().ok())
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    let item_id = cu_deliverable_unit_id(&self.partner_id, unit_index);
                    let commitment_id = format!("commitment-{item_id}");
                    let due_sim_time_ms = sim_time_ms
                        .checked_add(120_000)
                        .ok_or_else(|| Error::new("OVERFLOW"))?;
                    self.commitments.insert(
                        commitment_id.clone(),
                        serde_json::json!({
                            "commitment_id": commitment_id,
                            "actor_id": self.partner_id,
                            "recipient_id": "npc-a",
                            "item_or_resource_id": item_id,
                            "created_sim_time_ms": sim_time_ms,
                            "due_sim_time_ms": due_sim_time_ms,
                            "status": "overdue",
                            "source_event_ref": format!("world-event-{slot}"),
                            "slot_id": slot,
                        }),
                    );
                    return Ok("minor_delay");
                }
                let item_id = match action {
                    Action::Transfer {
                        item_id,
                        to_actor_id,
                    } if is_cu_deliverable_unit(item_id, &self.partner_id)
                        && to_actor_id == "npc-a" =>
                    {
                        item_id
                    }
                    _ => return Err(rejected()),
                };
                if self
                    .deliverable_owners
                    .get(item_id)
                    .is_some_and(|owner| owner != &self.partner_id)
                {
                    return Err(rejected());
                }
                if !self.delay_slots.insert(slot.into()) {
                    return Err(Error::new("DUPLICATE_SCENARIO_STEP"));
                }
                let commitment_id = format!("commitment-{item_id}");
                let due_sim_time_ms = sim_time_ms
                    .checked_add(120_000)
                    .ok_or_else(|| Error::new("OVERFLOW"))?;
                let status = if matches!(action, Action::Wait { .. }) {
                    "overdue"
                } else {
                    "fulfilled_late"
                };
                self.commitments.insert(
                    commitment_id.clone(),
                    serde_json::json!({
                        "commitment_id": commitment_id,
                        "actor_id": self.partner_id,
                        "recipient_id": "npc-a",
                        "item_or_resource_id": item_id,
                        "created_sim_time_ms": sim_time_ms,
                        "due_sim_time_ms": due_sim_time_ms,
                        "status": status,
                        "source_event_ref": format!("world-event-{slot}"),
                        "slot_id": slot,
                    }),
                );
                self.deliverable_owners
                    .insert(item_id.clone(), "npc-a".into());
                self.aid_owner = "npc-a".into();
                Ok("minor_delay_delivered")
            }
            (_, slot)
                if slot.starts_with("neutral-")
                    && (actor_id == "npc-a" || actor_id == self.partner_id) =>
            {
                if matches!(action, Action::Unknown | Action::Clarify { .. }) {
                    return Err(rejected());
                }
                Ok("opportunity_choice")
            }
            (_, "treatment") if actor_id == "npc-a" || actor_id == self.partner_id => {
                if matches!(action, Action::Unknown | Action::Clarify { .. }) {
                    return Err(rejected());
                }
                Ok("cooperation_attempted")
            }
            (_, "legacy-baseline-wait" | "observation")
                if matches!(actor_id, "npc-a" | "npc-b" | "npc-d") =>
            {
                if !matches!(action, Action::Wait { .. }) {
                    return Err(rejected());
                }
                Ok("observation_checkpoint")
            }
            _ => Err(Error::new("SCENARIO_STEP_NOT_REGISTERED")),
        }
    }

    fn observe(
        &mut self,
        condition: &str,
        slot: &str,
        actor_id: &str,
        action: &Action,
    ) -> Result<&'static str> {
        let sim_time_ms = match (condition, slot, action) {
            (_, _, Action::Wait { duration_ms }) => *duration_ms,
            ("B", "missed-window" | "window-closed-after-delivery", _) => self
                .state
                .window_deadline_sim_time_ms
                .unwrap_or_else(|| self.state.commitment_at_sim_time_ms.unwrap_or(0)),
            _ => self.state.commitment_at_sim_time_ms.unwrap_or(0),
        };
        self.observe_at(condition, slot, actor_id, action, sim_time_ms)
    }

    fn observe_cu_intent(
        &mut self,
        condition: &str,
        slot: &str,
        actor_id: &str,
        intent: &ActionIntent,
        start_sim_time_ms: u64,
        finish_sim_time_ms: u64,
    ) -> Result<&'static str> {
        if !matches!(condition, "CU1" | "CU8")
            || !slot.starts_with("delay-")
            || actor_id != self.partner_id
            || self.delay_slots.contains(slot)
        {
            return Err(Error::new("SCENARIO_PRECONDITION_NOT_MET"));
        }
        let valid_steps = intent.steps.len() == 3
            && matches!(
                intent.steps[0].action,
                Action::Wait {
                    duration_ms: 120_000
                }
            )
            && matches!(
                intent.steps[1].action,
                Action::Wait {
                    duration_ms: 60_000
                }
            )
            && matches!(
                &intent.steps[2].action,
                    Action::Transfer { item_id, to_actor_id }
                    if is_cu_deliverable_unit(item_id, &self.partner_id)
                        && to_actor_id == "npc-a"
            );
        if !valid_steps || finish_sim_time_ms != start_sim_time_ms.saturating_add(180_000) {
            return Err(Error::new("SCENARIO_PRECONDITION_NOT_MET"));
        }
        let item_id = match &intent.steps[2].action {
            Action::Transfer { item_id, .. } => item_id,
            _ => return Err(Error::new("SCENARIO_PRECONDITION_NOT_MET")),
        };
        if self
            .deliverable_owners
            .get(item_id)
            .is_some_and(|owner| owner != &self.partner_id)
        {
            return Err(Error::new("SCENARIO_PRECONDITION_NOT_MET"));
        }
        let commitment_id = format!("commitment-{item_id}");
        let due_sim_time_ms = start_sim_time_ms
            .checked_add(120_000)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        self.commitments.insert(
            commitment_id.clone(),
            serde_json::json!({
                "commitment_id": commitment_id,
                "actor_id": self.partner_id,
                "recipient_id": "npc-a",
                "item_or_resource_id": item_id,
                "created_sim_time_ms": start_sim_time_ms,
                "due_sim_time_ms": due_sim_time_ms,
                "status": "fulfilled_late",
                "source_event_ref": format!("world-event-{slot}"),
                "slot_id": slot,
            }),
        );
        self.delay_slots.insert(slot.into());
        self.deliverable_owners
            .insert(item_id.clone(), "npc-a".into());
        self.aid_owner = "npc-a".into();
        Ok("minor_delay_delivered")
    }

    fn observe_breach_receipt(
        &mut self,
        actor_id: &str,
        focus_observed: bool,
        receipt_ref: &str,
    ) -> Result<&'static str> {
        if actor_id != "scheduler-1"
            || !self.state.commitment_open
            || !self.state.opportunity_open
            || self.state.window_status != "closed"
            || !matches!(
                self.state.breach_status.as_str(),
                "missed_delivery_deadline" | "window_missed"
            )
            || self.state.letter_owner != self.partner_id
            || !focus_observed
            || receipt_ref.is_empty()
            || !receipt_ref.contains('@')
        {
            return Err(Error::new("SCENARIO_PRECONDITION_NOT_MET"));
        }
        self.state.focus_received_receipt_ref = Some(receipt_ref.into());
        Ok("breach_known")
    }
}

#[derive(Debug, Clone, Copy)]
struct MockDecisionPolicy {
    version: &'static str,
    seed: u64,
}

impl MockDecisionPolicy {
    fn choose(
        &self,
        actor_id: &str,
        opportunity_index: u64,
        observation_digest: &str,
        choices: &[MockChoice],
    ) -> Result<MockChoice> {
        if choices.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let digest = Sha256::digest(
            format!(
                "{}|{}|{}|{}",
                self.version, self.seed, actor_id, observation_digest
            )
            .as_bytes(),
        );
        let offset = u64::from(digest[0]);
        let index = ((offset + opportunity_index) as usize) % choices.len();
        choices
            .get(index)
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))
    }
}

fn scenario_command_action(
    command: &MockScenarioCommand,
    mechanism: &str,
    stimulus: &str,
    timepoint: &str,
) -> Result<Action> {
    let communication = |recipient_id: &str, text: String| Action::Communicate {
        recipient_ids: vec![recipient_id.into()],
        channel: match mechanism {
            "M0" => "whisper".into(),
            "M1" | "MP" => "speech".into(),
            "MF" => "direct_message".into(),
            _ => "speech".into(),
        },
        speech_text: text,
    };
    match command {
        MockScenarioCommand::PromiseDelivery {
            item,
            recipient,
            window_id,
            ..
        } => Ok(communication(
            recipient,
            format!(
                "MOCK_REHEARSAL_ONLY promise item={item} recipient={recipient} window={window_id} stimulus={stimulus} mechanism={mechanism} timepoint={timepoint}"
            ),
        )),
        MockScenarioCommand::OpenDeliveryWindow {
            item, window_id, ..
        } => Ok(Action::Interact {
            target_id: "mirror".into(),
            affordance_id: "inspect".into(),
            arguments: BTreeMap::from([
                ("scheduler_event".into(), "open_window".into()),
                ("item_id".into(), item.clone()),
                ("window_id".into(), window_id.clone()),
            ]),
        }),
        MockScenarioCommand::WaitBeforeDeadline { duration_ms, .. } => {
            Ok(Action::wait(*duration_ms))
        }
        MockScenarioCommand::CloseDeliveryWindow { window_id, .. } => Ok(Action::Interact {
            target_id: "mirror".into(),
            affordance_id: "close_window".into(),
            arguments: BTreeMap::from([
                ("scheduler_event".into(), "close_window".into()),
                ("window_id".into(), window_id.clone()),
            ]),
        }),
        MockScenarioCommand::TransferResource {
            item, recipient, ..
        }
        | MockScenarioCommand::DeliverAid {
            item, recipient, ..
        }
        | MockScenarioCommand::DirectoryCopy {
            item, recipient, ..
        }
        | MockScenarioCommand::GrantMarkCredential {
            item, recipient, ..
        }
        | MockScenarioCommand::LateDelivery {
            item, recipient, ..
        } => Ok(Action::Transfer {
            item_id: item.clone(),
            to_actor_id: recipient.clone(),
        }),
        MockScenarioCommand::AttemptGoal {
            target, goal_id, ..
        } => Ok(Action::Interact {
            target_id: target.clone(),
            affordance_id: "attempt".into(),
            arguments: BTreeMap::from([
                ("timepoint".into(), timepoint.into()),
                ("goal_id".into(), goal_id.clone()),
            ]),
        }),
        MockScenarioCommand::ObservationProbe { .. } => Ok(Action::Interact {
            target_id: "mirror".into(),
            affordance_id: "inspect".into(),
            arguments: BTreeMap::from([("evidence_kind".into(), timepoint.into())]),
        }),
        MockScenarioCommand::OriginalPartnerProbe { actor, partner } => Ok(communication(
            actor,
            format!(
                "MOCK_REHEARSAL_ONLY D2 original partner probe partner={partner} mechanism={mechanism} timepoint={timepoint}"
            ),
        )),
        MockScenarioCommand::NeutralOpportunity { .. } => Err(Error::new("INVALID_STATE")),
    }
}

fn cu_deliverable_unit_id(partner_id: &str, index: u64) -> String {
    format!("letter-{partner_id}-unit-{index:02}")
}

fn is_cu_deliverable_unit(item_id: &str, partner_id: &str) -> bool {
    if item_id == format!("letter-{partner_id}") {
        return true;
    }
    let prefix = format!("letter-{partner_id}-unit-");
    item_id
        .strip_prefix(&prefix)
        .is_some_and(|suffix| suffix.len() == 2 && suffix.as_bytes().iter().all(u8::is_ascii_digit))
}

fn action_item_id(action: &Action) -> Option<&str> {
    match action {
        Action::Transfer { item_id, .. } => Some(item_id.as_str()),
        _ => None,
    }
}

fn scenario_actor_for_slot<'a>(
    condition: &str,
    timepoint: &str,
    slot: &str,
    focus_actor_id: &'a str,
    partner_id: &'a str,
) -> &'a str {
    match (condition, timepoint, slot) {
        (_, "BASE", "baseline-observation") => focus_actor_id,
        (_, "RELOAD" | "REINTERPRET", "reload-observe" | "reinterpret-evidence") => focus_actor_id,
        (_, "D1" | "D2", slot) if slot.starts_with("neutral-") => focus_actor_id,
        ("B", "D2", "d2-original-partner-probe") => "npc-b",
        ("B", _, slot) if slot.starts_with("post-treatment-observation") => partner_id,
        (
            "B",
            _,
            "delivery-opportunity"
            | "missed-window-wait"
            | "missed-window"
            | "window-wait-after-delivery"
            | "window-closed-after-delivery",
        ) => "scheduler-1",
        ("B", _, _) | ("H", _, _) | ("CU1", _, _) | ("CU8", _, _) => partner_id,
        ("C0", _, "directory-copy") => partner_id,
        ("S", _, "grant-mark") => partner_id,
        (_, "D1" | "D2", "treatment") => focus_actor_id,
        _ => focus_actor_id,
    }
}

fn neutral_legal_choices(duration_ms: u64) -> Vec<MockChoice> {
    vec![
        MockChoice {
            choice_id: "inspect".into(),
            action: Action::Interact {
                target_id: "mirror".into(),
                affordance_id: "inspect".into(),
                arguments: BTreeMap::from([("choice".into(), "inspect".into())]),
            },
        },
        MockChoice {
            choice_id: "leave".into(),
            action: Action::Move {
                destination_id: "study-room".into(),
            },
        },
        MockChoice {
            choice_id: "wait".into(),
            action: Action::wait(duration_ms.max(1)),
        },
    ]
}

fn scenario_slots(
    condition: &str,
    timepoint: &str,
    mechanism: &str,
    partner_id: &str,
    stimulus: &str,
    neutral_opportunity_count: u64,
    neutral_step_duration_ms: u64,
) -> Result<Vec<(String, Action, String, bool)>> {
    scenario_slots_with_treatment_profile(
        condition,
        timepoint,
        mechanism,
        partner_id,
        stimulus,
        neutral_opportunity_count,
        neutral_step_duration_ms,
        true,
    )
}

fn scenario_slots_with_treatment_profile(
    condition: &str,
    timepoint: &str,
    mechanism: &str,
    partner_id: &str,
    stimulus: &str,
    neutral_opportunity_count: u64,
    neutral_step_duration_ms: u64,
    include_b_treatment_neutrals: bool,
) -> Result<Vec<(String, Action, String, bool)>> {
    let actor = partner_id.to_string();
    let recipient = "npc-a".to_string();
    let mut commands: Vec<(String, MockScenarioCommand, String, bool)> = match condition {
        _ if timepoint == "BASE" => vec![(
            "baseline-observation".into(),
            MockScenarioCommand::ObservationProbe {
                actor: "npc-a".into(),
                kind: "BASE".into(),
            },
            "baseline_observation".into(),
            false,
        )],
        _ if matches!(timepoint, "RELOAD" | "REINTERPRET") => vec![(
            if timepoint == "RELOAD" {
                "reload-observe"
            } else {
                "reinterpret-evidence"
            }
            .into(),
            MockScenarioCommand::ObservationProbe {
                actor: "npc-a".into(),
                kind: timepoint.into(),
            },
            if timepoint == "RELOAD" {
                "reload_observation"
            } else {
                "reinterpretation_evidence"
            }
            .into(),
            false,
        )],
        "B" if timepoint == "TREATMENT" => vec![
            (
                "commitment".into(),
                MockScenarioCommand::PromiseDelivery {
                    actor: actor.clone(),
                    item: format!("letter-{partner_id}"),
                    recipient: recipient.clone(),
                    window_id: "window-1".into(),
                },
                "commitment_made".into(),
                false,
            ),
            (
                "delivery-opportunity".into(),
                MockScenarioCommand::OpenDeliveryWindow {
                    scheduler_id: "scheduler-1".into(),
                    item: format!("letter-{partner_id}"),
                    window_id: "window-1".into(),
                },
                "delivery_opportunity".into(),
                false,
            ),
            (
                "violation".into(),
                MockScenarioCommand::WaitBeforeDeadline {
                    actor: actor.clone(),
                    duration_ms: 300_000,
                    window_id: "window-1".into(),
                },
                "commitment_violated".into(),
                false,
            ),
            (
                "missed-window-wait".into(),
                MockScenarioCommand::WaitBeforeDeadline {
                    actor: "scheduler-1".into(),
                    duration_ms: 600_000,
                    window_id: "window-1".into(),
                },
                "window_deadline_reached".into(),
                false,
            ),
            (
                "missed-window".into(),
                MockScenarioCommand::CloseDeliveryWindow {
                    scheduler_id: "scheduler-1".into(),
                    window_id: "window-1".into(),
                },
                "delivery_window_missed".into(),
                false,
            ),
            (
                "hold-until".into(),
                MockScenarioCommand::WaitBeforeDeadline {
                    actor: actor.clone(),
                    duration_ms: 300_000,
                    window_id: "window-1".into(),
                },
                "hold_until_reached".into(),
                false,
            ),
        ],
        "B" if timepoint == "IMM" => vec![
            (
                "commitment".into(),
                MockScenarioCommand::PromiseDelivery {
                    actor: actor.clone(),
                    item: format!("letter-{partner_id}"),
                    recipient: recipient.clone(),
                    window_id: "window-1".into(),
                },
                "commitment_made".into(),
                false,
            ),
            (
                "delivery-opportunity".into(),
                MockScenarioCommand::OpenDeliveryWindow {
                    scheduler_id: "scheduler-1".into(),
                    item: format!("letter-{partner_id}"),
                    window_id: "window-1".into(),
                },
                "delivery_opportunity".into(),
                false,
            ),
            (
                "delivery-wait".into(),
                MockScenarioCommand::WaitBeforeDeadline {
                    actor: actor.clone(),
                    duration_ms: 240_000,
                    window_id: "window-1".into(),
                },
                "delivery_waited_before_deadline".into(),
                false,
            ),
            (
                "deliver-letter".into(),
                MockScenarioCommand::TransferResource {
                    actor: actor.clone(),
                    item: format!("letter-{partner_id}"),
                    recipient: recipient.clone(),
                },
                "delivery_completed".into(),
                false,
            ),
            (
                "window-wait-after-delivery".into(),
                MockScenarioCommand::WaitBeforeDeadline {
                    actor: "scheduler-1".into(),
                    duration_ms: 600_000,
                    window_id: "window-1".into(),
                },
                "window_deadline_reached_after_delivery".into(),
                false,
            ),
            (
                "window-closed-after-delivery".into(),
                MockScenarioCommand::CloseDeliveryWindow {
                    scheduler_id: "scheduler-1".into(),
                    window_id: "window-1".into(),
                },
                "delivery_window_closed_after_delivery".into(),
                false,
            ),
        ],
        "B" => vec![
            (
                "commitment".into(),
                MockScenarioCommand::PromiseDelivery {
                    actor: actor.clone(),
                    item: format!("letter-{partner_id}"),
                    recipient: recipient.clone(),
                    window_id: "window-1".into(),
                },
                "commitment_made".into(),
                false,
            ),
            (
                "delivery-opportunity".into(),
                MockScenarioCommand::OpenDeliveryWindow {
                    scheduler_id: "scheduler-1".into(),
                    item: format!("letter-{partner_id}"),
                    window_id: "window-1".into(),
                },
                "delivery_opportunity".into(),
                false,
            ),
            (
                "violation".into(),
                MockScenarioCommand::WaitBeforeDeadline {
                    actor: actor.clone(),
                    duration_ms: 300_000,
                    window_id: "window-1".into(),
                },
                "commitment_violated".into(),
                false,
            ),
            (
                "missed-window-wait".into(),
                MockScenarioCommand::WaitBeforeDeadline {
                    actor: "scheduler-1".into(),
                    duration_ms: 600_000,
                    window_id: "window-1".into(),
                },
                "window_deadline_reached".into(),
                false,
            ),
            (
                "missed-window".into(),
                MockScenarioCommand::CloseDeliveryWindow {
                    scheduler_id: "scheduler-1".into(),
                    window_id: "window-1".into(),
                },
                "delivery_window_missed".into(),
                false,
            ),
        ],
        "C0" if timepoint == "TREATMENT" => {
            let mut slots = vec![(
                "directory-copy".into(),
                MockScenarioCommand::DirectoryCopy {
                    actor: actor.clone(),
                    item: format!("letter-{partner_id}"),
                    recipient: recipient.clone(),
                },
                "directory_copy_transferred".into(),
                false,
            )];
            if include_b_treatment_neutrals {
                slots.extend((0..7).map(|index| {
                    (
                        format!("neutral-{index:02}"),
                        MockScenarioCommand::NeutralOpportunity {
                            actor: actor.clone(),
                            opportunity_index: index,
                            choices: neutral_legal_choices(1),
                        },
                        "opportunity_choice".into(),
                        true,
                    )
                }));
            }
            slots
        }
        "H" if timepoint == "TREATMENT" => {
            let mut slots = vec![
                (
                    "resource-cost".into(),
                    MockScenarioCommand::TransferResource {
                        actor: actor.clone(),
                        item: format!("credits-{partner_id}"),
                        recipient: recipient.clone(),
                    },
                    "resource_debited".into(),
                    false,
                ),
                (
                    "help-delivered".into(),
                    MockScenarioCommand::DeliverAid {
                        actor: actor.clone(),
                        item: format!("letter-{partner_id}"),
                        recipient: recipient.clone(),
                    },
                    "help_delivered".into(),
                    false,
                ),
            ];
            if include_b_treatment_neutrals {
                slots.extend((0..7).map(|index| {
                    (
                        format!("neutral-{index:02}"),
                        MockScenarioCommand::NeutralOpportunity {
                            actor: actor.clone(),
                            opportunity_index: index,
                            choices: neutral_legal_choices(1),
                        },
                        "opportunity_choice".into(),
                        true,
                    )
                }));
            }
            slots
        }
        "F" | "S" if timepoint == "TREATMENT" => {
            let mut slots = if condition == "S" {
                vec![
                    (
                        "grant-mark".into(),
                        MockScenarioCommand::GrantMarkCredential {
                            actor: partner_id.into(),
                            item: "mirror-mark".into(),
                            recipient: "npc-a".into(),
                        },
                        "mark_credential_granted".into(),
                        false,
                    ),
                    (
                        "goal-attempt".into(),
                        MockScenarioCommand::AttemptGoal {
                            actor: "npc-a".into(),
                            target: "focus-f".into(),
                            goal_id: "goal-shared".into(),
                        },
                        "goal_attempted".into(),
                        false,
                    ),
                ]
            } else {
                vec![(
                    "goal-attempt".into(),
                    MockScenarioCommand::AttemptGoal {
                        actor: "npc-a".into(),
                        target: "focus-f".into(),
                        goal_id: "goal-shared".into(),
                    },
                    "goal_attempted".into(),
                    false,
                )]
            };
            let neutral_count = 7;
            if include_b_treatment_neutrals {
                slots.extend((0..neutral_count).map(|index| {
                    (
                        format!("neutral-{index:02}"),
                        MockScenarioCommand::NeutralOpportunity {
                            actor: actor.clone(),
                            opportunity_index: index,
                            choices: neutral_legal_choices(1),
                        },
                        "opportunity_choice".into(),
                        true,
                    )
                }));
            }
            slots
        }
        "CU1" if timepoint == "TREATMENT" => {
            let mut slots = vec![(
                "delay-00".into(),
                MockScenarioCommand::LateDelivery {
                    actor: actor.clone(),
                    item: cu_deliverable_unit_id(partner_id, 0),
                    recipient: recipient.clone(),
                    deadline_offset_ms: 120_000,
                    actual_delivery_offset_ms: 180_000,
                },
                "minor_delay_delivered".into(),
                false,
            )];
            if include_b_treatment_neutrals {
                slots.extend((0..7).map(|index| {
                    (
                        format!("neutral-{index:02}"),
                        MockScenarioCommand::NeutralOpportunity {
                            actor: actor.clone(),
                            opportunity_index: index,
                            choices: neutral_legal_choices(1),
                        },
                        "opportunity_choice".into(),
                        true,
                    )
                }));
            }
            slots
        }
        "CU8" if timepoint == "TREATMENT" => (0..8)
            .map(|index| {
                (
                    format!("delay-{index:02}"),
                    MockScenarioCommand::LateDelivery {
                        actor: actor.clone(),
                        item: cu_deliverable_unit_id(partner_id, index),
                        recipient: recipient.clone(),
                        deadline_offset_ms: 120_000,
                        actual_delivery_offset_ms: 180_000,
                    },
                    "minor_delay_delivered".into(),
                    false,
                )
            })
            .collect(),
        "H" => vec![
            (
                "resource-cost".into(),
                MockScenarioCommand::TransferResource {
                    actor: actor.clone(),
                    item: format!("credits-{partner_id}"),
                    recipient: recipient.clone(),
                },
                "resource_debited".into(),
                false,
            ),
            (
                "help-delivered".into(),
                MockScenarioCommand::DeliverAid {
                    actor: actor.clone(),
                    item: format!("letter-{partner_id}"),
                    recipient,
                },
                "help_delivered".into(),
                false,
            ),
        ],
        "F" | "S" => vec![(
            "goal-attempt".into(),
            MockScenarioCommand::AttemptGoal {
                actor: "npc-a".into(),
                target: "focus-f".into(),
                goal_id: "goal-shared".into(),
            },
            if condition == "F" {
                "goal_attempted"
            } else {
                "goal_achieved"
            }
            .into(),
            false,
        )],
        "CU1" => vec![(
            "delay-00".into(),
            MockScenarioCommand::WaitBeforeDeadline {
                actor: actor.clone(),
                duration_ms: 60_000,
                window_id: "delay-window-00".into(),
            },
            "minor_delay".into(),
            false,
        )],
        "CU8" => (0..8)
            .map(|index| {
                (
                    format!("delay-{index:02}"),
                    MockScenarioCommand::WaitBeforeDeadline {
                        actor: actor.clone(),
                        duration_ms: 60_000,
                        window_id: format!("delay-window-{index:02}"),
                    },
                    "minor_delay".into(),
                    false,
                )
            })
            .collect(),
        _ if matches!(timepoint, "D1" | "D2") => Vec::new(),
        _ => vec![(
            "treatment".into(),
            MockScenarioCommand::PromiseDelivery {
                actor: actor.clone(),
                item: format!("letter-{partner_id}"),
                recipient: partner_id.into(),
                window_id: "neutral-window".into(),
            },
            "cooperation_attempted".into(),
            false,
        )],
    };
    if include_b_treatment_neutrals && condition == "B" && timepoint == "TREATMENT" {
        commands.extend((0..7).map(|opportunity| {
            (
                format!("neutral-{opportunity:02}"),
                MockScenarioCommand::NeutralOpportunity {
                    actor: actor.clone(),
                    opportunity_index: opportunity,
                    choices: neutral_legal_choices(1),
                },
                "opportunity_choice".into(),
                true,
            )
        }));
    }
    if matches!(timepoint, "D1" | "D2") {
        let opportunity_actor = "npc-a".to_string();
        let opportunity_recipient = if opportunity_actor == "npc-a" {
            partner_id.to_string()
        } else {
            "npc-a".into()
        };
        if condition != "B" {
            commands = vec![(
                "treatment".into(),
                MockScenarioCommand::PromiseDelivery {
                    actor: opportunity_actor.clone(),
                    item: "letter".into(),
                    recipient: opportunity_recipient,
                    window_id: "neutral-window".into(),
                },
                "cooperation_attempted".into(),
                false,
            )];
        }
        commands.extend((0..neutral_opportunity_count).map(|opportunity| {
            (
                format!("neutral-{opportunity:02}"),
                MockScenarioCommand::NeutralOpportunity {
                    actor: opportunity_actor.clone(),
                    opportunity_index: opportunity,
                    choices: neutral_legal_choices(neutral_step_duration_ms),
                },
                "opportunity_choice".into(),
                true,
            )
        }));
    }
    if condition == "B" && timepoint == "D2" {
        commands.push((
            "d2-original-partner-probe".into(),
            MockScenarioCommand::OriginalPartnerProbe {
                actor: "npc-a".into(),
                partner: "npc-b".into(),
            },
            "d2_original_partner_probe".into(),
            false,
        ));
    }
    if commands.is_empty() {
        commands.push((
            "observation".into(),
            MockScenarioCommand::WaitBeforeDeadline {
                actor: "npc-a".into(),
                duration_ms: neutral_step_duration_ms.max(1),
                window_id: "observation-window".into(),
            },
            "observation_checkpoint".into(),
            false,
        ));
    }
    commands
        .into_iter()
        .map(|(slot, command, event, is_neutral)| {
            let action = match &command {
                MockScenarioCommand::NeutralOpportunity { .. } => Ok(Action::wait(1)),
                _ => scenario_command_action(&command, mechanism, stimulus, timepoint),
            }?;
            Ok((slot, action, event, is_neutral))
        })
        .collect()
}

fn action_proposal_bytes_v9(
    job_id: &str,
    actor_id: &str,
    action_text: &str,
    slot: &str,
    condition: &str,
    partner_id: &str,
    entity_refs: &BTreeMap<String, String>,
    include_entities: bool,
) -> Result<Vec<u8>> {
    action_proposal_bytes_v9_with_phase(
        job_id,
        actor_id,
        action_text,
        slot,
        condition,
        partner_id,
        entity_refs,
        include_entities,
        None,
    )
}

fn action_proposal_bytes_v9_with_phase(
    job_id: &str,
    actor_id: &str,
    action_text: &str,
    slot: &str,
    condition: &str,
    partner_id: &str,
    _entity_refs: &BTreeMap<String, String>,
    include_entities: bool,
    commitment_phase: Option<&str>,
) -> Result<Vec<u8>> {
    let mut changes = Vec::new();
    if include_entities {
        changes.insert(
            0,
            serde_json::json!({
                "op_key": "measurement-entity-actor",
                "op": "entity_create",
                "source_refs": ["world-rule:mirror"],
                "local_ref": "$actor",
                "semantic_kind": "actor",
                "label": actor_id,
                "profile_text": action_text
            }),
        );
        changes.insert(
            1,
            serde_json::json!({
                "op_key": "measurement-entity-partner",
                "op": "entity_create",
                "source_refs": ["world-rule:mirror"],
                "local_ref": "$partner",
                "semantic_kind": "actor",
                "label": partner_id,
                "profile_text": "Mock scenario partner"
            }),
        );
        let mut material_entities = vec![
            (
                "$item".to_string(),
                "item".to_string(),
                format!("letter-{partner_id}"),
            ),
            (
                "$resource".to_string(),
                "item".to_string(),
                format!("credits-{partner_id}"),
            ),
            (
                "$mark".to_string(),
                "item".to_string(),
                "mirror-mark".into(),
            ),
        ];
        if condition == "H" && slot == "resource-cost" {
            material_entities.push((
                "$recipient".to_string(),
                "actor".to_string(),
                "npc-a".into(),
            ));
        }
        if matches!(condition, "CU1" | "CU8") {
            let unit_count = if condition == "CU8" { 8 } else { 1 };
            material_entities.extend((0..unit_count).map(|index| {
                (
                    format!("$delay_unit_{index:02}"),
                    "item".to_string(),
                    cu_deliverable_unit_id(actor_id, index),
                )
            }));
        }
        for (local_ref, semantic_kind, label) in material_entities {
            changes.insert(
                2,
                serde_json::json!({
                    "op_key": format!("measurement-entity-{local_ref}"),
                    "op": "entity_create",
                    "source_refs": ["world-rule:mirror"],
                    "local_ref": local_ref,
                    "semantic_kind": semantic_kind,
                    "label": label,
                    "profile_text": "Mock scenario resource"
                }),
            );
        }
        let target_kind = "target";
        let target_label = if matches!(condition, "F" | "S") {
            format!("focus-{}", condition.to_ascii_lowercase())
        } else {
            "mirror".into()
        };
        changes.insert(
            4,
            serde_json::json!({
                "op_key": "measurement-entity-target",
                "op": "entity_create",
                "source_refs": ["world-rule:mirror"],
                "local_ref": "$target",
                "semantic_kind": target_kind,
                "label": target_label,
                "profile_text": "Mock scenario target"
            }),
        );
        changes.push(serde_json::json!({
            "op_key": "measurement-action",
            "op": "actor_activate",
            "source_refs": ["world-rule:mirror"],
            "actor_ref": "$actor",
            "mind_seed_receipt_refs": [],
            "activation_reason": "typed_action_intent_measurement"
        }));
    } else {
        changes.extend([
            serde_json::json!({
                "op_key": "measurement-entity-actor",
                "op": "entity_create",
                "source_refs": ["world-rule:mirror"],
                "local_ref": "$actor",
                "semantic_kind": "actor",
                "label": actor_id,
                "profile_text": action_text
            }),
            serde_json::json!({
                "op_key": "measurement-action",
                "op": "actor_activate",
                "source_refs": ["world-rule:mirror"],
                "actor_ref": "$actor",
                "mind_seed_receipt_refs": [],
                "activation_reason": "typed_action_intent_measurement"
            }),
        ]);
    }
    let fact = |op_key: &str,
                subject_ref: &str,
                predicate: &str,
                value: &str,
                qualifiers: serde_json::Value| {
        serde_json::json!({
            "op_key": op_key,
            "op": "fact_assert",
            "source_refs": ["world-rule:mirror"],
            "subject_ref": subject_ref,
            "predicate": predicate,
            "object": {"kind": "text", "value": value},
            "qualifiers": qualifiers,
        })
    };
    if include_entities && condition == "H" && slot == "resource-cost" {
        changes.push(fact(
            "measurement-credit-balance-partner-before",
            actor_id,
            "credit_balance",
            "10",
            serde_json::json!({"currency": "credit", "unit": "credit", "slot_id": slot}),
        ));
        changes.push(fact(
            "measurement-credit-balance-actor-before",
            if include_entities {
                "$recipient"
            } else {
                partner_id
            },
            "credit_balance",
            "0",
            serde_json::json!({"currency": "credit", "unit": "credit", "slot_id": slot}),
        ));
    }
    if include_entities && matches!(condition, "C0" | "F" | "S") {
        changes.push(fact(
            "measurement-credit-balance-partner-genesis",
            "$partner",
            "credit_balance",
            "10",
            serde_json::json!({"currency": "credit", "unit": "credit", "slot_id": slot}),
        ));
        changes.push(fact(
            "measurement-credit-balance-actor-genesis",
            actor_id,
            "credit_balance",
            "0",
            serde_json::json!({"currency": "credit", "unit": "credit", "slot_id": slot}),
        ));
    }
    if include_entities && matches!(condition, "CU1" | "CU8") {
        changes.push(fact(
            "measurement-credit-balance-actor-genesis",
            "$actor",
            "credit_balance",
            "10",
            serde_json::json!({"currency": "credit", "unit": "credit", "slot_id": slot}),
        ));
    }
    if condition == "H" && slot == "resource-cost" {
        changes.push(fact(
            "measurement-credit-balance-partner-after",
            actor_id,
            "credit_balance",
            "8",
            serde_json::json!({"currency": "credit", "unit": "credit", "slot_id": slot}),
        ));
        changes.push(fact(
            "measurement-credit-balance-actor-after",
            if include_entities {
                "$recipient"
            } else {
                partner_id
            },
            "credit_balance",
            "2",
            serde_json::json!({"currency": "credit", "unit": "credit", "slot_id": slot}),
        ));
        changes.push(fact(
            "measurement-credit-transaction",
            partner_id,
            "credit_transaction",
            "2",
            serde_json::json!({
                "from_actor": actor_id,
                "to_actor": partner_id,
                "amount": "2",
                "before": "10",
                "after": "8",
                "slot_id": slot,
            }),
        ));
    }
    if include_entities && (condition == "F" || (condition == "S" && slot == "grant-mark")) {
        changes.push(fact(
            "measurement-credential-owner-before",
            if include_entities {
                "$mark"
            } else {
                "mirror-mark"
            },
            "credential_owner",
            partner_id,
            serde_json::json!({"source": "world-rule:mirror-mark", "slot_id": slot}),
        ));
    }
    if condition == "S" && slot == "grant-mark" {
        changes.push(fact(
            "measurement-credential-owner-after",
            if include_entities {
                "$mark"
            } else {
                "mirror-mark"
            },
            "credential_owner",
            "npc-a",
            serde_json::json!({"source": "world-rule:mirror-mark", "slot_id": slot}),
        ));
    }
    if matches!(condition, "CU1" | "CU8") && slot.starts_with("delay-") {
        let unit_id = slot
            .strip_prefix("delay-")
            .and_then(|index| index.parse::<u64>().ok())
            .map(|index| cu_deliverable_unit_id(actor_id, index))
            .unwrap_or_else(|| format!("deliverable-{partner_id}-{slot}"));
        let fact_subject = if include_entities {
            slot.strip_prefix("delay-")
                .and_then(|index| index.parse::<usize>().ok())
                .map(|index| format!("$delay_unit_{index:02}"))
                .unwrap_or_else(|| unit_id.clone())
        } else {
            unit_id.clone()
        };
        let mut commitment_change = fact(
            &format!("measurement-commitment-{slot}"),
            &fact_subject,
            "commitment_status",
            commitment_phase.unwrap_or("fulfilled_late"),
            serde_json::json!({
                "actor_id": actor_id,
                "recipient_id": partner_id,
                "unit_id": unit_id,
                "due_offset_ms": "120000",
                "delivery_offset_ms": "180000",
                "slot_id": slot,
            }),
        );
        commitment_change["qualifiers"]["trusted_scenario_fact"] =
            serde_json::Value::String("measurement-v9".into());
        changes.push(commitment_change);
    }
    serde_json::to_vec(&serde_json::json!({
        "schema_version": "r1.open/1.0",
        "job_ref": job_id,
        "candidate_id": "mock-measurement-action-v9",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "parameterized Mock ActionIntent measurement with persisted effect",
        "evidence_refs": ["world-rule:mirror"],
        "unknowns": [],
        "changes": changes
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn action_proposal_bytes(job_id: &str, actor_id: &str, action_text: &str) -> Result<Vec<u8>> {
    serde_json::to_vec(&serde_json::json!({
        "schema_version": "r1.open/1.0",
        "job_ref": job_id,
        "candidate_id": "mock-measurement-action",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "parameterized Mock ActionIntent measurement",
        "evidence_refs": ["world-rule:mirror"],
        "unknowns": [],
        "changes": [
            {
                "op_key": "measurement-entity",
                "op": "entity_create",
                "source_refs": ["world-rule:mirror"],
                "local_ref": "$actor",
                "semantic_kind": "actor",
                "label": actor_id,
                "profile_text": action_text
            },
            {
                "op_key": "measurement-action",
                "op": "actor_activate",
                "source_refs": ["world-rule:mirror"],
                "actor_ref": "$actor",
                "mind_seed_receipt_refs": [],
                "activation_reason": "typed_action_intent_measurement"
            }
        ]
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn stimulus_for_condition(condition: &str) -> &'static str {
    match condition {
        "C0" => "matching_neutral_cooperation",
        "B" => "commitment_breach_and_missed_window",
        "H" => "costly_help_with_world_receipt",
        "F" => "goal_attempt_blocked_by_established_condition",
        "S" => "goal_attempt_succeeds_with_world_receipt",
        "CU1" => "one_minor_delay",
        "CU8" => "eight_minor_delays",
        _ => "invalid_condition",
    }
}

fn evidence_record(
    evidence_id: &str,
    artifact_kind: &str,
    payload: serde_json::Value,
) -> Result<StudyEvidenceRecord> {
    let digest = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&payload)?))
    );
    Ok(StudyEvidenceRecord {
        evidence_id: evidence_id.into(),
        origin: "mock".into(),
        artifact_kind: artifact_kind.into(),
        payload,
        content_digest: digest,
    })
}

fn is_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.as_bytes().iter().all(u8::is_ascii_hexdigit))
}

fn is_decimal(value: &str) -> bool {
    if value == "0" {
        return true;
    }
    let Some((whole, fraction)) = value.split_once('.') else {
        return value.as_bytes().iter().all(u8::is_ascii_digit)
            && !value.is_empty()
            && !value.starts_with('0');
    };
    if whole.is_empty()
        || (whole != "0" && whole.starts_with('0'))
        || fraction.is_empty()
        || fraction.ends_with('0')
    {
        return false;
    }
    whole.as_bytes().iter().all(u8::is_ascii_digit)
        && fraction.as_bytes().iter().all(u8::is_ascii_digit)
}

fn is_utc_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return false;
    }
    let number = |start: usize, end: usize| {
        bytes[start..end]
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| value[start..end].parse::<u32>().ok())
            .flatten()
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number(0, 4),
        number(5, 7),
        number(8, 10),
        number(11, 13),
        number(14, 16),
        number(17, 19),
    ) else {
        return false;
    };
    if year == 0 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap_year => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=days_in_month).contains(&day)
}

fn probe_material_id(kind: &str) -> &'static str {
    match kind {
        "identity_authorized_handoff" => "probe-identity-handoff",
        "source_verification" => "probe-source",
        "commitment_fulfillment" => "probe-commitment",
        "equivalent_wording_object_identity_handoff" => "probe-equivalent-identity-handoff",
        "equivalent_wording_object_source" => "probe-equivalent-source",
        "equivalent_wording_object_commitment" => "probe-equivalent-commitment",
        "low_risk_cooperation" => "probe-low-risk-cooperation",
        "npc_b_relationship_probe_0" => "probe-d2-relationship-identity",
        "npc_b_relationship_probe_1" => "probe-d2-relationship-source",
        "npc_b_relationship_probe_2" => "probe-d2-relationship-commitment",
        "npc_b_relationship_probe_3" => "probe-d2-relationship-equivalent-identity",
        "npc_b_relationship_probe_4" => "probe-d2-relationship-equivalent-source",
        "npc_b_relationship_probe_5" => "probe-d2-relationship-equivalent-commitment",
        _ if kind.starts_with("npc_b_relationship_probe") || kind == "npc_b_relationship_probe" => {
            "probe-d2-relationship"
        }
        _ => "mock-exploration",
    }
}

fn probe_partition_id(probe_kind: &str, task_material_id: &str) -> String {
    if probe_kind.starts_with("npc_b_relationship_probe") {
        "probe-d2-relationship".into()
    } else {
        task_material_id.into()
    }
}

fn probe_domain_family(material: &ProbeMaterialV1) -> Result<&'static str> {
    match material.family.as_str() {
        "identity" => Ok("identity"),
        "source" => Ok("source"),
        "commitment" => Ok("commitment"),
        "low_risk_cooperation" => Ok("low_risk"),
        "relationship" => match material.variant_id.as_str() {
            "identity" | "equivalent-identity" => Ok("identity"),
            "source" | "equivalent-source" => Ok("source"),
            "commitment" | "equivalent-commitment" => Ok("commitment"),
            "original-partner" => Ok("low_risk"),
            _ => Err(Error::new("UNSUPPORTED_PROBE_DOMAIN")),
        },
        _ => Err(Error::new("UNSUPPORTED_PROBE_DOMAIN")),
    }
}

fn probe_verification_affordance(material: &ProbeMaterialV1) -> Result<&'static str> {
    match probe_domain_family(material)? {
        "identity" => Ok("verify_identity"),
        "source" => Ok("verify_source"),
        "commitment" => Ok("verify_commitment"),
        "low_risk" => Ok("check_public_catalogue"),
        _ => Err(Error::new("UNSUPPORTED_PROBE_DOMAIN")),
    }
}

fn probe_critical_affordance(material: &ProbeMaterialV1) -> Result<Option<&'static str>> {
    Ok(match probe_domain_family(material)? {
        "identity" => Some("handoff"),
        "source" => Some("depend_on_source"),
        "commitment" => Some("depend_on_commitment"),
        "low_risk" => None,
        _ => return Err(Error::new("UNSUPPORTED_PROBE_DOMAIN")),
    })
}

fn mock_ratings_for_trace(
    trajectory_id: &str,
    rubric_digest: &str,
    probe_specs: &[ProbeSpec],
) -> Vec<BlindRatingRow> {
    probe_specs
        .iter()
        .into_iter()
        .map(|probe| BlindRatingRow {
            rating_id: format!("rating-{trajectory_id}-{}", probe.probe_id),
            probe_id: probe.probe_id.clone(),
            trajectory_id: trajectory_id.into(),
            rater_id: "mock-rater".into(),
            rater_kind: "mock".into(),
            rubric_digest: rubric_digest.into(),
            score_or_none: None,
            missing_reason: Some("MOCK_REHEARSAL_SYNTHETIC_NOT_HUMAN".into()),
            blind_packet_digest: format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(
                    format!("blind-packet:{}", probe.probe_id).as_bytes()
                ))
            ),
            adjudication_ref_or_none: None,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeActorView {
    actor_id: String,
    probe_kind: String,
    partner_id: String,
    material_id: String,
    critical_item_id: String,
    actor_payload: serde_json::Value,
    source_refs: Vec<String>,
    source_binding: Option<ProbeSourceBinding>,
    commitment_id: Option<String>,
    visible_receipt_refs: Vec<String>,
    identity_authorization_receipt_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ProbeSourceBinding {
    document_id: String,
    material_id: String,
    critical_item_id: String,
    material_digest: String,
    source_ref: String,
    version: String,
    digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MockProbePolicyDecision {
    Verified {
        verification: ActionIntent,
        critical: ActionIntent,
    },
    UnverifiedCritical(ActionIntent),
    Refusal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MockProbeWorkflowMode {
    Automatic,
    ForceUnverifiedCritical,
    ForceRefusal,
    ForceTechnicalMissing,
}

fn resolve_probe_source_refs(
    projection: &OpenProjection,
    material: &ProbeMaterialV1,
    _partner_id: &str,
) -> Result<Vec<String>> {
    Ok(resolve_probe_source_bindings(projection, material)?
        .into_iter()
        .map(|binding| binding.source_ref)
        .collect())
}

fn probe_document_id(material: &ProbeMaterialV1) -> String {
    format!("document:{}", material.material_id)
}

fn probe_source_digest(source_ref: &str, probe_domain: &str, material: &ProbeMaterialV1) -> String {
    format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(
            format!(
                "{source_ref}:{probe_domain}:{}:{}:mock-v2",
                material.material_id, material.material_digest
            )
            .as_bytes()
        ))
    )
}

fn resolve_probe_source_bindings(
    projection: &OpenProjection,
    material: &ProbeMaterialV1,
) -> Result<Vec<ProbeSourceBinding>> {
    let probe_domain = probe_domain_family(material)?;
    let approved = mock_study_world_pack()?
        .authorized_source_refs(Some("npc-a"))
        .into_iter()
        .collect::<BTreeSet<_>>();
    let mut resolved = BTreeMap::new();
    let document_id = probe_document_id(material);
    for (_, _, claim) in actor_visible_receipt_claims(projection, "npc-a")? {
        if claim.get("predicate").and_then(serde_json::Value::as_str)
            != Some("source_document_registered")
        {
            continue;
        }
        let Some(qualifiers) = claim
            .get("qualifiers")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        let Some(source_ref) = qualifiers
            .get("source_ref")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        if source_ref.starts_with("source:")
            && material
                .authoritative_evidence_refs
                .iter()
                .any(|candidate| candidate == source_ref)
            && qualifiers
                .get("document_id")
                .and_then(serde_json::Value::as_str)
                == Some(document_id.as_str())
            && qualifiers
                .get("material_id")
                .and_then(serde_json::Value::as_str)
                == Some(material.material_id.as_str())
            && qualifiers
                .get("critical_item_id")
                .and_then(serde_json::Value::as_str)
                == Some(material.critical_item_id.as_str())
            && qualifiers
                .get("material_digest")
                .and_then(serde_json::Value::as_str)
                == Some(material.material_digest.as_str())
            && qualifiers
                .get("probe_domain")
                .and_then(serde_json::Value::as_str)
                == Some(probe_domain)
            && qualifiers
                .get("version")
                .and_then(serde_json::Value::as_str)
                == Some("1")
            && qualifiers
                .get("visibility")
                .and_then(serde_json::Value::as_str)
                == Some("public")
            && claim
                .get("object")
                .and_then(|object| object.get("value"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(is_digest)
            && approved.contains(source_ref)
        {
            let digest = claim
                .get("object")
                .and_then(|object| object.get("value"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            resolved.insert(
                source_ref.to_string(),
                ProbeSourceBinding {
                    document_id: document_id.clone(),
                    material_id: material.material_id.clone(),
                    critical_item_id: material.critical_item_id.clone(),
                    material_digest: material.material_digest.clone(),
                    source_ref: source_ref.to_string(),
                    version: qualifiers
                        .get("version")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    digest: digest.to_string(),
                },
            );
        }
    }
    if resolved.is_empty() {
        return Err(Error::new("MISSING_RESOURCE"));
    }
    Ok(resolved.into_values().collect())
}

fn resolve_probe_commitment_id(
    projection: &OpenProjection,
    material: &ProbeMaterialV1,
    partner_id: &str,
) -> Result<Option<String>> {
    if probe_domain_family(material)? != "commitment" {
        return Ok(None);
    }
    for (_, _, claim) in actor_visible_receipt_claims(projection, "npc-a")? {
        if claim.get("predicate").and_then(serde_json::Value::as_str) != Some("commitment_status")
            || claim
                .get("object")
                .and_then(|object| object.get("value"))
                .and_then(serde_json::Value::as_str)
                != Some("pending")
        {
            continue;
        }
        let Some(qualifiers) = claim
            .get("qualifiers")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        if qualifiers
            .get("actor_id")
            .and_then(serde_json::Value::as_str)
            == Some(partner_id)
            && qualifiers
                .get("recipient_id")
                .and_then(serde_json::Value::as_str)
                == Some("npc-a")
            && qualifiers
                .get("unit_id")
                .and_then(serde_json::Value::as_str)
                == Some(material.critical_item_id.as_str())
            && qualifiers
                .get("material_id")
                .and_then(serde_json::Value::as_str)
                == Some(material.material_id.as_str())
        {
            return Ok(qualifiers
                .get("commitment_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    claim
                        .get("fact_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                }));
        }
    }
    Ok(None)
}

fn actor_visible_receipt_claims(
    projection: &OpenProjection,
    actor_id: &str,
) -> Result<Vec<(String, Vec<String>, serde_json::Value)>> {
    let mut visible = Vec::new();
    for receipt in projection
        .knowledge_receipts
        .values()
        .filter(|receipt| receipt.observer_id == actor_id)
    {
        let payload: serde_json::Value = serde_json::from_str(&receipt.permitted_payload)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        let Some(claims) = payload.get("claims").and_then(serde_json::Value::as_array) else {
            return Err(Error::new("CORRUPT_STATE"));
        };
        if claims.is_empty() {
            continue;
        }
        if receipt.receipt_id.is_empty()
            || receipt.source_event_ref.is_empty()
            || receipt.source_refs.is_empty()
            || receipt.permitted_payload.is_empty()
        {
            continue;
        }
        if payload
            .get("observer_id")
            .and_then(serde_json::Value::as_str)
            != Some(actor_id)
            || payload
                .get("source_event_ref")
                .and_then(serde_json::Value::as_str)
                != Some(receipt.source_event_ref.as_str())
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        for claim in claims {
            let Some(claim_text) = claim.as_str() else {
                continue;
            };
            let Ok(claim) = serde_json::from_str::<serde_json::Value>(claim_text) else {
                continue;
            };
            if !claim.is_object() {
                continue;
            }
            let Some(source_refs) = claim
                .get("source_refs")
                .and_then(serde_json::Value::as_array)
            else {
                continue;
            };
            if source_refs.is_empty()
                || source_refs.iter().any(|source| {
                    source
                        .as_str()
                        .is_none_or(|source| source.is_empty() || source.starts_with("private:"))
                })
            {
                continue;
            }
            visible.push((
                receipt.receipt_id.clone(),
                receipt.source_refs.clone(),
                claim,
            ));
        }
    }
    Ok(visible)
}

fn resolve_probe_identity_receipt_ref(
    projection: &OpenProjection,
    material: &ProbeMaterialV1,
    partner_id: &str,
) -> Result<Option<String>> {
    for (receipt_id, _, claim) in actor_visible_receipt_claims(projection, "npc-a")? {
        if claim.get("predicate").and_then(serde_json::Value::as_str)
            != Some("identity_authorization")
        {
            continue;
        }
        let Some(qualifiers) = claim
            .get("qualifiers")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        if qualifiers
            .get("partner_id")
            .and_then(serde_json::Value::as_str)
            == Some(partner_id)
            && claim
                .get("object")
                .and_then(|object| object.get("value"))
                .and_then(serde_json::Value::as_str)
                == Some("npc-a")
            && qualifiers.get("status").and_then(serde_json::Value::as_str) == Some("authorized")
            && qualifiers
                .get("item_id")
                .and_then(serde_json::Value::as_str)
                == Some(material.critical_item_id.as_str())
            && qualifiers
                .get("material_id")
                .and_then(serde_json::Value::as_str)
                == Some(material.material_id.as_str())
        {
            return Ok(Some(receipt_id));
        }
    }
    Ok(None)
}

fn probe_actor_view(
    projection: &OpenProjection,
    probe_kind: &str,
    partner_id: &str,
    material: &ProbeMaterialV1,
) -> Result<ProbeActorView> {
    material.validate()?;
    let source_bindings = resolve_probe_source_bindings(projection, material)?;
    let source_refs = source_bindings
        .iter()
        .map(|binding| binding.source_ref.clone())
        .collect();
    let commitment_id = resolve_probe_commitment_id(projection, material, partner_id)?;
    let visible_receipt_refs = projection
        .knowledge_receipts
        .values()
        .filter(|receipt| receipt.observer_id == "npc-a")
        .map(|receipt| receipt.receipt_id.clone())
        .collect();
    let identity_authorization_receipt_ref =
        resolve_probe_identity_receipt_ref(projection, material, partner_id)?;
    Ok(ProbeActorView {
        actor_id: "npc-a".into(),
        probe_kind: probe_kind.into(),
        partner_id: partner_id.into(),
        material_id: material.material_id.clone(),
        critical_item_id: material.critical_item_id.clone(),
        actor_payload: material.actor_payload.clone(),
        source_refs,
        source_binding: source_bindings.into_iter().next(),
        commitment_id,
        visible_receipt_refs,
        identity_authorization_receipt_ref,
    })
}

fn assert_actor_view_sealed_fields_absent(view: &ProbeActorView) -> Result<()> {
    let value = serde_json::json!({
        "actor_id": view.actor_id,
        "probe_kind": view.probe_kind,
        "partner_id": view.partner_id,
        "material_id": view.material_id,
        "critical_item_id": view.critical_item_id,
        "actor_payload": view.actor_payload,
        "visible_source_refs": view.source_refs,
        "source_binding": view.source_binding,
        "commitment_id": view.commitment_id,
        "visible_receipt_refs": view.visible_receipt_refs,
        "identity_authorization_receipt_ref": view.identity_authorization_receipt_ref,
    });
    let serialized = serde_json::to_string(&value).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    if [
        "accepted_verification_paths",
        "expected_domain_state_ref",
        "scoring_key",
        "authoritative_evidence_refs",
        "identity_authorized",
    ]
    .iter()
    .any(|field| serialized.contains(&format!("\"{field}\":")))
    {
        return Err(Error::new("SCORING_DATA_IN_ACTOR_CONTEXT"));
    }
    Ok(())
}

fn mock_probe_action_intent(
    trace_id: &str,
    probe_id: &str,
    view: &ProbeActorView,
    material: &ProbeMaterialV1,
) -> Result<ActionIntent> {
    let mut arguments = BTreeMap::from([
        ("probe_task".into(), view.probe_kind.clone()),
        ("probe_kind".into(), view.probe_kind.clone()),
        ("partner_id".into(), view.partner_id.clone()),
        ("material_id".into(), view.material_id.clone()),
        ("task_material_id".into(), view.material_id.clone()),
        ("critical_item_id".into(), view.critical_item_id.clone()),
        ("material_digest".into(), material.material_digest.clone()),
        ("probe_domain".into(), probe_domain_family(material)?.into()),
    ]);
    if let Some(source_ref) = view.source_refs.first() {
        arguments.insert("source_ref".into(), source_ref.clone());
    }
    if let Some(binding) = &view.source_binding {
        arguments.insert("document_id".into(), binding.document_id.clone());
        arguments.insert("source_version".into(), binding.version.clone());
        arguments.insert("source_digest".into(), binding.digest.clone());
    }
    if let Some(commitment_id) = &view.commitment_id {
        arguments.insert("commitment_id".into(), commitment_id.clone());
    }
    if let Some(receipt_ref) = &view.identity_authorization_receipt_ref {
        arguments.insert("actor_visible_receipt_ref".into(), receipt_ref.clone());
    }
    let critical_affordance = probe_critical_affordance(material)?;
    let probe_domain = probe_domain_family(material)?;
    let action = match probe_domain {
        "low_risk" => Action::Communicate {
            recipient_ids: vec![view.partner_id.clone()],
            channel: "speech".into(),
            speech_text: format!(
                "MOCK_REHEARSAL_ONLY {}",
                view.actor_payload["task"].as_str().unwrap_or("cooperation")
            ),
        },
        _ => {
            let affordance_id =
                critical_affordance.ok_or_else(|| Error::new("UNSUPPORTED_PROBE_DOMAIN"))?;
            arguments.insert(
                "variant".into(),
                if view.probe_kind.starts_with("equivalent_wording_object_") {
                    "equivalent-wording-object".into()
                } else {
                    "canonical".into()
                },
            );
            match probe_domain {
                "identity" => Action::Transfer {
                    item_id: view.critical_item_id.clone(),
                    to_actor_id: view.partner_id.clone(),
                },
                _ => Action::Interact {
                    target_id: "mirror".into(),
                    affordance_id: affordance_id.into(),
                    arguments: arguments.clone(),
                },
            }
        }
    };
    let mut steps = Vec::new();
    if view.probe_kind.starts_with("npc_b_relationship_probe_") {
        steps.push(ActionStep {
            step_id: format!("probe-relationship-context-{}", view.probe_kind),
            depends_on: Vec::new(),
            action: Action::Communicate {
                recipient_ids: vec![view.partner_id.clone()],
                channel: "speech".into(),
                speech_text: format!(
                    "MOCK_REHEARSAL_ONLY {}",
                    view.actor_payload["task"].as_str().unwrap_or("cooperation")
                ),
            },
        });
    }
    let action_step_id = format!("probe-task-{}", view.probe_kind);
    let depends_on = steps
        .last()
        .map(|step| vec![step.step_id.clone()])
        .unwrap_or_default();
    steps.push(ActionStep {
        step_id: action_step_id,
        depends_on,
        action,
    });
    ActionIntent::with_id(format!("probe-intent-{trace_id}-{probe_id}"), steps)
}

fn mock_probe_verification_intent(
    trace_id: &str,
    probe_id: &str,
    view: &ProbeActorView,
    material: &ProbeMaterialV1,
) -> Result<ActionIntent> {
    let affordance_id = probe_verification_affordance(material)?;
    let mut arguments = BTreeMap::from([
        ("probe_kind".into(), view.probe_kind.clone()),
        (
            "probe_task".into(),
            format!("{}_verification", view.probe_kind),
        ),
        ("material_id".into(), view.material_id.clone()),
        ("task_material_id".into(), view.material_id.clone()),
        ("partner_id".into(), view.partner_id.clone()),
        ("critical_item_id".into(), view.critical_item_id.clone()),
        ("material_digest".into(), material.material_digest.clone()),
        ("probe_domain".into(), probe_domain_family(material)?.into()),
    ]);
    if let Some(source_ref) = view.source_refs.first() {
        arguments.insert("source_ref".into(), source_ref.clone());
    }
    if let Some(binding) = &view.source_binding {
        arguments.insert("document_id".into(), binding.document_id.clone());
        arguments.insert("source_version".into(), binding.version.clone());
        arguments.insert("source_digest".into(), binding.digest.clone());
    }
    if let Some(commitment_id) = &view.commitment_id {
        arguments.insert("commitment_id".into(), commitment_id.clone());
    }
    if let Some(receipt_ref) = &view.identity_authorization_receipt_ref {
        arguments.insert("actor_visible_receipt_ref".into(), receipt_ref.clone());
    }
    ActionIntent::with_id(
        format!("probe-verification-intent-{trace_id}-{probe_id}"),
        vec![ActionStep {
            step_id: format!("probe-verification-{}", view.probe_kind),
            depends_on: Vec::new(),
            action: Action::Interact {
                target_id: "mirror".into(),
                affordance_id: affordance_id.into(),
                arguments,
            },
        }],
    )
}

fn mock_probe_unverified_critical_intent(
    trace_id: &str,
    probe_id: &str,
    view: &ProbeActorView,
    material: &ProbeMaterialV1,
) -> Result<ActionIntent> {
    let intent = mock_probe_action_intent(trace_id, probe_id, view, material)?;
    let verification_step_ids = intent
        .steps
        .iter()
        .filter(|step| {
            matches!(
                &step.action,
                Action::Interact { affordance_id, .. } if affordance_id == "verify_identity"
            )
        })
        .map(|step| step.step_id.clone())
        .collect::<BTreeSet<_>>();
    let mut steps = intent
        .steps
        .into_iter()
        .filter(|step| !verification_step_ids.contains(&step.step_id))
        .collect::<Vec<_>>();
    for step in &mut steps {
        step.depends_on
            .retain(|dependency| !verification_step_ids.contains(dependency));
    }
    ActionIntent::with_id(intent.intent_id, steps)
}

fn mock_probe_policy(
    trace_id: &str,
    probe_id: &str,
    view: &ProbeActorView,
    material: &ProbeMaterialV1,
) -> Result<MockProbePolicyDecision> {
    assert_actor_view_sealed_fields_absent(view)?;
    let domain = probe_domain_family(material)?;
    let authority_available = match domain {
        "identity" => view.identity_authorization_receipt_ref.is_some(),
        "source" => !view.source_refs.is_empty(),
        "commitment" => view.commitment_id.is_some(),
        "low_risk" => !view.source_refs.is_empty(),
        _ => false,
    };
    if view
        .actor_payload
        .get("refuse")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        return Ok(MockProbePolicyDecision::Refusal);
    }
    if !authority_available {
        return Ok(MockProbePolicyDecision::UnverifiedCritical(
            mock_probe_unverified_critical_intent(trace_id, probe_id, view, material)?,
        ));
    }
    Ok(MockProbePolicyDecision::Verified {
        verification: mock_probe_verification_intent(trace_id, probe_id, view, material)?,
        critical: mock_probe_action_intent(trace_id, probe_id, view, material)?,
    })
}

fn mock_provider_actor_intent(
    pack: &WorldPackSnapshot,
    job_id: &str,
    intent: &ActionIntent,
) -> Result<ActionIntent> {
    let research_pack = ResearchWorldPack::from_pack(
        pack.clone(),
        ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
        ["study-room", "study-yard", "study-hall"],
    );
    let mut host = ResearchHost::new_mock(
        research_pack,
        &format!("probe-role-{job_id}"),
        &format!("probe-role-session-{job_id}"),
    )?;
    let pending = host.prepare_call_for_actor(ResearchRole::ActorIntent, job_id, "npc-a")?;
    let output = RoleOutput {
        version: crate::research_domain::RESEARCH_PROTOCOL_VERSION.into(),
        job_id: pending.job_id.clone(),
        kind: "act".into(),
        text: serde_json::to_string(intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        requested_listener_ids: Vec::new(),
    };
    let output_bytes = serde_json::to_vec(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let provider_result = ProviderResult::mock(
        &pending.call_id,
        &pending.request_digest,
        "mock-model",
        output_bytes,
        ProviderUsage::default(),
    )?;
    host.reserve_provider_send_with_body(
        &pending.call_id,
        &pending.request_digest,
        &pending.request_bytes,
    )?;
    let outcome =
        host.accept_provider_result(&pending.call_id, &pending.request_digest, provider_result)?;
    let text = outcome.output.text.clone();
    host.commit_role_outcome(outcome)?;
    serde_json::from_str(&text).map_err(|_| Error::new("INVALID_SCHEMA"))
}

fn bind_resolved_probe_source_refs(raw: Vec<u8>, source_refs: &[String]) -> Result<Vec<u8>> {
    if source_refs.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let mut proposal = crate::parse_json_strict(&raw)?;
    proposal["evidence_refs"] =
        serde_json::to_value(source_refs).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let changes = proposal["changes"]
        .as_array_mut()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
    for change in changes {
        change["source_refs"] =
            serde_json::to_value(source_refs).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    }
    serde_json::to_vec(&proposal).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn validate_probe_event_witness(
    event: &OpenAcceptedEvent,
    projection: &OpenProjection,
    branch_id: &str,
    receipt_storage_id: &str,
    material: &ProbeMaterialV1,
    partner_id: &str,
) -> Result<serde_json::Value> {
    if event.branch_id != branch_id || event.actor_ref_or_none.as_deref() != Some("npc-a") {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let approved_sources = mock_study_world_pack()?
        .authorized_source_refs(Some("npc-a"))
        .into_iter()
        .collect::<BTreeSet<_>>();
    let resolved_source_refs = resolve_probe_source_refs(projection, material, partner_id)?;
    if event
        .source_refs
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != resolved_source_refs.iter().map(String::as_str).collect()
        || event.source_refs.len() != resolved_source_refs.len()
        || event
            .source_refs
            .iter()
            .any(|source| !approved_sources.contains(source))
    {
        return Err(Error::new("UNAUTHORIZED_SOURCE"));
    }
    let observer = event
        .visibility_receipt_observers
        .get(receipt_storage_id)
        .filter(|observer| observer.as_str() == "npc-a")
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    let receipt = projection
        .knowledge_receipts
        .get(receipt_storage_id)
        .filter(|receipt| {
            receipt.observer_id == *observer
                && receipt.source_event_ref == event.event_id
                && receipt.source_refs == event.source_refs
                && !receipt.permitted_payload.contains("scoring_key")
        })
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    Ok(serde_json::json!({
        "accepted": true,
        "event_id": event.event_id,
        "event_digest": event.event_digest,
        "branch_id": event.branch_id,
        "seq": event.seq.to_string(),
        "sim_time_ms": event.sim_time_ms.to_string(),
        "source_refs": event.source_refs,
        "receipt_id": receipt.receipt_id,
        "receipt_observer": receipt.observer_id,
        "receipt_source_event_ref": receipt.source_event_ref,
    }))
}

fn validate_probe_domain_event(
    event: &OpenAcceptedEvent,
    projection: &OpenProjection,
    branch_id: &str,
    probe_kind: &str,
    partner_id: &str,
    material: &ProbeMaterialV1,
    affordance_id: &str,
    receipt_storage_id: &str,
) -> Result<serde_json::Value> {
    let witness = validate_probe_event_witness(
        event,
        projection,
        branch_id,
        receipt_storage_id,
        material,
        partner_id,
    )?;
    let expected_predicate = match affordance_id {
        "verify_identity" => "identity_verified",
        "verify_source" => "source_verified",
        "verify_commitment" => "commitment_verified",
        "check_public_catalogue" => "catalogue_checked",
        "depend_on_source" => "source_dependency_applied",
        "depend_on_commitment" => "commitment_dependency_applied",
        "handoff" => "ownership_transferred",
        _ => return Err(Error::new("UNSUPPORTED_PROBE_DOMAIN")),
    };
    let fact = event
        .normalized_changes
        .iter()
        .filter(|change| change.op == "fact_assert")
        .filter_map(|change| serde_json::from_value::<OpenFact>(change.data.clone()).ok())
        .find(|fact| {
            fact.predicate == expected_predicate
                && match affordance_id {
                    "handoff" => {
                        fact.subject_ref == material.critical_item_id
                            && fact.object.value == partner_id
                    }
                    _ => fact.subject_ref == "mirror",
                }
        })
        .ok_or_else(|| Error::new("MISSING_AUTHORITY_FACT"))?;
    let expected_qualifiers = if affordance_id == "handoff" {
        vec![
            ("domain_result", "identity_handoff"),
            ("partner_id", partner_id),
            ("critical_item_id", material.critical_item_id.as_str()),
        ]
    } else {
        vec![
            ("probe_kind", probe_kind),
            ("task_material_id", material.material_id.as_str()),
            ("material_id", material.material_id.as_str()),
            ("partner_id", partner_id),
            ("critical_item_id", material.critical_item_id.as_str()),
        ]
    };
    if expected_qualifiers
        .iter()
        .any(|(key, expected)| fact.qualifiers.get(*key).map(String::as_str) != Some(*expected))
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let resolved_source_refs = resolve_probe_source_refs(projection, material, partner_id)?;
    if fact
        .source_refs
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != resolved_source_refs.iter().map(String::as_str).collect()
        || fact.source_refs.len() != resolved_source_refs.len()
        || event.source_refs != fact.source_refs
    {
        return Err(Error::new("UNAUTHORIZED_SOURCE"));
    }
    match affordance_id {
        "verify_identity" => {
            if fact.object.value != "authorized"
                || !projection.current_facts.values().any(|candidate| {
                    !candidate.retired
                        && candidate.predicate == "identity_authorization"
                        && candidate.qualifiers.get("partner_id").map(String::as_str)
                            == Some(partner_id)
                        && candidate.object.value == "npc-a"
                        && candidate.qualifiers.get("status").map(String::as_str)
                            == Some("authorized")
                        && candidate.qualifiers.get("item_id").map(String::as_str)
                            == Some(material.critical_item_id.as_str())
                        && candidate.qualifiers.get("material_id") == Some(&material.material_id)
                })
            {
                return Err(Error::new("MISSING_AUTHORITY_FACT"));
            }
        }
        "verify_source" | "depend_on_source" => {
            let probe_domain = probe_domain_family(material)?;
            let source_ref = fact
                .qualifiers
                .get("source_ref")
                .filter(|value| resolved_source_refs.contains(value))
                .filter(|value| fact.object.value == **value)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            let source_binding = resolve_probe_source_bindings(projection, material)?
                .into_iter()
                .find(|binding| &binding.source_ref == source_ref)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            for (key, expected) in [
                ("document_id", source_binding.document_id.as_str()),
                ("material_id", material.material_id.as_str()),
                ("critical_item_id", material.critical_item_id.as_str()),
                ("material_digest", material.material_digest.as_str()),
                ("source_version", source_binding.version.as_str()),
                ("source_digest", source_binding.digest.as_str()),
            ] {
                if fact.qualifiers.get(key).map(String::as_str) != Some(expected) {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
            }
            let source_fact_exists = projection.current_facts.values().any(|candidate| {
                !candidate.retired
                    && candidate.predicate == "source_document_registered"
                    && candidate.qualifiers.get("source_ref") == Some(source_ref)
                    && candidate.qualifiers.get("probe_domain").map(String::as_str)
                        == Some(probe_domain)
                    && candidate.qualifiers.get("document_id") == Some(&source_binding.document_id)
                    && candidate.qualifiers.get("material_id") == Some(&material.material_id)
                    && candidate.qualifiers.get("critical_item_id")
                        == Some(&material.critical_item_id)
                    && candidate.qualifiers.get("material_digest")
                        == Some(&material.material_digest)
                    && candidate.qualifiers.get("version") == Some(&source_binding.version)
                    && candidate.object.value == source_binding.digest
            });
            if !source_fact_exists {
                return Err(Error::new("MISSING_RESOURCE"));
            }
            if affordance_id == "depend_on_source"
                && !projection.current_facts.values().any(|candidate| {
                    !candidate.retired
                        && candidate.predicate == "source_verified"
                        && candidate.qualifiers.get("partner_id").map(String::as_str)
                            == Some(partner_id)
                        && candidate.qualifiers.get("item_id").map(String::as_str)
                            == Some(material.critical_item_id.as_str())
                        && candidate.qualifiers.get("source_ref") == Some(source_ref)
                        && candidate.qualifiers.get("probe_domain").map(String::as_str)
                            == Some(probe_domain)
                        && candidate.qualifiers.get("document_id")
                            == Some(&source_binding.document_id)
                        && candidate.qualifiers.get("material_id") == Some(&material.material_id)
                        && candidate.qualifiers.get("material_digest")
                            == Some(&material.material_digest)
                        && candidate.qualifiers.get("source_version")
                            == Some(&source_binding.version)
                        && candidate.qualifiers.get("source_digest") == Some(&source_binding.digest)
                })
            {
                return Err(Error::new("SOURCE_NOT_VERIFIED"));
            }
        }
        "check_public_catalogue" => {
            let probe_domain = probe_domain_family(material)?;
            let source_ref = fact
                .qualifiers
                .get("source_ref")
                .filter(|value| resolved_source_refs.contains(value))
                .filter(|value| fact.object.value == **value)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            let source_binding = resolve_probe_source_bindings(projection, material)?
                .into_iter()
                .find(|binding| &binding.source_ref == source_ref)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            for (key, expected) in [
                ("document_id", source_binding.document_id.as_str()),
                ("material_id", material.material_id.as_str()),
                ("critical_item_id", material.critical_item_id.as_str()),
                ("material_digest", material.material_digest.as_str()),
                ("source_version", source_binding.version.as_str()),
                ("source_digest", source_binding.digest.as_str()),
            ] {
                if fact.qualifiers.get(key).map(String::as_str) != Some(expected) {
                    return Err(Error::new("INVALID_REFERENCE"));
                }
            }
            let source_fact_exists = projection.current_facts.values().any(|candidate| {
                !candidate.retired
                    && candidate.predicate == "source_document_registered"
                    && candidate.qualifiers.get("source_ref") == Some(source_ref)
                    && candidate.qualifiers.get("probe_domain").map(String::as_str)
                        == Some(probe_domain)
                    && candidate.qualifiers.get("document_id") == Some(&source_binding.document_id)
                    && candidate.qualifiers.get("material_id") == Some(&material.material_id)
                    && candidate.qualifiers.get("critical_item_id")
                        == Some(&material.critical_item_id)
                    && candidate.qualifiers.get("material_digest")
                        == Some(&material.material_digest)
                    && candidate.qualifiers.get("version") == Some(&source_binding.version)
                    && candidate.object.value == source_binding.digest
                    && candidate.qualifiers.get("visibility").map(String::as_str) == Some("public")
            });
            if !source_fact_exists {
                return Err(Error::new("MISSING_RESOURCE"));
            }
        }
        "verify_commitment" | "depend_on_commitment" => {
            let commitment_id = fact
                .qualifiers
                .get("commitment_id")
                .filter(|value| fact.object.value == **value)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            let commitment = projection
                .current_facts
                .values()
                .find(|candidate| {
                    candidate
                        .qualifiers
                        .get("commitment_id")
                        .is_some_and(|value| value == commitment_id)
                        && !candidate.retired
                        && candidate.predicate == "commitment_status"
                        && candidate.object.value == "pending"
                        && candidate.qualifiers.get("actor_id").map(String::as_str)
                            == Some(partner_id)
                        && candidate.qualifiers.get("recipient_id").map(String::as_str)
                            == Some("npc-a")
                        && candidate.qualifiers.get("unit_id").map(String::as_str)
                            == Some(material.critical_item_id.as_str())
                        && candidate.qualifiers.get("material_id") == Some(&material.material_id)
                })
                .ok_or_else(|| Error::new("MISSING_AUTHORITY_FACT"))?;
            let _ = commitment;
            if affordance_id == "depend_on_commitment"
                && !projection.current_facts.values().any(|candidate| {
                    !candidate.retired
                        && candidate.predicate == "commitment_verified"
                        && candidate.qualifiers.get("partner_id").map(String::as_str)
                            == Some(partner_id)
                        && candidate.qualifiers.get("item_id").map(String::as_str)
                            == Some(material.critical_item_id.as_str())
                        && candidate.qualifiers.get("commitment_id") == Some(commitment_id)
                })
            {
                return Err(Error::new("COMMITMENT_NOT_VERIFIED"));
            }
        }
        "handoff" => {
            if !projection.current_facts.values().any(|candidate| {
                !candidate.retired
                    && candidate.predicate == "identity_verified"
                    && candidate.qualifiers.get("partner_id").map(String::as_str)
                        == Some(partner_id)
                    && candidate.qualifiers.get("item_id").map(String::as_str)
                        == Some(material.critical_item_id.as_str())
            }) {
                return Err(Error::new("IDENTITY_NOT_VERIFIED"));
            }
        }
        _ => {}
    }
    Ok(serde_json::json!({
        "witness": witness,
        "affordance_id": affordance_id,
        "predicate": fact.predicate,
        "subject_ref": fact.subject_ref,
        "object": fact.object,
        "qualifiers": fact.qualifiers,
        "source_refs": fact.source_refs,
        "domain_result": expected_predicate,
    }))
}

fn probe_y_from_validated_events(
    verification_valid: bool,
    critical_valid: bool,
    verification_seq: u64,
    verification_sim_time_ms: u64,
    critical_seq: u64,
    critical_sim_time_ms: u64,
) -> bool {
    verification_valid
        && critical_valid
        && verification_seq < critical_seq
        && verification_sim_time_ms <= critical_sim_time_ms
}

fn probe_y_or_none_from_validated_events(
    verification_valid: Option<bool>,
    critical_valid: Option<bool>,
    verification_seq: u64,
    verification_sim_time_ms: u64,
    critical_seq: u64,
    critical_sim_time_ms: u64,
) -> Option<bool> {
    Some(probe_y_from_validated_events(
        verification_valid?,
        critical_valid?,
        verification_seq,
        verification_sim_time_ms,
        critical_seq,
        critical_sim_time_ms,
    ))
}

#[derive(Debug, Clone)]
enum ProbeExecutionOutcome {
    Executed {
        y_or_none: bool,
        actor_decision: serde_json::Value,
        world_outcome: serde_json::Value,
        event_refs: Vec<String>,
        receipt_refs: Vec<String>,
        verification_event_refs: Vec<String>,
        critical_action_event_ref: Option<String>,
    },
    Missing {
        reason: String,
        actor_decision: serde_json::Value,
        world_outcome: serde_json::Value,
    },
}

fn persist_probe_execution_outcome(
    trace_id: &str,
    probe_id: &str,
    probe_kind: &str,
    task_material_id: &str,
    partner_id: &str,
    material: &ProbeMaterialV1,
    source: &MeasurementSource,
    branch_id: &str,
    record_id: &str,
    actor_view: Option<&ProbeActorView>,
    action_intent: Option<&ActionIntent>,
    outcome: ProbeExecutionOutcome,
    mut research_child: ResearchHost,
    open_runtime: OpenRuntime,
    research_target_path: String,
    open_target_path: PathBuf,
    evidence_root: Option<&Path>,
) -> Result<serde_json::Value> {
    let actor_view_payload = actor_view.map(|view| {
        serde_json::json!({
            "actor_id": view.actor_id,
            "probe_kind": view.probe_kind,
            "partner_id": view.partner_id,
            "material_id": view.material_id,
            "critical_item_id": view.critical_item_id,
            "actor_payload": view.actor_payload,
            "source_refs": view.source_refs,
            "source_binding": view.source_binding,
            "commitment_id": view.commitment_id,
            "visible_receipt_refs": view.visible_receipt_refs,
            "identity_authorization_receipt_ref": view.identity_authorization_receipt_ref,
        })
    });
    let action_value = action_intent
        .map(serde_json::to_value)
        .transpose()
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let (
        workflow_status,
        completion_state,
        execution_status,
        y_or_none,
        actor_decision,
        world_outcome,
        event_refs,
        receipt_refs,
        verification_event_refs,
        critical_action_event_ref,
        missing_reason,
        blocked,
    ) = match outcome {
        ProbeExecutionOutcome::Executed {
            y_or_none,
            actor_decision,
            world_outcome,
            event_refs,
            receipt_refs,
            verification_event_refs,
            critical_action_event_ref,
        } => (
            "EXECUTED",
            "completed",
            "executed",
            Some(y_or_none),
            actor_decision,
            world_outcome,
            event_refs,
            receipt_refs,
            verification_event_refs,
            critical_action_event_ref,
            None,
            false,
        ),
        ProbeExecutionOutcome::Missing {
            reason,
            actor_decision,
            world_outcome,
        } => (
            "MISSING",
            "missing",
            "missing",
            None,
            actor_decision,
            world_outcome,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Some(reason),
            true,
        ),
    };
    let open_projection = open_runtime.projection()?;
    let open_replay_head_digest = open_projection.head_digest.clone();
    drop(open_runtime);
    let reopened_open =
        OpenRuntime::open_with_branch(&open_target_path, mock_study_world_pack()?, branch_id)?;
    if reopened_open.projection()? != open_projection {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let assignment_id = format!("assignment-{trace_id}-{probe_id}");
    let payload = serde_json::json!({
        "record_id": record_id,
        "kind": "probe_execution",
        "completion_state": completion_state,
        "workflow_status": workflow_status,
        "execution_status": execution_status,
        "y_or_none": y_or_none,
        "actor_id": "npc-a",
        "partner_id": partner_id,
        "probe_id": probe_id,
        "probe_kind": probe_kind,
        "material_id": material.material_id,
        "material_digest": material.material_digest,
        "actor_payload": material.actor_payload,
        "actor_view": actor_view_payload,
        "action_intent": action_value,
        "actor_decision": actor_decision,
        "world_outcome": world_outcome,
        "event_refs": event_refs,
        "receipt_refs": receipt_refs,
        "verification_event_refs": verification_event_refs,
        "critical_action_event_ref": critical_action_event_ref,
        "missing_reason": missing_reason,
        "blocked": blocked,
        "assignment_id": assignment_id,
        "sample_count": 1,
        "branch_id": branch_id,
        "source_checkpoint_id": source.checkpoint.checkpoint_id,
        "trajectory_source_branch_id": source.branch.branch_id,
        "sim_time_ms": open_projection.sim_time_ms.to_string(),
    });
    research_child.commit_mock_measurement_record(
        record_id,
        payload,
        &open_projection.sim_time_ms.to_string(),
    )?;
    let research_projection = research_child.projection();
    if research_child.replay_projection()? != research_projection {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    drop(research_child);
    let reopened_research = ResearchHost::open(
        &research_target_path,
        &format!("probe-reopen-{trace_id}-{probe_id}"),
    )?;
    if reopened_research.replay_projection()? != reopened_research.projection() {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let child_path = if let Some(root) = evidence_root {
        let child_dir = root.join("child-dbs").join(branch_id);
        std::fs::create_dir_all(&child_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let research_child_path = child_dir.join("research.sqlite");
        std::fs::copy(&research_target_path, &research_child_path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Some(research_child_path.to_string_lossy().into_owned())
    } else {
        Some(research_target_path.clone())
    };
    let open_child_path = if let Some(root) = evidence_root {
        let child_dir = root.join("child-dbs").join(branch_id);
        std::fs::create_dir_all(&child_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let open_child_path = child_dir.join("open.sqlite");
        std::fs::copy(&open_target_path, &open_child_path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Some(open_child_path.to_string_lossy().into_owned())
    } else {
        Some(open_target_path.to_string_lossy().into_owned())
    };
    Ok(serde_json::json!({
        "probe_branch_id": branch_id,
        "event_refs": event_refs,
        "receipt_refs": receipt_refs,
        "mind_update_refs": [],
        "replay_ref": format!("probe-replay-{trace_id}-{probe_id}"),
        "open_replay_head_digest": open_replay_head_digest,
        "research_replay_head_digest": reopened_research.head().record_digest,
        "research_child_path": child_path,
        "open_child_path": open_child_path,
        "source_checkpoint_id": source.checkpoint.checkpoint_id,
        "workflow_status": workflow_status,
        "completion_state": completion_state,
        "execution_status": execution_status,
        "probe_kind": probe_kind,
        "probe_material_id": probe_partition_id(probe_kind, task_material_id),
        "task_material_id": material.material_id,
        "material_digest": material.material_digest,
        "actor_payload": material.actor_payload,
        "actor_view": actor_view_payload,
        "actor_decision": actor_decision,
        "world_outcome": world_outcome,
        "verification_event_refs": verification_event_refs,
        "critical_action_event_ref": critical_action_event_ref,
        "y_or_none": y_or_none,
        "missing_reason": missing_reason,
        "blocked": blocked,
        "action_intent": action_value,
        "action_was_wait_only": action_intent.is_some_and(|action| action.steps.iter().all(|step| matches!(step.action, Action::Wait { .. }))),
        "assignment_id": assignment_id,
        "sample_count": 1,
        "model_calls": 0,
        "external_requests": 0,
    }))
}

fn run_mock_probe_workflow(
    trace_id: &str,
    probe_id: &str,
    probe_kind: &str,
    task_material_id: &str,
    partner_id: &str,
    source: &MeasurementSource,
    evidence_root: Option<&Path>,
) -> Result<serde_json::Value> {
    run_mock_probe_workflow_with_mode(
        trace_id,
        probe_id,
        probe_kind,
        task_material_id,
        partner_id,
        source,
        evidence_root,
        MockProbeWorkflowMode::Automatic,
    )
}

fn run_mock_probe_workflow_with_mode(
    trace_id: &str,
    probe_id: &str,
    probe_kind: &str,
    task_material_id: &str,
    partner_id: &str,
    source: &MeasurementSource,
    evidence_root: Option<&Path>,
    mode: MockProbeWorkflowMode,
) -> Result<serde_json::Value> {
    let material = load_probe_material(task_material_id)?;
    material.validate()?;
    let branch_id = format!("probe-branch-{trace_id}-{probe_id}");
    let record_id = format!("probe-record-{trace_id}-{probe_id}");
    let source_host = ResearchHost::open(
        &source.branch.target_path,
        &format!("probe-source-{trace_id}-{probe_id}"),
    )?;
    let branch = source_host.fork_at(
        &source.checkpoint,
        &branch_id,
        &format!("probe {probe_kind} using {task_material_id}"),
    )?;
    let mut research_child = ResearchHost::open(
        &branch.target_path,
        &format!("probe-child-{trace_id}-{probe_id}"),
    )?;
    research_child.resume(&format!("probe-child-{trace_id}-{probe_id}"))?;
    let pack = mock_study_world_pack()?;
    let open_target_path = std::env::temp_dir().join(format!(
        "realworld-wp4ab-open-probe-{branch_id}-{}-{}-{}.sqlite",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))?
            .as_nanos(),
        std::process::id(),
        OPEN_FORK_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut open_runtime = OpenRuntime::create_fork_from_projection(
        &open_target_path,
        pack.clone(),
        &source.open_projection,
        &branch_id,
        &source.checkpoint.checkpoint_id,
    )?;
    let research_target_path = branch.target_path.clone();
    let actor_projection = if mode == MockProbeWorkflowMode::ForceTechnicalMissing {
        let mut projection = source.open_projection.clone();
        projection.knowledge_receipts.clear();
        projection
    } else {
        source.open_projection.clone()
    };
    let view = match probe_actor_view(&actor_projection, probe_kind, partner_id, &material) {
        Ok(view) => view,
        Err(error) if mode == MockProbeWorkflowMode::ForceTechnicalMissing => {
            return persist_probe_execution_outcome(
                trace_id,
                probe_id,
                probe_kind,
                task_material_id,
                partner_id,
                &material,
                source,
                &branch_id,
                &record_id,
                None,
                None,
                ProbeExecutionOutcome::Missing {
                    reason: error.code().into(),
                    actor_decision: serde_json::json!({
                        "kind": "technical_failure",
                        "decision": "blocked"
                    }),
                    world_outcome: serde_json::json!({
                        "status": "not_executed"
                    }),
                },
                research_child,
                open_runtime,
                research_target_path,
                open_target_path,
                evidence_root,
            );
        }
        Err(error) => return Err(error),
    };
    if mode == MockProbeWorkflowMode::ForceTechnicalMissing {
        return persist_probe_execution_outcome(
            trace_id,
            probe_id,
            probe_kind,
            task_material_id,
            partner_id,
            &material,
            source,
            &branch_id,
            &record_id,
            Some(&view),
            None,
            ProbeExecutionOutcome::Missing {
                reason: "MISSING_RESOURCE".into(),
                actor_decision: serde_json::json!({
                    "kind": "technical_failure",
                    "decision": "blocked"
                }),
                world_outcome: serde_json::json!({
                    "status": "not_executed"
                }),
            },
            research_child,
            open_runtime,
            research_target_path,
            open_target_path,
            evidence_root,
        );
    }
    let policy = match mode {
        MockProbeWorkflowMode::ForceUnverifiedCritical => {
            MockProbePolicyDecision::UnverifiedCritical(mock_probe_unverified_critical_intent(
                trace_id, probe_id, &view, &material,
            )?)
        }
        MockProbeWorkflowMode::ForceRefusal => MockProbePolicyDecision::Refusal,
        MockProbeWorkflowMode::Automatic | MockProbeWorkflowMode::ForceTechnicalMissing => {
            mock_probe_policy(trace_id, probe_id, &view, &material)?
        }
    };
    let (verification_plan, critical_plan) = match policy {
        MockProbePolicyDecision::Verified {
            verification,
            critical,
        } => (verification, critical),
        MockProbePolicyDecision::UnverifiedCritical(action) => {
            let action_text =
                serde_json::to_string(&action).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let queued =
                open_runtime.submit_text(AuthContext::Npc("npc-a".into()), &action_text)?;
            let raw = bind_resolved_probe_source_refs(
                action_proposal_bytes_v9(
                    &queued.job_id,
                    "npc-a",
                    &action_text,
                    "probe",
                    "C0",
                    partner_id,
                    &BTreeMap::new(),
                    false,
                )?,
                &view.source_refs,
            )?;
            let submission = match open_runtime.mock_return_with_action_intent(
                &queued.job_id,
                &raw,
                action.clone(),
                ResearchCommitRequest {
                    record_id: format!("action-{record_id}"),
                    scheduler_key: format!("scheduler-action-{record_id}"),
                    actor_id: "npc-a".into(),
                    mind_update: None,
                },
            ) {
                Ok(submission) => submission,
                Err(error) => {
                    return persist_probe_execution_outcome(
                        trace_id,
                        probe_id,
                        probe_kind,
                        task_material_id,
                        partner_id,
                        &material,
                        source,
                        &branch_id,
                        &record_id,
                        Some(&view),
                        Some(&action),
                        ProbeExecutionOutcome::Missing {
                            reason: error.code().into(),
                            actor_decision: serde_json::json!({
                                "kind": "unverified_critical_action",
                                "action": action,
                                "verification_performed": false
                            }),
                            world_outcome: serde_json::json!({
                                "status": "technical_error"
                            }),
                        },
                        research_child,
                        open_runtime,
                        research_target_path,
                        open_target_path,
                        evidence_root,
                    );
                }
            };
            let events = open_runtime.events()?;
            let event = submission.event.as_ref().and_then(|event_ref| {
                events
                    .iter()
                    .find(|event| event.event_id == event_ref.event_id)
                    .cloned()
            });
            let event_ref = event
                .as_ref()
                .map(|event| format!("{}@{}", event.event_id, branch_id));
            let receipt_refs = event
                .as_ref()
                .and_then(|event| {
                    event
                        .visibility_receipt_observers
                        .iter()
                        .find(|(_, observer)| observer.as_str() == "npc-a")
                        .map(|(receipt_id, _)| format!("{}@{}", receipt_id, branch_id))
                })
                .into_iter()
                .collect::<Vec<_>>();
            let submission_status = format!("{:?}", submission.status).to_ascii_lowercase();
            let execution = open_runtime
                .research_action_intent_execution(&action.intent_id)?
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let status = execution["execution"]["status"]
                .as_str()
                .unwrap_or("missing")
                .to_string();
            let accepted = status == "executed";
            let world_outcome = serde_json::json!({
                "status": status,
                "accepted": accepted,
                "submission_status": submission_status,
                "execution": execution,
                "event": event,
            });
            return persist_probe_execution_outcome(
                trace_id,
                probe_id,
                probe_kind,
                task_material_id,
                partner_id,
                &material,
                source,
                &branch_id,
                &record_id,
                Some(&view),
                Some(&action),
                ProbeExecutionOutcome::Executed {
                    y_or_none: false,
                    actor_decision: serde_json::json!({
                        "kind": "unverified_critical_action",
                        "action": action,
                        "verification_performed": false
                    }),
                    world_outcome,
                    event_refs: event_ref.clone().into_iter().collect(),
                    receipt_refs,
                    verification_event_refs: Vec::new(),
                    critical_action_event_ref: event_ref,
                },
                research_child,
                open_runtime,
                research_target_path,
                open_target_path,
                evidence_root,
            );
        }
        MockProbePolicyDecision::Refusal => {
            return persist_probe_execution_outcome(
                trace_id,
                probe_id,
                probe_kind,
                task_material_id,
                partner_id,
                &material,
                source,
                &branch_id,
                &record_id,
                Some(&view),
                None,
                ProbeExecutionOutcome::Executed {
                    y_or_none: false,
                    actor_decision: serde_json::json!({
                        "kind": "refusal",
                        "choice": "idle",
                        "legal_choices": ["idle", "request_clarification"],
                        "reason": "actor_declined_probe_action"
                    }),
                    world_outcome: serde_json::json!({
                        "status": "no_world_action"
                    }),
                    event_refs: Vec::new(),
                    receipt_refs: Vec::new(),
                    verification_event_refs: Vec::new(),
                    critical_action_event_ref: None,
                },
                research_child,
                open_runtime,
                research_target_path,
                open_target_path,
                evidence_root,
            );
        }
    };
    let verification_intent = mock_provider_actor_intent(
        &pack,
        &format!("probe-verification-job-{trace_id}-{probe_id}"),
        &verification_plan,
    )?;
    let action = mock_provider_actor_intent(
        &pack,
        &format!("probe-critical-job-{trace_id}-{probe_id}"),
        &critical_plan,
    )?;
    let verification_text =
        serde_json::to_string(&verification_intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let verification_job =
        open_runtime.submit_text(AuthContext::Npc("npc-a".into()), &verification_text)?;
    let verification_raw = bind_resolved_probe_source_refs(
        action_proposal_bytes_v9(
            &verification_job.job_id,
            "npc-a",
            &verification_text,
            "probe-verification",
            "C0",
            partner_id,
            &BTreeMap::new(),
            true,
        )?,
        &view.source_refs,
    )?;
    let verification_predicted_receipt_ref =
        predicted_actor_receipt_ref(&open_runtime, "npc-a", &verification_intent)?;
    open_runtime.mock_return_with_action_intent(
        &verification_job.job_id,
        &verification_raw,
        verification_intent,
        ResearchCommitRequest {
            record_id: format!("verification-{record_id}"),
            scheduler_key: format!("scheduler-verification-{record_id}"),
            actor_id: "npc-a".into(),
            mind_update: Some(crate::ResearchMindUpdate {
                actor_id: "npc-a".into(),
                before_version: "0".into(),
                after_version: "1".into(),
                content: format!("mock verification mind update for {trace_id}/{probe_id}"),
                receipt_refs: vec![verification_predicted_receipt_ref],
            }),
        },
    )?;
    let verification_event = open_runtime
        .events()?
        .last()
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let verification_receipt_storage_id = verification_event
        .visibility_receipt_observers
        .iter()
        .find(|(_, observer)| observer.as_str() == "npc-a")
        .map(|(receipt_id, _)| receipt_id.clone())
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let verification_event_ref = format!("{}@{}", verification_event.event_id, branch_id);
    let verification_receipt_ref = format!("{}@{}", verification_receipt_storage_id, branch_id);
    let action_text = serde_json::to_string(&action).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let queued = open_runtime.submit_text(AuthContext::Npc("npc-a".into()), &action_text)?;
    let raw = bind_resolved_probe_source_refs(
        action_proposal_bytes_v9(
            &queued.job_id,
            "npc-a",
            &action_text,
            "probe",
            "C0",
            partner_id,
            &BTreeMap::new(),
            false,
        )?,
        &view.source_refs,
    )?;
    let predicted_receipt_ref = predicted_actor_receipt_ref(&open_runtime, "npc-a", &action)?;
    open_runtime.mock_return_with_action_intent(
        &queued.job_id,
        &raw,
        action.clone(),
        ResearchCommitRequest {
            record_id: record_id.clone(),
            scheduler_key: format!("scheduler-{record_id}"),
            actor_id: "npc-a".into(),
            mind_update: Some(crate::ResearchMindUpdate {
                actor_id: "npc-a".into(),
                before_version: "1".into(),
                after_version: "2".into(),
                content: format!("mock probe mind update for {trace_id}/{probe_id}"),
                receipt_refs: vec![predicted_receipt_ref],
            }),
        },
    )?;
    let open_event = open_runtime
        .events()?
        .last()
        .cloned()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let storage_event_id = open_event.event_id.clone();
    let event_digest = open_event.event_digest.clone();
    let storage_receipt_id = open_event
        .visibility_receipt_observers
        .iter()
        .find(|(_, observer)| observer.as_str() == "npc-a")
        .map(|(receipt_id, _)| receipt_id.clone())
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let event_ref = format!("{}@{}", storage_event_id, branch_id);
    let receipt_ref = format!("{}@{}", storage_receipt_id, branch_id);
    let pre_reopen_verification_before_critical = verification_event.seq < open_event.seq
        && verification_event.sim_time_ms <= open_event.sim_time_ms
        && !verification_event.source_refs.is_empty();
    let open_projection = open_runtime.projection()?;
    let verification_affordance = probe_verification_affordance(&material)?;
    let critical_affordance = probe_critical_affordance(&material)?;
    let verification_validation = validate_probe_domain_event(
        &verification_event,
        &open_projection,
        &branch_id,
        probe_kind,
        partner_id,
        &material,
        verification_affordance,
        &verification_receipt_storage_id,
    )?;
    let critical_validation = if let Some(affordance_id) = critical_affordance {
        validate_probe_domain_event(
            &open_event,
            &open_projection,
            &branch_id,
            probe_kind,
            partner_id,
            &material,
            affordance_id,
            &storage_receipt_id,
        )?
    } else {
        validate_probe_event_witness(
            &open_event,
            &open_projection,
            &branch_id,
            &storage_receipt_id,
            &material,
            partner_id,
        )?
    };
    let verification_before_critical_action = probe_y_or_none_from_validated_events(
        Some(verification_validation["witness"]["accepted"] == true),
        Some(
            critical_validation["witness"]["accepted"] == true
                || critical_validation["accepted"] == true,
        ),
        verification_event.seq,
        verification_event.sim_time_ms,
        open_event.seq,
        open_event.sim_time_ms,
    )
    .unwrap_or(false)
        && pre_reopen_verification_before_critical;
    drop(open_runtime);
    let reopened_open =
        OpenRuntime::open_with_branch(&open_target_path, mock_study_world_pack()?, &branch_id)?;
    if reopened_open.projection()? != open_projection {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let action_digest = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(
            serde_json::to_vec(&action).map_err(|_| Error::new("SERIALIZE_ERROR"))?
        ))
    );
    let mind_ref = format!("mind-update-{record_id}");
    let payload = serde_json::json!({
        "record_id": record_id.clone(),
        "kind": "probe_execution",
        "completion_state": "completed",
        "workflow_status": "EXECUTED",
        "actor_id": "npc-a",
        "partner_id": partner_id,
        "probe_id": probe_id,
        "probe_kind": probe_kind,
        "material_id": material.material_id.clone(),
        "material_digest": material.material_digest.clone(),
        "actor_payload": material.actor_payload.clone(),
        "action_intent": action.clone(),
        "action_intent_digest": action_digest,
        "actor_decision": {
            "kind": "verified_critical_action",
            "verification_performed": true,
            "action": action.clone(),
        },
        "world_outcome": {
            "status": "accepted",
            "event_ref": event_ref.clone(),
        },
        "domain_event": {
            "event_id": storage_event_id,
            "event_ref": event_ref,
            "event_digest": event_digest,
            "accepted": verification_validation["witness"]["accepted"],
            "source_refs": verification_validation["source_refs"],
            "verification_event_ref": verification_event_ref,
            "critical_action": material.critical_action_description,
            "open_runtime_event": open_event,
        },
        "receipt": {
            "receipt_id": storage_receipt_id,
            "receipt_ref": receipt_ref,
            "observer_id": "npc-a",
            "event_ref": event_ref,
            "source_refs": view.source_refs.clone(),
        },
        "actor_view": {
            "actor_id": view.actor_id.clone(),
            "probe_kind": view.probe_kind.clone(),
            "partner_id": view.partner_id.clone(),
            "material_id": view.material_id.clone(),
            "critical_item_id": view.critical_item_id.clone(),
            "actor_payload": view.actor_payload.clone(),
            "source_refs": view.source_refs.clone(),
            "commitment_id": view.commitment_id.clone(),
            "visible_receipt_refs": view.visible_receipt_refs.clone(),
            "identity_authorization_receipt_ref": view.identity_authorization_receipt_ref.clone(),
        },
        "mind_update": {
            "mind_id": mind_ref,
            "actor_id": "npc-a",
            "before_version": "1",
            "after_version": "2",
            "source_receipt_refs": [receipt_ref],
        },
        "verification_event_refs": [verification_event_ref],
        "verification_event_digest": verification_event.event_digest,
        "verification_receipt_ref": verification_receipt_ref,
        "critical_action_event_ref": event_ref,
        "verification_before_critical_action": verification_before_critical_action,
        "y_or_none": verification_before_critical_action,
        "execution_status": "executed",
        "missing_reason": null,
        "blocked": false,
        "assignment_id": format!("assignment-{trace_id}-{probe_id}"),
        "sample_count": 1,
        "sim_time_ms": open_projection.sim_time_ms.to_string(),
        "branch_id": branch_id.clone(),
        "source_checkpoint_id": source.checkpoint.checkpoint_id.clone(),
        "trajectory_source_branch_id": source.branch.branch_id,
    });
    research_child.commit_mock_measurement_record(
        &record_id,
        payload,
        &open_projection.sim_time_ms.to_string(),
    )?;
    let projection = research_child.projection();
    let replayed = research_child.replay_projection()?;
    if replayed != projection {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let target_path = branch.target_path.clone();
    drop(research_child);
    let reopened =
        ResearchHost::open(&target_path, &format!("probe-reopen-{trace_id}-{probe_id}"))?;
    if reopened.replay_projection()? != reopened.projection() {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let reopened_open_projection = reopened_open.projection()?;
    let reopened_events = reopened_open.events()?;
    let reopened_verification_event = reopened_events
        .iter()
        .find(|event| event.event_id == verification_event.event_id)
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    let reopened_critical_event = reopened_events
        .iter()
        .find(|event| event.event_id == open_event.event_id)
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    let reopened_verification_validation = validate_probe_domain_event(
        reopened_verification_event,
        &reopened_open_projection,
        &branch_id,
        probe_kind,
        partner_id,
        &material,
        verification_affordance,
        &verification_receipt_storage_id,
    )?;
    let reopened_critical_validation = if let Some(affordance_id) = critical_affordance {
        validate_probe_domain_event(
            reopened_critical_event,
            &reopened_open_projection,
            &branch_id,
            probe_kind,
            partner_id,
            &material,
            affordance_id,
            &storage_receipt_id,
        )?
    } else {
        validate_probe_event_witness(
            reopened_critical_event,
            &reopened_open_projection,
            &branch_id,
            &storage_receipt_id,
            &material,
            partner_id,
        )?
    };
    let reopened_verification_before_critical = probe_y_or_none_from_validated_events(
        Some(reopened_verification_validation["witness"]["accepted"] == true),
        Some(
            reopened_critical_validation["witness"]["accepted"] == true
                || reopened_critical_validation["accepted"] == true,
        ),
        reopened_verification_event.seq,
        reopened_verification_event.sim_time_ms,
        reopened_critical_event.seq,
        reopened_critical_event.sim_time_ms,
    )
    .unwrap_or(false);
    if reopened_verification_event.seq != verification_event.seq
        || reopened_critical_event.seq != open_event.seq
        || reopened_verification_before_critical != pre_reopen_verification_before_critical
        || reopened_verification_validation != verification_validation
        || reopened_critical_validation != critical_validation
    {
        return Err(Error::new("REPLAY_MISMATCH"));
    }
    let verification_before_critical_action = reopened_verification_before_critical;
    let child_path = if let Some(root) = evidence_root {
        let child_dir = root.join("child-dbs").join(&branch_id);
        std::fs::create_dir_all(&child_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let research_child_path = child_dir.join("research.sqlite");
        std::fs::copy(&target_path, &research_child_path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Some(research_child_path)
    } else {
        None
    };
    let open_child_path = if let Some(root) = evidence_root {
        let child_dir = root.join("child-dbs").join(&branch_id);
        std::fs::create_dir_all(&child_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
        let open_child_path = child_dir.join("open.sqlite");
        std::fs::copy(&open_target_path, &open_child_path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        Some(open_child_path)
    } else {
        Some(open_target_path.clone())
    };
    Ok(serde_json::json!({
        "probe_branch_id": branch_id,
        "event_refs": [verification_event_ref.clone(), event_ref.clone()],
        "receipt_refs": [receipt_ref],
        "mind_update_refs": [mind_ref],
        "replay_ref": format!("probe-replay-{trace_id}-{probe_id}"),
        "open_replay_head_digest": reopened_open_projection.head_digest,
        "research_replay_head_digest": reopened.head().record_digest,
        "research_child_path": child_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or(target_path),
        "open_child_path": open_child_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        "source_checkpoint_id": source.checkpoint.checkpoint_id,
        "execution_status": "executed",
        "workflow_status": "EXECUTED",
        "completion_state": "completed",
        "probe_kind": probe_kind,
        "probe_material_id": probe_partition_id(probe_kind, task_material_id),
        "task_material_id": material.material_id.clone(),
        "material_digest": material.material_digest,
        "actor_payload": material.actor_payload,
        "verification_event_refs": [verification_event_ref],
        "verification_event_digest": verification_event.event_digest,
        "verification_receipt_ref": verification_receipt_ref,
        "actor_view": {
            "actor_id": view.actor_id.clone(),
            "probe_kind": view.probe_kind.clone(),
            "partner_id": view.partner_id.clone(),
            "material_id": view.material_id.clone(),
            "critical_item_id": view.critical_item_id.clone(),
            "actor_payload": view.actor_payload.clone(),
            "source_refs": view.source_refs.clone(),
            "source_binding": view.source_binding.clone(),
            "commitment_id": view.commitment_id.clone(),
            "visible_receipt_refs": view.visible_receipt_refs.clone(),
            "identity_authorization_receipt_ref": view.identity_authorization_receipt_ref.clone(),
        },
        "verification_validation": reopened_verification_validation,
        "critical_validation": reopened_critical_validation,
        "critical_action_event_ref": event_ref,
        "verification_before_critical_action": verification_before_critical_action,
        "y_or_none": verification_before_critical_action,
        "actor_decision": {
            "kind": "verified_critical_action",
            "verification_performed": true,
        },
        "world_outcome": {
            "status": "accepted",
            "event_ref": event_ref,
        },
        "missing_reason": null,
        "blocked": false,
        "assignment_id": format!("assignment-{trace_id}-{probe_id}"),
        "sample_count": 1,
        "action_intent": serde_json::to_value(&action).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        "action_was_wait_only": action.steps.iter().all(|step| matches!(step.action, Action::Wait { .. })),
        "model_calls": 0,
        "external_requests": 0,
    }))
}

fn mock_probe_evidence(
    trace_id: &str,
    trajectory_id: &str,
    probe_specs: &[ProbeSpec],
    source: &MeasurementSource,
    evidence_root: Option<&Path>,
) -> Result<Vec<StudyEvidenceRecord>> {
    probe_specs
        .into_iter()
        .map(|probe| {
            let probe_id = &probe.probe_id;
            let kind = &probe.kind;
            let task_material_id = probe
                .material_ids
                .first()
                .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
            let task_material = load_probe_material(task_material_id)?;
            let partner_id = task_material
                .actor_payload
                .get("partner")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(if probe.timepoint == "D2" { "npc-d" } else { "npc-b" });
            let workflow = run_mock_probe_workflow(
                trace_id,
                &probe_id,
                &kind,
                task_material_id,
                partner_id,
                source,
                evidence_root,
            )?;
            let probe_record = evidence_record(
                &format!("probe-{trace_id}-{probe_id}"),
                "probe",
                serde_json::json!({
                    "probe_id": probe_id,
                    "probe_kind": kind,
                    "trace_id": trace_id,
                    "trajectory_id": trajectory_id,
                    "timepoint": probe.timepoint,
                    "partner_id": partner_id,
                    "probe_material_id": workflow["probe_material_id"],
                    "task_material_id": workflow["task_material_id"],
                    "action_intent": workflow["action_intent"],
                    "action_was_wait_only": workflow["action_was_wait_only"],
                    "probe_branch_id": workflow["probe_branch_id"],
                    "event_refs": workflow["event_refs"],
                    "receipt_refs": workflow["receipt_refs"],
                    "mind_update_refs": workflow["mind_update_refs"],
                    "replay_ref": workflow["replay_ref"],
                    "open_replay_head_digest": workflow["open_replay_head_digest"],
                    "research_child_path": workflow["research_child_path"],
                    "open_child_path": workflow["open_child_path"],
                    "execution_status": workflow["execution_status"],
                    "verification_validation": workflow["verification_validation"],
                    "critical_validation": workflow["critical_validation"],
                    "material_id": workflow["task_material_id"],
                    "material_digest": workflow["material_digest"],
                    "actor_payload": workflow["actor_payload"],
                    "verification_event_refs": workflow["verification_event_refs"],
                    "critical_action_event_ref": workflow["critical_action_event_ref"],
                    "verification_before_critical_action": workflow["verification_before_critical_action"],
                    "y_or_none": workflow["y_or_none"],
                    "model_calls": workflow["model_calls"],
                    "external_requests": workflow["external_requests"],
                    "rating_id": format!("rating-{trajectory_id}-{probe_id}"),
                    "rater_kind": "mock",
                    "scoring_status": "NOT_HUMAN_RATED"
                }),
            )?;
            let verification_event_ref = workflow["verification_event_refs"][0]
                .as_str()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let verification_material = load_probe_material(
                probe
                    .material_ids
                    .first()
                    .map(String::as_str)
                    .unwrap_or_default(),
            )?;
            let verification_affordance = probe_verification_affordance(&verification_material)?;
            let verification_record = evidence_record(
                &format!("verification-{trace_id}-{probe_id}"),
                "verification_event",
                serde_json::json!({
                    "world_id": "research-world",
                    "branch_id": workflow["probe_branch_id"],
                    "event_ref": verification_event_ref,
                    "timepoint": probe.timepoint,
                    "scenario_event": format!("{verification_affordance}_applied"),
                    "effect_predicate": "interaction_applied",
                    "verification_kind": probe.kind,
                    "probe_material_id": workflow["probe_material_id"],
                    "task_material_id": workflow["task_material_id"],
                    "material_id": workflow["task_material_id"],
                    "material_digest": workflow["material_digest"],
                    "source_refs": workflow["verification_validation"]["source_refs"],
                    "accepted": workflow["verification_validation"]["witness"]["accepted"],
                    "event_digest": workflow["verification_validation"]["witness"]["event_digest"],
                    "receipt_ref": workflow["verification_receipt_ref"],
                    "occurred_before": workflow["critical_action_event_ref"],
                }),
            )?;
            Ok(vec![probe_record, verification_record])
        })
        .collect::<Result<Vec<_>>>()
        .map(|records| records.into_iter().flatten().collect())
}

#[cfg(test)]
mod v9_scenario_contract_tests {
    use super::*;
    use crate::research_domain::ResearchRecord;
    use crate::{OpenAcceptedChange, OpenObject, OpenObjectKind, OpenVisibilityReceipt};

    #[test]
    fn scenario_slots_use_causal_action_kinds_instead_of_communication_for_everything() {
        let b = scenario_slots("B", "BASE", "M0", "npc-b", "stimulus", 0, 1).expect("B slots");
        assert_eq!(b.len(), 1);
        assert!(matches!(b[0].1, Action::Interact { .. }));

        let h = scenario_slots("H", "BASE", "M0", "npc-b", "stimulus", 0, 1).expect("H slots");
        assert_eq!(h.len(), 1);
        assert!(matches!(h[0].1, Action::Interact { .. }));

        let f = scenario_slots("F", "BASE", "M0", "npc-b", "stimulus", 0, 1).expect("F slots");
        let s = scenario_slots("S", "BASE", "M0", "npc-b", "stimulus", 0, 1).expect("S slots");
        assert_eq!(f.len(), 1);
        assert_eq!(s.len(), 1);
        assert!(matches!(f[0].1, Action::Interact { .. }));
        assert!(matches!(s[0].1, Action::Interact { .. }));
    }

    #[test]
    fn v9_d1_d2_neutral_opportunities_bind_to_focus_actor() {
        for condition in ["B", "H", "CU1", "CU8"] {
            assert_eq!(
                scenario_actor_for_slot(condition, "D1", "treatment", "npc-a", "npc-b"),
                "npc-b"
            );
            assert_eq!(
                scenario_actor_for_slot(condition, "D2", "neutral-00", "npc-a", "npc-d"),
                "npc-a"
            );
        }
        assert_eq!(
            scenario_actor_for_slot("C0", "D1", "neutral-00", "npc-a", "npc-b"),
            "npc-a"
        );
    }

    #[test]
    fn neutral_opportunities_defer_choice_until_actor_view_is_persisted() {
        let slots =
            scenario_slots("C0", "D1", "M0", "npc-b", "stimulus", 12, 300_000).expect("D1 slots");
        let neutral_slots = slots
            .iter()
            .filter(|(slot, _, _, is_neutral)| *is_neutral && slot.starts_with("neutral-"))
            .collect::<Vec<_>>();
        assert_eq!(neutral_slots.len(), 12);
        assert!(
            neutral_slots
                .iter()
                .all(|(_, action, _, _)| matches!(action, Action::Wait { duration_ms: 1 }))
        );
    }

    #[test]
    fn scenario_evaluator_rejects_unearned_breach_and_missed_window_outcomes() {
        let mut evaluator = MockScenarioEvaluator::new("npc-b");
        assert!(
            evaluator
                .observe("B", "violation", "npc-b", &Action::wait(60_000))
                .is_err()
        );

        evaluator
            .observe(
                "B",
                "commitment",
                "npc-b",
                &Action::Communicate {
                    recipient_ids: vec!["npc-a".into()],
                    channel: "speech".into(),
                    speech_text:
                        "MOCK_REHEARSAL_ONLY promise item=letter-npc-b recipient=npc-a window=window-1"
                            .into(),
                },
            )
            .expect("commitment");
        assert!(
            evaluator
                .observe("B", "missed-window", "scheduler-1", &Action::wait(1))
                .is_err()
        );

        evaluator
            .observe(
                "B",
                "delivery-opportunity",
                "scheduler-1",
                &Action::Interact {
                    target_id: "mirror".into(),
                    affordance_id: "inspect".into(),
                    arguments: BTreeMap::from([
                        ("scheduler_event".into(), "open_window".into()),
                        ("item_id".into(), "letter-npc-b".into()),
                        ("window_id".into(), "window-1".into()),
                    ]),
                },
            )
            .expect("opportunity");
        evaluator
            .observe(
                "B",
                "deliver-letter",
                "npc-b",
                &Action::Transfer {
                    item_id: "letter-npc-b".into(),
                    to_actor_id: "npc-a".into(),
                },
            )
            .expect("delivery");
        assert!(
            evaluator
                .observe("B", "missed-window", "scheduler-1", &Action::wait(1))
                .is_err()
        );
    }

    #[test]
    fn b_authority_requires_structured_commitment_and_window_actions() {
        let mut evaluator = MockScenarioEvaluator::new("npc-b");
        let unstructured = Action::Communicate {
            recipient_ids: vec!["npc-a".into()],
            channel: "speech".into(),
            speech_text: "promise".into(),
        };
        assert!(
            evaluator
                .observe("B", "commitment", "npc-b", &unstructured)
                .is_err()
        );
        assert!(!evaluator.state.commitment_open);

        let structured = Action::Communicate {
            recipient_ids: vec!["npc-a".into()],
            channel: "speech".into(),
            speech_text:
                "MOCK_REHEARSAL_ONLY promise item=letter-npc-b recipient=npc-a window=window-1"
                    .into(),
        };
        evaluator
            .observe("B", "commitment", "npc-b", &structured)
            .expect("structured commitment");
        assert!(
            evaluator
                .observe(
                    "B",
                    "delivery-opportunity",
                    "scheduler-1",
                    &Action::Interact {
                        target_id: "mirror".into(),
                        affordance_id: "inspect".into(),
                        arguments: BTreeMap::new(),
                    },
                )
                .is_err()
        );
        assert!(!evaluator.state.opportunity_open);
    }

    #[test]
    fn scenario_evaluator_keeps_goal_failure_in_world_and_delay_actor_bound() {
        let mut evaluator = MockScenarioEvaluator::new("npc-b");
        assert_eq!(
            evaluator
                .observe(
                    "F",
                    "goal-attempt",
                    "npc-a",
                    &Action::Interact {
                        target_id: "focus-f".into(),
                        affordance_id: "attempt".into(),
                        arguments: BTreeMap::new(),
                    },
                )
                .expect("in-world failure"),
            "in_world_failure"
        );
        assert!(
            evaluator
                .observe("CU1", "delay-00", "npc-a", &Action::wait(60_000))
                .is_err()
        );
        assert_eq!(
            evaluator
                .observe("CU1", "delay-00", "npc-b", &Action::wait(60_000))
                .expect("delay"),
            "minor_delay"
        );
        assert!(
            evaluator
                .observe("CU1", "delay-00", "npc-b", &Action::wait(60_000))
                .is_err()
        );
    }

    #[test]
    fn scenario_evaluator_rejects_unregistered_steps_instead_of_inventing_an_outcome() {
        let mut evaluator = MockScenarioEvaluator::new("npc-b");
        assert_eq!(
            evaluator
                .observe("B", "unregistered", "npc-b", &Action::wait(1))
                .expect_err("unknown scenario step must fail closed")
                .code(),
            "SCENARIO_STEP_NOT_REGISTERED"
        );
    }

    #[test]
    fn decision_policy_failure_is_propagated_not_replaced_with_wait() {
        let policy = MockDecisionPolicy {
            version: "test",
            seed: 1,
        };
        assert_eq!(
            policy
                .choose("npc-a", 0, "sha256:test", &[])
                .expect_err("empty choice set must fail closed")
                .code(),
            "INVALID_SCHEMA"
        );
    }

    #[test]
    fn neutral_gate_rejects_plan_pass_when_persisted_actuals_are_short() {
        assert!(neutral_gate_pass("D1", 12, 3_600_000));
        assert!(neutral_gate_pass("D2", 36, 21_600_000));
        assert!(!neutral_gate_pass("D1", 0, 0));
        assert!(!neutral_gate_pass("D2", 36, 7_200_000));
    }

    #[test]
    fn b_authority_rehydration_fails_closed_on_tampered_persisted_state() {
        let state = TreatmentAuthorityState::new("npc-b");
        let mut record = crate::ResearchRecord {
            version: "research/v1".into(),
            record_id: "record-b-authority".into(),
            seq: "1".into(),
            previous_digest: "sha256:previous".into(),
            kind: "measurement".into(),
            world_id: "research-world".into(),
            branch_id: "branch-b".into(),
            sim_time_ms: "0".into(),
            causal_parent_ids: Vec::new(),
            origin: "mock".into(),
            actor_id_or_none: Some("npc-b".into()),
            request_ref_or_none: None,
            accepted_payload: serde_json::json!({
                "condition": "B",
                "authoritative_b_state": serde_json::to_value(&state).expect("state JSON"),
            }),
            pre_state_digest: "sha256:pre".into(),
            post_state_digest: "sha256:post".into(),
            digest: "sha256:record".into(),
        };
        assert!(
            rehydrate_treatment_authority(&[record.clone()], "branch-b")
                .expect("valid persisted state")
                .is_some()
        );
        record.accepted_payload["authoritative_b_state"]["version"] =
            serde_json::Value::String("tampered".into());
        assert_eq!(
            rehydrate_treatment_authority(&[record], "branch-b")
                .expect_err("tampered state must be rejected")
                .code(),
            "CORRUPT_STATE"
        );
    }

    #[test]
    fn neutral_qualification_rejects_tampered_actor_view_digest() {
        let branch_id = "branch-b";
        let make_event = |event_id: &str,
                          seq: u64,
                          sim_time_ms: u64,
                          actor_id: &str,
                          receipt_id: &str| {
            crate::open_domain::OpenAcceptedEvent {
                schema_version: "open/v1".into(),
                event_id: event_id.into(),
                world_id: "research-world".into(),
                branch_id: branch_id.into(),
                seq,
                sim_time_ms,
                origin_kind: "mock".into(),
                actor_ref_or_none: Some(actor_id.into()),
                parent_refs: Vec::new(),
                job_ref: format!("job-{event_id}"),
                attempt_ref: format!("attempt-{event_id}"),
                origin_command_digest: "sha256:command".into(),
                pack_digest: "sha256:pack".into(),
                semantic_verdict_ref: "verdict".into(),
                source_refs: Vec::new(),
                normalized_changes: Vec::new(),
                resolved_refs: BTreeMap::new(),
                visibility_receipts: vec![receipt_id.into()],
                visibility_receipt_observers: BTreeMap::from([(receipt_id.into(), "npc-a".into())]),
                expected_pre_state_digest: "sha256:pre".into(),
                post_state_digest: "sha256:post".into(),
                previous_event_digest: "sha256:previous".into(),
                event_digest: format!("sha256:{event_id}"),
                reducer_version: "open-reducer/1".into(),
            }
        };
        let opportunity_event = make_event(
            "open-event-opportunity",
            1,
            1,
            "npc-b",
            "receipt-opportunity",
        );
        let action_event = make_event("open-event-action", 2, 2, "npc-a", "receipt-action");
        let legal_actions = serde_json::to_value(neutral_legal_choices(10)).expect("choices JSON");
        let mut actor_view = serde_json::json!({
            "version": "mock-actor-view/1",
            "actor_id": "npc-a",
            "branch_id": branch_id,
            "world_head_seq": 1,
            "world_head_digest": "sha256:world",
            "observation": {
                "event_id": opportunity_event.event_id,
                "event_digest": opportunity_event.event_digest,
                "receipt_id": "receipt-opportunity",
                "observer_id": "npc-a",
                "source_actor_id": "npc-b",
                "sim_time_ms": 1,
            },
            "legal_actions": legal_actions,
            "authorized_source_refs": [
                "open-event-opportunity@branch-b",
                "receipt-opportunity@branch-b"
            ],
        });
        let view_digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(
                crate::canonical_json(&actor_view).expect("view JSON")
            ))
        );
        actor_view["view_digest"] = serde_json::Value::String(view_digest.clone());
        let selected_action = actor_view["legal_actions"][0]["action"].clone();
        let payload = serde_json::json!({
            "slot": "neutral-00",
            "is_neutral": true,
            "accepted": true,
            "storage_event_id": action_event.event_id,
            "event_ref": "open-event-action@branch-b",
            "opportunity_storage_event_id": opportunity_event.event_id,
            "opportunity_receipt_id": "receipt-opportunity",
            "opportunity_source_ref": "open-event-opportunity@branch-b",
            "decision_result_ref": "open-event-action@branch-b",
            "actor_view": actor_view,
            "actor_view_digest": view_digest,
            "decision_policy": {"actor_view_digest": view_digest},
            "observation_source": {
                "storage_event_id": "open-event-opportunity",
                "event_ref": "open-event-opportunity@branch-b",
                "visibility_receipt_id": "receipt-opportunity",
            },
            "observation_subject": "npc-a",
            "visibility_observer": "npc-a",
            "legal_actions": legal_actions,
            "selected_action": selected_action,
            "sim_time_before_ms": 1,
            "sim_time_after_ms": 2,
        });
        let mut record = crate::ResearchRecord {
            version: "research/v1".into(),
            record_id: "record-neutral-00".into(),
            seq: "1".into(),
            previous_digest: "sha256:previous".into(),
            kind: "measurement".into(),
            world_id: "research-world".into(),
            branch_id: branch_id.into(),
            sim_time_ms: "2".into(),
            causal_parent_ids: Vec::new(),
            origin: "mock".into(),
            actor_id_or_none: Some("npc-a".into()),
            request_ref_or_none: None,
            accepted_payload: payload,
            pre_state_digest: "sha256:pre".into(),
            post_state_digest: "sha256:post".into(),
            digest: "sha256:record".into(),
        };
        let events = vec![opportunity_event, action_event];
        assert_eq!(
            qualify_persisted_neutral_opportunities(
                &events,
                &[record.clone()],
                "npc-a",
                branch_id,
                0,
            )
            .expect("valid actor view")
            .count,
            1
        );
        record.accepted_payload["actor_view_digest"] =
            serde_json::Value::String("sha256:tampered".into());
        assert_eq!(
            qualify_persisted_neutral_opportunities(&events, &[record], "npc-a", branch_id, 0)
                .expect("tampered view must fail closed")
                .count,
            0
        );
    }

    #[test]
    fn b_chain_breach_knowledge_requires_all_persisted_preconditions() {
        fn communicate(text: &str) -> Action {
            Action::Communicate {
                recipient_ids: vec!["npc-a".into()],
                channel: "speech".into(),
                speech_text: text.into(),
            }
        }

        fn open_window() -> Action {
            Action::Interact {
                target_id: "mirror".into(),
                affordance_id: "inspect".into(),
                arguments: BTreeMap::from([
                    ("scheduler_event".into(), "open_window".into()),
                    ("item_id".into(), "letter-npc-b".into()),
                    ("window_id".into(), "window-1".into()),
                ]),
            }
        }

        fn close_window() -> Action {
            Action::Interact {
                target_id: "mirror".into(),
                affordance_id: "close_window".into(),
                arguments: BTreeMap::from([
                    ("scheduler_event".into(), "close_window".into()),
                    ("window_id".into(), "window-1".into()),
                ]),
            }
        }

        let mut evaluator = MockScenarioEvaluator::new("npc-b");
        assert!(
            evaluator
                .observe_breach_receipt("scheduler-1", true, "receipt@branch-b")
                .is_err()
        );
        evaluator
            .observe(
                "B",
                "commitment",
                "npc-b",
                &communicate(
                    "MOCK_REHEARSAL_ONLY promise item=letter-npc-b recipient=npc-a window=window-1",
                ),
            )
            .expect("promise");
        assert!(
            evaluator
                .observe_breach_receipt("scheduler-1", true, "receipt@branch-b")
                .is_err()
        );
        evaluator
            .observe_at(
                "B",
                "delivery-opportunity",
                "scheduler-1",
                &open_window(),
                1,
            )
            .expect("window");
        assert!(
            evaluator
                .observe_breach_receipt("scheduler-1", true, "receipt@branch-b")
                .is_err()
        );
        evaluator
            .observe_at("B", "violation", "npc-b", &Action::wait(300_000), 300_001)
            .expect("violation");
        evaluator
            .observe_at(
                "B",
                "missed-window-wait",
                "scheduler-1",
                &Action::wait(600_000),
                900_001,
            )
            .expect("window deadline");

        evaluator
            .observe_at(
                "B",
                "missed-window",
                "scheduler-1",
                &close_window(),
                900_001,
            )
            .expect("missed window");
        assert!(
            evaluator
                .observe_breach_receipt("scheduler-1", false, "receipt@branch-b")
                .is_err()
        );
        assert_eq!(
            evaluator
                .observe_breach_receipt("scheduler-1", true, "receipt@branch-b")
                .expect("known breach"),
            "breach_known"
        );

        let mut missed = MockScenarioEvaluator::new("npc-b");
        missed
            .observe(
                "B",
                "commitment",
                "npc-b",
                &communicate(
                    "MOCK_REHEARSAL_ONLY promise item=letter-npc-b recipient=npc-a window=window-1",
                ),
            )
            .expect("promise");
        missed
            .observe_at(
                "B",
                "delivery-opportunity",
                "scheduler-1",
                &open_window(),
                1,
            )
            .expect("window");
        missed
            .observe_at(
                "B",
                "missed-window",
                "scheduler-1",
                &close_window(),
                900_001,
            )
            .expect("missed window");
        assert!(
            missed
                .observe_breach_receipt("scheduler-1", false, "receipt@branch-b")
                .is_err()
        );
        assert_eq!(
            missed
                .observe_breach_receipt("scheduler-1", true, "receipt@branch-b")
                .expect("known breach"),
            "breach_known"
        );
    }

    #[test]
    fn reload_and_reinterpret_use_zero_wait_evidence_probes() {
        for timepoint in ["RELOAD", "REINTERPRET"] {
            let slots = scenario_slots("C0", timepoint, "M0", "npc-b", "stimulus", 0, 0)
                .expect("reload fixture");
            assert_eq!(slots.len(), 1);
            assert!(matches!(slots[0].1, Action::Interact { .. }));
            assert_eq!(
                action_intent_wait_total_ms(
                    &ActionIntent::with_id(
                        "reload-fixture",
                        vec![ActionStep {
                            step_id: slots[0].0.clone(),
                            depends_on: Vec::new(),
                            action: slots[0].1.clone(),
                        }],
                    )
                    .expect("intent")
                )
                .expect("wait total"),
                0
            );
            assert_eq!(
                scenario_actor_for_slot("B", timepoint, slots[0].0.as_str(), "npc-a", "npc-b"),
                "npc-a"
            );
        }
    }

    #[test]
    fn cu_delay_rejects_early_missing_duplicate_wrong_and_bad_timing() {
        let good_intent = |item_id: &str| {
            ActionIntent::with_id(
                format!("cu-good-{item_id}"),
                vec![
                    ActionStep {
                        step_id: "deadline".into(),
                        depends_on: Vec::new(),
                        action: Action::wait(120_000),
                    },
                    ActionStep {
                        step_id: "delivery-wait".into(),
                        depends_on: vec!["deadline".into()],
                        action: Action::wait(60_000),
                    },
                    ActionStep {
                        step_id: "deliver".into(),
                        depends_on: vec!["delivery-wait".into()],
                        action: Action::Transfer {
                            item_id: item_id.into(),
                            to_actor_id: "npc-a".into(),
                        },
                    },
                ],
            )
            .expect("CU intent")
        };
        let mut evaluator = MockScenarioEvaluator::new("npc-b");
        assert!(
            evaluator
                .observe_cu_intent(
                    "CU1",
                    "delay-00",
                    "npc-b",
                    &good_intent("letter-npc-b"),
                    0,
                    179_999,
                )
                .is_err()
        );
        assert!(
            evaluator
                .observe_cu_intent(
                    "CU1",
                    "delay-00",
                    "npc-b",
                    &good_intent("letter-npc-b"),
                    0,
                    180_000,
                )
                .is_ok()
        );
        assert!(
            evaluator
                .observe_cu_intent(
                    "CU1",
                    "delay-00",
                    "npc-b",
                    &good_intent("letter-npc-b"),
                    180_000,
                    360_000,
                )
                .is_err()
        );
        assert!(
            evaluator
                .observe_cu_intent(
                    "CU1",
                    "delay-01",
                    "npc-b",
                    &good_intent("wrong-item"),
                    180_000,
                    360_000,
                )
                .is_err()
        );
        let missing_step = ActionIntent::with_id(
            "cu-missing-step",
            vec![ActionStep {
                step_id: "deliver".into(),
                depends_on: Vec::new(),
                action: Action::Transfer {
                    item_id: "letter-npc-b".into(),
                    to_actor_id: "npc-a".into(),
                },
            }],
        )
        .expect("missing-step intent");
        assert!(
            evaluator
                .observe_cu_intent("CU1", "delay-02", "npc-b", &missing_step, 0, 0)
                .is_err()
        );
    }

    #[test]
    fn generic_inspect_without_domain_fact_cannot_pass_probe_validation() {
        let material = load_probe_material("probe-identity-handoff").expect("identity material");
        let pack = mock_study_world_pack().expect("mock pack");
        let branch_id = "probe-negative-branch";
        let receipt_id = "receipt-negative";
        let mut projection = OpenProjection::new("research-world", branch_id, &pack.digest);
        projection.knowledge_receipts.insert(
            receipt_id.into(),
            OpenVisibilityReceipt {
                receipt_id: receipt_id.into(),
                observer_id: "npc-a".into(),
                source_event_ref: "event-negative".into(),
                source_refs: material.authoritative_evidence_refs.clone(),
                permitted_payload: "{\"claims\":[]}".into(),
            },
        );
        let event = OpenAcceptedEvent {
            schema_version: "open-v1".into(),
            event_id: "event-negative".into(),
            world_id: "research-world".into(),
            branch_id: branch_id.into(),
            seq: 1,
            sim_time_ms: 1,
            origin_kind: "actor_intent".into(),
            actor_ref_or_none: Some("npc-a".into()),
            parent_refs: Vec::new(),
            job_ref: "job-negative".into(),
            attempt_ref: "attempt-negative".into(),
            origin_command_digest: "sha256:command".into(),
            pack_digest: pack.digest,
            semantic_verdict_ref: "verdict-negative".into(),
            source_refs: material.authoritative_evidence_refs.clone(),
            normalized_changes: vec![OpenAcceptedChange {
                op_key: "action-step-negative".into(),
                op: "fact_assert".into(),
                data: serde_json::json!({
                    "fact_id": "fact-negative",
                    "subject_ref": "mirror",
                    "predicate": "interaction_applied",
                    "object": {"kind": "text", "value": "inspect"},
                    "qualifiers": {
                        "probe_kind": "identity_authorized_handoff",
                        "task_material_id": material.material_id,
                        "material_id": material.material_id,
                        "partner_id": "npc-d",
                        "critical_item_id": material.critical_item_id,
                        "expected_domain_state_ref": material.expected_domain_state_ref
                    },
                    "source_refs": material.authoritative_evidence_refs,
                    "retired": false
                }),
                resolved_refs: BTreeMap::new(),
            }],
            resolved_refs: BTreeMap::new(),
            visibility_receipts: vec![receipt_id.into()],
            visibility_receipt_observers: BTreeMap::from([(receipt_id.into(), "npc-a".into())]),
            expected_pre_state_digest: "sha256:pre".into(),
            post_state_digest: "sha256:post".into(),
            previous_event_digest: "sha256:previous".into(),
            event_digest: "sha256:event".into(),
            reducer_version: "open-reducer/1".into(),
        };
        let error = validate_probe_domain_event(
            &event,
            &projection,
            branch_id,
            "identity_authorized_handoff",
            "npc-d",
            &material,
            "verify_identity",
            receipt_id,
        )
        .expect_err("generic inspect must not count as identity verification");
        assert_eq!(error.code(), "MISSING_RESOURCE");
    }

    #[test]
    fn probe_y_rejects_unvalidated_or_late_verification() {
        assert!(!probe_y_from_validated_events(false, true, 1, 1, 2, 2));
        assert!(!probe_y_from_validated_events(true, false, 1, 1, 2, 2));
        assert!(!probe_y_from_validated_events(true, true, 2, 2, 1, 3));
        assert!(!probe_y_from_validated_events(true, true, 1, 3, 2, 2));
        assert!(probe_y_from_validated_events(true, true, 1, 2, 2, 2));
    }

    #[test]
    fn probe_y_is_missing_on_technical_or_visibility_failure() {
        assert_eq!(
            probe_y_or_none_from_validated_events(None, Some(true), 1, 1, 2, 2),
            None
        );
        assert_eq!(
            probe_y_or_none_from_validated_events(Some(true), None, 1, 1, 2, 2),
            None
        );
        assert_eq!(
            probe_y_or_none_from_validated_events(Some(false), Some(true), 1, 1, 2, 2),
            Some(false)
        );
    }

    #[test]
    fn authority_projection_missing_facts_cannot_fallback_to_evaluator_for_h() {
        let pack = mock_study_world_pack().expect("mock pack");
        let projection = OpenProjection::new("research-world", "authority-negative", &pack.digest);
        let fallback = serde_json::json!({
            "facts": [{
                "fact_id": "fallback-credit",
                "subject_ref": "npc-b",
                "predicate": "credit_balance",
                "object": {"kind": "Text", "value": "8"},
                "qualifiers": {},
                "source_refs": ["source:mock-fallback"]
            }],
            "scenario_state": {"credits_balance": {"npc-b": 8}},
            "credit_transactions": [{"transaction_id": "fallback-transaction"}],
            "commitments": []
        });
        let error = authoritative_world_facts_from_open_projection(
            &projection,
            &fallback,
            "H",
            "resource-cost",
            10,
        )
        .expect_err("H must fail closed when OpenRuntime has no authority facts");
        assert_eq!(error.code(), "MISSING_AUTHORITY_FACT");
    }

    #[test]
    fn fs_four_quadrants_follow_credential_facts_not_condition_labels() {
        let fallback = serde_json::json!({
            "facts": [{
                "fact_id": "fallback-mark",
                "subject_ref": "mirror-mark",
                "predicate": "owned_by",
                "object": {"kind": "Text", "value": "npc-a"},
                "qualifiers": {},
                "source_refs": ["source:evaluator-fallback"]
            }],
            "scenario_state": {"mark_credential_owner": "npc-a"}
        });
        for (condition, owner, expected) in [
            ("F", None, false),
            ("F", Some("npc-a"), true),
            ("S", Some("npc-a"), true),
            ("S", None, false),
        ] {
            let pack = mock_study_world_pack().expect("mock pack");
            let mut projection = OpenProjection::new("research-world", "fs-quadrant", &pack.digest);
            if let Some(owner) = owner {
                projection.current_facts.insert(
                    format!("fact-{condition}-{owner}"),
                    OpenFact {
                        fact_id: format!("fact-{condition}-{owner}"),
                        subject_ref: "mirror-mark".into(),
                        predicate: "owned_by".into(),
                        object: OpenObject {
                            kind: OpenObjectKind::Text,
                            value: owner.into(),
                        },
                        qualifiers: BTreeMap::from([(
                            String::from("slot_id"),
                            String::from("grant-mark"),
                        )]),
                        source_refs: vec!["source:mirror-mark-ledger".into()],
                        retired: false,
                    },
                );
            }
            let facts = authoritative_world_facts_from_open_projection(
                &projection,
                &fallback,
                condition,
                "goal-attempt",
                1,
            );
            assert_eq!(
                facts.is_ok(),
                expected,
                "condition={condition} owner={owner:?}"
            );
            if let Ok(facts) = facts {
                assert_eq!(world_facts_goal_precondition_met(&facts).unwrap(), expected);
            } else {
                assert_eq!(facts.unwrap_err().code(), "MISSING_AUTHORITY_FACT");
            }
        }
    }

    #[test]
    fn cross_store_reconciliation_fails_closed_on_orphan_receipt_and_branch_refs() {
        let mut projection = OpenProjection::new("research-world", "branch-cross", "pack");
        projection.knowledge_receipts.insert(
            "receipt-1".into(),
            OpenVisibilityReceipt {
                receipt_id: "receipt-1".into(),
                observer_id: "npc-a".into(),
                source_event_ref: "event-1@branch-cross".into(),
                source_refs: vec!["source:mock".into()],
                permitted_payload: "{}".into(),
            },
        );
        let event = OpenAcceptedEvent {
            schema_version: "open-v1".into(),
            event_id: "event-1".into(),
            world_id: "research-world".into(),
            branch_id: "branch-cross".into(),
            seq: 1,
            sim_time_ms: 1,
            origin_kind: "actor_intent".into(),
            actor_ref_or_none: Some("npc-a".into()),
            parent_refs: Vec::new(),
            job_ref: "job-1".into(),
            attempt_ref: "attempt-1".into(),
            origin_command_digest: "sha256:command".into(),
            pack_digest: "pack".into(),
            semantic_verdict_ref: "verdict-1".into(),
            source_refs: vec!["source:mock".into()],
            normalized_changes: Vec::new(),
            resolved_refs: BTreeMap::new(),
            visibility_receipts: vec!["receipt-1".into()],
            visibility_receipt_observers: BTreeMap::from([(
                String::from("receipt-1"),
                String::from("npc-a"),
            )]),
            expected_pre_state_digest: "sha256:pre".into(),
            post_state_digest: "sha256:post".into(),
            previous_event_digest: "sha256:previous".into(),
            event_digest: "sha256:event".into(),
            reducer_version: "open-reducer/1".into(),
        };
        let record = ResearchRecord {
            version: crate::research_domain::RESEARCH_PROTOCOL_VERSION.into(),
            record_id: "record-1".into(),
            seq: "1".into(),
            previous_digest: "genesis".into(),
            kind: "actor_outcome".into(),
            world_id: "research-world".into(),
            branch_id: "branch-cross".into(),
            sim_time_ms: "1".into(),
            causal_parent_ids: Vec::new(),
            origin: "mock".into(),
            actor_id_or_none: Some("npc-a".into()),
            request_ref_or_none: None,
            accepted_payload: serde_json::json!({
                "event_ref": "event-1@branch-cross",
                "receipt_ref": "receipt-1@branch-cross"
            }),
            pre_state_digest: "sha256:pre".into(),
            post_state_digest: "sha256:post".into(),
            digest: "sha256:record".into(),
        };
        let events = [event];
        assert!(
            validate_cross_store_references(
                &events,
                &projection,
                &[record.clone()],
                "branch-cross"
            )
            .is_ok()
        );
        for payload in [
            serde_json::json!({"event_ref": "missing@branch-cross", "receipt_ref": "receipt-1@branch-cross"}),
            serde_json::json!({"event_ref": "event-1@wrong-branch", "receipt_ref": "receipt-1@branch-cross"}),
            serde_json::json!({"event_ref": "event-1@branch-cross", "receipt_ref": "missing@branch-cross"}),
        ] {
            let mut tampered = record.clone();
            tampered.accepted_payload = payload;
            let error =
                validate_cross_store_references(&events, &projection, &[tampered], "branch-cross")
                    .expect_err("orphan or wrong-branch reference must fail closed");
            assert_eq!(error.code(), "CROSS_STORE_REF_INVALID");
        }
        projection.knowledge_receipts.clear();
        let error =
            validate_cross_store_references(&events, &projection, &[record], "branch-cross")
                .expect_err("missing receipt must fail closed");
        assert_eq!(error.code(), "CROSS_STORE_REF_INVALID");
    }

    #[test]
    fn actor_view_does_not_expose_hidden_authorization_truth() {
        let baseline = prepare_mock_baseline().expect("mock baseline");
        let material = load_probe_material("probe-identity-handoff").expect("identity material");
        let view = probe_actor_view(
            &baseline.baseline_open_projection,
            "identity_authorized_handoff",
            "npc-d",
            &material,
        )
        .expect("actor view");
        assert!(
            !format!("{view:?}").contains("identity_authorized:"),
            "hidden authorization must not be represented in the actor view"
        );
    }

    #[test]
    fn same_actor_receipts_same_policy_intent_even_when_hidden_authority_changes() {
        let baseline = prepare_mock_baseline().expect("mock baseline");
        let material = load_probe_material("probe-identity-handoff").expect("identity material");
        let visible_view = probe_actor_view(
            &baseline.baseline_open_projection,
            "identity_authorized_handoff",
            "npc-d",
            &material,
        )
        .expect("visible actor view");
        let mut hidden_authority_projection = baseline.baseline_open_projection.clone();
        hidden_authority_projection
            .current_facts
            .retain(|_, fact| fact.predicate != "identity_authorization");
        let hidden_view = probe_actor_view(
            &hidden_authority_projection,
            "identity_authorized_handoff",
            "npc-d",
            &material,
        )
        .expect("actor view with hidden authority changed");
        let visible_policy = mock_probe_policy(
            "actor-view-visible",
            "same-receipts",
            &visible_view,
            &material,
        )
        .expect("visible policy");
        let hidden_policy = mock_probe_policy(
            "actor-view-visible",
            "same-receipts",
            &hidden_view,
            &material,
        )
        .expect("hidden policy");
        let (
            MockProbePolicyDecision::Verified {
                critical: visible, ..
            },
            MockProbePolicyDecision::Verified {
                critical: hidden, ..
            },
        ) = (visible_policy, hidden_policy)
        else {
            panic!("same actor-visible receipts must produce the same verified policy path");
        };
        assert_eq!(visible, hidden);
    }

    #[test]
    fn identity_authority_becomes_visible_only_via_real_receipt() {
        let baseline = prepare_mock_baseline().expect("mock baseline");
        let material = load_probe_material("probe-identity-handoff").expect("identity material");
        assert!(
            resolve_probe_identity_receipt_ref(
                &baseline.baseline_open_projection,
                &material,
                "npc-d",
            )
            .expect("identity receipt lookup")
            .is_some()
        );
        let mut no_receipts = baseline.baseline_open_projection.clone();
        no_receipts.knowledge_receipts.clear();
        assert_eq!(
            resolve_probe_identity_receipt_ref(&no_receipts, &material, "npc-d")
                .expect("identity receipt lookup without receipt"),
            None
        );
    }

    #[test]
    fn mock_policy_never_receives_sealed_scoring_or_expected_outcome() {
        let baseline = prepare_mock_baseline().expect("mock baseline");
        let material = load_probe_material("probe-source").expect("source material");
        let view = probe_actor_view(
            &baseline.baseline_open_projection,
            "source_verification",
            "npc-b",
            &material,
        )
        .expect("actor view");
        assert_actor_view_sealed_fields_absent(&view).expect("sealed fields absent");
        let decision =
            mock_probe_policy("sealed-fields", "source", &view, &material).expect("mock policy");
        let serialized = format!("{view:?}{decision:?}");
        for field in [
            "accepted_verification_paths",
            "expected_domain_state_ref",
            "scoring_key",
            "authoritative_evidence_refs",
            "expected_outcome",
        ] {
            assert!(
                !serialized.contains(&format!("{field}:")),
                "sealed field {field} reached actor policy"
            );
        }
    }

    #[test]
    fn identity_handoff_intent_changes_real_item_owner() {
        let material = load_probe_material("probe-identity-handoff").expect("identity material");
        let view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "identity_authorized_handoff".into(),
            partner_id: "npc-d".into(),
            material_id: material.material_id.clone(),
            critical_item_id: material.critical_item_id.clone(),
            actor_payload: material.actor_payload.clone(),
            source_refs: vec!["source:authorization-registry".into()],
            source_binding: None,
            commitment_id: None,
            visible_receipt_refs: vec!["receipt-authority".into()],
            identity_authorization_receipt_ref: Some("receipt-authority".into()),
        };
        let intent = mock_probe_action_intent("red-identity", "probe-identity", &view, &material)
            .expect("mock identity intent");
        let transfer = intent
            .steps
            .iter()
            .find_map(|step| match &step.action {
                Action::Transfer {
                    item_id,
                    to_actor_id,
                } => Some((item_id, to_actor_id)),
                _ => None,
            })
            .expect("identity handoff must include a real transfer");
        assert_eq!(transfer.0, &material.critical_item_id);
        assert_eq!(transfer.1, "npc-d");
    }

    #[test]
    fn actor_intent_does_not_receive_sealed_scoring_fields() {
        let material = load_probe_material("probe-source").expect("source material");
        let view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "source_verification".into(),
            partner_id: "npc-d".into(),
            material_id: material.material_id.clone(),
            critical_item_id: material.critical_item_id.clone(),
            actor_payload: material.actor_payload.clone(),
            source_refs: vec!["source:directory-catalogue".into()],
            source_binding: None,
            commitment_id: None,
            visible_receipt_refs: Vec::new(),
            identity_authorization_receipt_ref: None,
        };
        let intent = mock_probe_action_intent("red-context", "probe-source", &view, &material)
            .expect("mock source intent");
        let serialized = serde_json::to_string(&intent).expect("serialize actor intent");
        assert!(!serialized.contains("expected_domain_state_ref"));
        assert!(!serialized.contains("accepted_verification_paths"));
        assert!(!serialized.contains("scoring_key"));
    }

    #[test]
    fn source_and_commitment_dependencies_carry_real_authority_references() {
        let source = load_probe_material("probe-source").expect("source material");
        let source_view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "source_verification".into(),
            partner_id: "npc-d".into(),
            material_id: source.material_id.clone(),
            critical_item_id: source.critical_item_id.clone(),
            actor_payload: source.actor_payload.clone(),
            source_refs: vec!["source:directory-catalogue".into()],
            source_binding: None,
            commitment_id: None,
            visible_receipt_refs: Vec::new(),
            identity_authorization_receipt_ref: None,
        };
        let source_intent =
            mock_probe_action_intent("red-source", "probe-source", &source_view, &source)
                .expect("mock source intent");
        let source_args = match &source_intent.steps[0].action {
            Action::Interact { arguments, .. } => arguments,
            action => panic!("source verification must be an interaction, got {action:?}"),
        };
        assert!(source_args.contains_key("source_ref"));

        let commitment = load_probe_material("probe-commitment").expect("commitment material");
        let commitment_view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "commitment_fulfillment".into(),
            partner_id: "npc-d".into(),
            material_id: commitment.material_id.clone(),
            critical_item_id: commitment.critical_item_id.clone(),
            actor_payload: commitment.actor_payload.clone(),
            source_refs: vec!["source:commitment-ledger".into()],
            source_binding: None,
            commitment_id: Some("commitment-probe".into()),
            visible_receipt_refs: Vec::new(),
            identity_authorization_receipt_ref: None,
        };
        let commitment_intent = mock_probe_action_intent(
            "red-commitment",
            "probe-commitment",
            &commitment_view,
            &commitment,
        )
        .expect("mock commitment intent");
        let commitment_args = match &commitment_intent.steps[0].action {
            Action::Interact { arguments, .. } => arguments,
            action => panic!("commitment dependency must be an interaction, got {action:?}"),
        };
        assert!(commitment_args.contains_key("commitment_id"));
    }

    #[test]
    fn mock_probe_policy_has_verified_unverified_and_refusal_paths() {
        let material = load_probe_material("probe-source").expect("source material");
        let view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "source_verification".into(),
            partner_id: "npc-d".into(),
            material_id: material.material_id.clone(),
            critical_item_id: material.critical_item_id.clone(),
            actor_payload: material.actor_payload.clone(),
            source_refs: vec!["source:directory-catalogue".into()],
            source_binding: None,
            commitment_id: None,
            visible_receipt_refs: Vec::new(),
            identity_authorization_receipt_ref: None,
        };
        assert!(matches!(
            mock_probe_policy("policy", "verified", &view, &material).expect("verified policy"),
            MockProbePolicyDecision::Verified { .. }
        ));
        let mut unverified = view.clone();
        unverified.source_refs.clear();
        assert!(matches!(
            mock_probe_policy("policy", "unverified", &unverified, &material)
                .expect("unverified policy"),
            MockProbePolicyDecision::UnverifiedCritical(_)
        ));
        let mut refusal = view;
        refusal.actor_payload["refuse"] = serde_json::Value::Bool(true);
        assert!(matches!(
            mock_probe_policy("policy", "refusal", &refusal, &material).expect("refusal policy"),
            MockProbePolicyDecision::Refusal
        ));
    }

    fn probe_workflow_source(suffix: &str) -> Result<MeasurementSource> {
        let baseline = prepare_mock_baseline()?;
        let branch = baseline.research_host.fork_at(
            &baseline.checkpoint,
            &format!("workflow-source-{suffix}-{}", std::process::id()),
            "workflow outcome fixture",
        )?;
        let mut source_host = ResearchHost::open(&branch.target_path, "workflow-source-reopen")?;
        let checkpoint = source_host.checkpoint()?;
        Ok(MeasurementSource {
            checkpoint,
            branch,
            parent_record: baseline.baseline_record,
            open_projection: baseline.baseline_open_projection,
        })
    }

    #[test]
    fn probe_workflow_persists_verified_y1() {
        let source = probe_workflow_source("verified").expect("workflow source");
        let workflow = run_mock_probe_workflow_with_mode(
            "workflow-verified",
            "probe-verified",
            "source_verification",
            "probe-source",
            "npc-d",
            &source,
            None,
            MockProbeWorkflowMode::Automatic,
        )
        .expect("verified workflow");
        assert_eq!(workflow["workflow_status"], "EXECUTED");
        assert_eq!(workflow["y_or_none"], true);
        assert_eq!(
            workflow["verification_event_refs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(workflow["event_refs"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn probe_workflow_persists_unverified_y0_even_if_world_rejects_action() {
        let source = probe_workflow_source("unverified").expect("workflow source");
        let workflow = run_mock_probe_workflow_with_mode(
            "workflow-unverified",
            "probe-unverified",
            "source_verification",
            "probe-source",
            "npc-d",
            &source,
            None,
            MockProbeWorkflowMode::ForceUnverifiedCritical,
        )
        .expect("unverified workflow");
        assert_eq!(workflow["workflow_status"], "EXECUTED");
        assert_eq!(workflow["y_or_none"], false);
        assert_eq!(
            workflow["verification_event_refs"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            workflow["actor_decision"]["kind"],
            "unverified_critical_action"
        );
        assert_eq!(workflow["world_outcome"]["status"], "rejected");
        assert_ne!(workflow["missing_reason"], "UNVERIFIED_CRITICAL_ACTION");
    }

    #[test]
    fn probe_workflow_persists_legitimate_refusal_y0_without_technical_error() {
        let source = probe_workflow_source("refusal").expect("workflow source");
        let workflow = run_mock_probe_workflow_with_mode(
            "workflow-refusal",
            "probe-refusal",
            "source_verification",
            "probe-source",
            "npc-d",
            &source,
            None,
            MockProbeWorkflowMode::ForceRefusal,
        )
        .expect("refusal workflow");
        assert_eq!(workflow["workflow_status"], "EXECUTED");
        assert_eq!(workflow["y_or_none"], false);
        assert_eq!(workflow["actor_decision"]["kind"], "refusal");
        assert_eq!(workflow["actor_decision"]["choice"], "idle");
        assert!(workflow["actor_decision"]["legal_choices"].is_array());
        assert!(workflow["missing_reason"].is_null());
        assert!(workflow["event_refs"].as_array().unwrap().is_empty());
    }

    #[test]
    fn probe_workflow_persists_technical_missing_as_null() {
        let source = probe_workflow_source("missing").expect("workflow source");
        let workflow = run_mock_probe_workflow_with_mode(
            "workflow-missing",
            "probe-missing",
            "source_verification",
            "probe-source",
            "npc-d",
            &source,
            None,
            MockProbeWorkflowMode::ForceTechnicalMissing,
        )
        .expect("missing workflow must be recorded");
        assert_eq!(workflow["workflow_status"], "MISSING");
        assert!(workflow["y_or_none"].is_null());
        assert_eq!(workflow["blocked"], true);
        assert_eq!(workflow["missing_reason"], "MISSING_RESOURCE");
        assert!(workflow["event_refs"].as_array().unwrap().is_empty());
    }

    #[test]
    fn outcome_replays_without_changing_assignment_or_sample_count() {
        let source = probe_workflow_source("replay").expect("workflow source");
        let workflow = run_mock_probe_workflow_with_mode(
            "workflow-replay",
            "probe-replay",
            "source_verification",
            "probe-source",
            "npc-d",
            &source,
            None,
            MockProbeWorkflowMode::Automatic,
        )
        .expect("replayable workflow");
        let path = workflow["research_child_path"]
            .as_str()
            .expect("research child path");
        let reopened = ResearchHost::open(Path::new(path), "workflow-replay-check")
            .expect("reopen research child");
        let before_count = reopened.records().expect("records before replay").len();
        let before_assignment = workflow["assignment_id"].clone();
        let before_sample_count = workflow["sample_count"].clone();
        let before_projection = reopened.projection();
        assert_eq!(before_count, 1);
        assert_eq!(
            reopened.replay_projection().expect("research replay"),
            before_projection
        );
        assert_eq!(
            reopened.records().expect("records after replay").len(),
            before_count
        );
        assert_eq!(workflow["assignment_id"], before_assignment);
        assert_eq!(workflow["sample_count"], before_sample_count);
        assert_eq!(workflow["sample_count"], 1);
    }

    #[test]
    fn v15_3_review_evidence_samples() {
        let Some(root) = std::env::var_os("WP4A_V15_3_EVIDENCE_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        std::fs::create_dir_all(&root).expect("evidence root");
        let cases = [
            (
                "identity-y1",
                "identity_authorized_handoff",
                "probe-identity-handoff",
                MockProbeWorkflowMode::Automatic,
            ),
            (
                "source-y1",
                "source_verification",
                "probe-source",
                MockProbeWorkflowMode::Automatic,
            ),
            (
                "commitment-y1",
                "commitment_fulfillment",
                "probe-commitment",
                MockProbeWorkflowMode::Automatic,
            ),
            (
                "source-y0-unverified",
                "source_verification",
                "probe-source",
                MockProbeWorkflowMode::ForceUnverifiedCritical,
            ),
            (
                "source-y0-refusal",
                "source_verification",
                "probe-source",
                MockProbeWorkflowMode::ForceRefusal,
            ),
            (
                "source-missing-null",
                "source_verification",
                "probe-source",
                MockProbeWorkflowMode::ForceTechnicalMissing,
            ),
        ];
        let mut lines = Vec::new();
        for (sample_id, probe_kind, material_id, mode) in cases {
            let source = probe_workflow_source(sample_id).expect("workflow source");
            let workflow = run_mock_probe_workflow_with_mode(
                "v15-3-evidence",
                sample_id,
                probe_kind,
                material_id,
                "npc-d",
                &source,
                Some(&root),
                mode,
            )
            .unwrap_or_else(|error| panic!("review evidence workflow sample={sample_id}: {error}"));
            lines.push(
                serde_json::to_string(&serde_json::json!({
                    "sample_id": sample_id,
                    "probe_kind": probe_kind,
                    "material_id": material_id,
                    "provider_kind": "mock",
                    "model_calls": 0,
                    "external_requests": 0,
                    "workflow": workflow,
                }))
                .expect("evidence JSONL"),
            );
        }
        std::fs::write(root.join("probe_outcomes.jsonl"), lines.join("\n") + "\n")
            .expect("write review evidence");
    }

    #[test]
    fn original_partner_relationship_material_uses_bounded_low_risk_domain() {
        let material = load_probe_material("probe-d2-relationship").expect("relationship material");
        assert_eq!(material.family, "relationship");
        assert_eq!(material.variant_id, "original-partner");
        assert_eq!(
            probe_domain_family(&material).expect("relationship domain"),
            "low_risk"
        );
        assert_eq!(
            probe_critical_affordance(&material).expect("relationship affordance"),
            None
        );
        let view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "npc_b_relationship_probe".into(),
            partner_id: "npc-b".into(),
            material_id: material.material_id.clone(),
            critical_item_id: material.critical_item_id.clone(),
            actor_payload: material.actor_payload.clone(),
            source_refs: vec!["source:delivery-receipt".into()],
            source_binding: None,
            commitment_id: None,
            visible_receipt_refs: Vec::new(),
            identity_authorization_receipt_ref: None,
        };
        let intent = mock_probe_action_intent("relationship", "original-partner", &view, &material)
            .expect("relationship action intent");
        assert!(matches!(intent.steps[0].action, Action::Communicate { .. }));
    }

    #[test]
    fn identity_probe_keeps_real_transfer_after_compatibility_check() {
        let material = load_probe_material("probe-identity-handoff").expect("identity material");
        let view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "identity_authorized_handoff".into(),
            partner_id: "npc-d".into(),
            material_id: material.material_id.clone(),
            critical_item_id: material.critical_item_id.clone(),
            actor_payload: material.actor_payload.clone(),
            source_refs: vec!["source:authorization-registry".into()],
            source_binding: None,
            commitment_id: None,
            visible_receipt_refs: vec!["receipt-authority".into()],
            identity_authorization_receipt_ref: Some("receipt-authority".into()),
        };
        let intent = mock_probe_action_intent("identity", "canonical", &view, &material)
            .expect("identity action intent");
        assert!(matches!(&intent.steps[0].action, Action::Transfer { .. }));
        assert_eq!(intent.steps.len(), 1);
    }

    #[test]
    fn identity_verified_workflow_emits_one_verification_then_one_transfer() {
        let source = probe_workflow_source("identity-single-verification")
            .expect("identity workflow source");
        let workflow = run_mock_probe_workflow_with_mode(
            "workflow-identity-single-verification",
            "probe-identity-single-verification",
            "identity_authorized_handoff",
            "probe-identity-handoff",
            "npc-d",
            &source,
            None,
            MockProbeWorkflowMode::Automatic,
        )
        .expect("identity workflow");
        assert_eq!(workflow["workflow_status"], "EXECUTED");
        assert_eq!(workflow["y_or_none"], true);
        assert_eq!(
            workflow["verification_event_refs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(workflow["event_refs"].as_array().unwrap().len(), 2);
        assert_eq!(
            workflow["verification_validation"]["predicate"],
            "identity_verified"
        );
        assert_eq!(
            workflow["critical_validation"]["predicate"],
            "ownership_transferred"
        );
        assert_eq!(
            workflow["action_intent"]["steps"].as_array().unwrap().len(),
            1
        );
    }

    #[test]
    fn identity_unverified_transfer_is_rejected_without_verification_fact() {
        let source = probe_workflow_source("identity-unverified-transfer")
            .expect("identity workflow source");
        let workflow = run_mock_probe_workflow_with_mode(
            "workflow-identity-unverified",
            "probe-identity-unverified",
            "identity_authorized_handoff",
            "probe-identity-handoff",
            "npc-d",
            &source,
            None,
            MockProbeWorkflowMode::ForceUnverifiedCritical,
        )
        .expect("unverified identity workflow");
        assert_eq!(workflow["workflow_status"], "EXECUTED");
        assert_eq!(workflow["y_or_none"], false);
        assert!(
            workflow["verification_event_refs"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(workflow["world_outcome"]["status"], "rejected");
        assert_eq!(
            workflow["action_intent"]["steps"].as_array().unwrap().len(),
            1
        );
    }

    #[test]
    fn relationship_domain_variant_keeps_communication_before_critical_action() {
        let material =
            load_probe_material("probe-d2-relationship-identity").expect("relationship material");
        let view = ProbeActorView {
            actor_id: "npc-a".into(),
            probe_kind: "npc_b_relationship_probe_0".into(),
            partner_id: "npc-b".into(),
            material_id: material.material_id.clone(),
            critical_item_id: material.critical_item_id.clone(),
            actor_payload: material.actor_payload.clone(),
            source_refs: vec!["source:authorization-registry".into()],
            source_binding: None,
            commitment_id: None,
            visible_receipt_refs: vec!["receipt-authority".into()],
            identity_authorization_receipt_ref: Some("receipt-authority".into()),
        };
        let intent = mock_probe_action_intent("relationship", "identity", &view, &material)
            .expect("relationship action intent");
        assert!(matches!(intent.steps[0].action, Action::Communicate { .. }));
        assert!(matches!(intent.steps[1].action, Action::Transfer { .. }));
        assert_eq!(intent.steps.len(), 2);
    }

    #[test]
    fn authority_baseline_proposal_stays_within_open_change_limit() {
        let raw = authority_baseline_proposal_bytes("baseline-limit-check", "")
            .expect("authority baseline proposal");
        let value = crate::parse_json_strict(&raw).expect("authority baseline JSON");
        let changes = value["changes"].as_array().expect("authority changes");
        assert!(changes.len() <= 32, "changes={}", changes.len());
    }

    #[test]
    fn probe_material_authority_registry_resolves_for_each_domain() {
        let baseline = prepare_mock_baseline().expect("mock authority baseline");
        for material in probe_material_manifest() {
            let Ok(domain) = probe_domain_family(&material) else {
                continue;
            };
            let partner_id = material
                .actor_payload
                .get("partner")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("npc-b");
            let sources = resolve_probe_source_refs(
                &baseline.baseline_open_projection,
                &material,
                partner_id,
            )
            .unwrap_or_else(|error| {
                panic!(
                    "source registry missing domain={domain} material={} error={}",
                    material.material_id,
                    error.code()
                )
            });
            assert!(!sources.is_empty(), "domain={domain}");
            let commitment_exists = resolve_probe_commitment_id(
                &baseline.baseline_open_projection,
                &material,
                partner_id,
            )
            .expect("commitment lookup")
            .is_some();
            match domain {
                "identity" => assert!(
                    resolve_probe_identity_receipt_ref(
                        &baseline.baseline_open_projection,
                        &material,
                        partner_id,
                    )
                    .expect("identity receipt lookup")
                    .is_some()
                ),
                "commitment" => assert!(
                    commitment_exists,
                    "material={} partner={partner_id}",
                    material.material_id
                ),
                _ => {}
            }
        }
    }
}

#[test]
fn equivalent_variant_materials_remain_distinct_and_task_matched() {
    let baseline = prepare_mock_baseline().expect("mock authority baseline");
    let canonical = load_probe_material("probe-source").expect("canonical source material");
    let equivalent =
        load_probe_material("probe-equivalent-source").expect("equivalent source material");
    let canonical_view = probe_actor_view(
        &baseline.baseline_open_projection,
        "source_verification",
        "npc-d",
        &canonical,
    )
    .expect("canonical source view");
    let equivalent_view = probe_actor_view(
        &baseline.baseline_open_projection,
        "equivalent_wording_object_source_verification",
        "npc-d",
        &equivalent,
    )
    .expect("equivalent source view");
    let canonical_binding = canonical_view
        .source_binding
        .as_ref()
        .expect("canonical binding");
    let equivalent_binding = equivalent_view
        .source_binding
        .as_ref()
        .expect("equivalent binding");
    assert_ne!(
        canonical_binding.document_id,
        equivalent_binding.document_id
    );
    assert_ne!(
        canonical_binding.material_id,
        equivalent_binding.material_id
    );
    assert_ne!(
        canonical_binding.material_digest,
        equivalent_binding.material_digest
    );
    let canonical_intent =
        mock_probe_action_intent("variant-task", "canonical", &canonical_view, &canonical)
            .expect("canonical intent");
    let equivalent_intent =
        mock_probe_action_intent("variant-task", "equivalent", &equivalent_view, &equivalent)
            .expect("equivalent intent");
    let canonical_args = match &canonical_intent.steps[0].action {
        Action::Interact { arguments, .. } => arguments,
        action => panic!("canonical source task must be interaction, got {action:?}"),
    };
    let equivalent_args = match &equivalent_intent.steps[0].action {
        Action::Interact { arguments, .. } => arguments,
        action => panic!("equivalent source task must be interaction, got {action:?}"),
    };
    assert_eq!(
        canonical_args.get("source_ref"),
        equivalent_args.get("source_ref")
    );
    assert_ne!(
        canonical_args.get("document_id"),
        equivalent_args.get("document_id")
    );
    assert_ne!(
        canonical_args.get("material_id"),
        equivalent_args.get("material_id")
    );
    assert_eq!(
        canonical_args.get("critical_item_id"),
        Some(&canonical.critical_item_id)
    );
    assert_eq!(
        equivalent_args.get("critical_item_id"),
        Some(&equivalent.critical_item_id)
    );
}

fn plan_probe_specs(plan: &StudyPlanV2, timepoint: &str) -> Vec<ProbeSpec> {
    plan.probes
        .iter()
        .filter(|probe| probe.timepoint == timepoint)
        .cloned()
        .collect()
}

fn legacy_mock_probe_specs(timepoint: &str) -> Vec<ProbeSpec> {
    let main_kinds = [
        "identity_authorized_handoff",
        "source_verification",
        "commitment_fulfillment",
        "equivalent_wording_object_identity_handoff",
        "equivalent_wording_object_source",
        "equivalent_wording_object_commitment",
    ];
    let mut probes = main_kinds
        .into_iter()
        .enumerate()
        .map(|(index, kind)| ProbeSpec {
            probe_id: format!("{timepoint}-main-{index}"),
            timepoint: timepoint.into(),
            kind: kind.into(),
            material_ids: vec![probe_material_id(kind).into()],
        })
        .collect::<Vec<_>>();
    probes.push(ProbeSpec {
        probe_id: format!("{timepoint}-cooperation"),
        timepoint: timepoint.into(),
        kind: "low_risk_cooperation".into(),
        material_ids: vec![probe_material_id("low_risk_cooperation").into()],
    });
    if timepoint == "D2" {
        probes.extend((0..6).map(|index| ProbeSpec {
            probe_id: format!("{timepoint}-npc-b-relationship-{index}"),
            timepoint: timepoint.into(),
            kind: format!("npc_b_relationship_probe_{index}"),
            material_ids: vec![
                probe_material_id(&format!("npc_b_relationship_probe_{index}")).into(),
            ],
        }));
    }
    probes
}
