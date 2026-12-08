//! Persisted study plan and manifest contracts.

use crate::research_domain::ResearchRole;
use crate::study_materials::probe_material_id;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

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

pub(super) fn is_digest(value: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use crate::study_runner::{MockTreatmentMode, StudyManifestV2, StudyPlanV2};
    use crate::{ResearchRole, canonical_json};
    use serde::Serialize;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    const STUDY_ID: &str = "study-plan-contract";

    fn manifest(plan: StudyPlanV2) -> StudyManifestV2 {
        StudyManifestV2 {
            plan,
            allowed_roles: vec![ResearchRole::ActorIntent],
            material_digests: vec![format!("sha256:{}", "a".repeat(64))],
            review_attestation_refs: vec!["review-reference".into()],
        }
    }

    // SHA-256 of the wire bytes from the pre-extraction contract on 37b66bb.
    #[test]
    fn mock_plan_and_manifest_wire_contract() {
        for (plan, expected) in [
            (
                StudyPlanV2::minimal_mock(STUDY_ID),
                [
                    "39ab83748b2f021fe7db5cfa7103becb27aeb69e7b9eb5a5bdb591355055e8dd",
                    "294d9e0af0d11b6bcd266a1c72e26be9b0f3b7b7df422c22759ebb7eac4f4a61",
                    "9451757040b17e16ac9e3b4fc779e8867b09d3d212c41640f156fa4b393666ba",
                    "470df988287407c994f94ca911875c389b9fbddd0a5b63eee5439c8c743c6a42",
                ],
            ),
            (
                StudyPlanV2::full_mock(STUDY_ID),
                [
                    "8252408362bcdf75f092c219180eaa506ffaab60d40ba33abfba0e2d4069b94f",
                    "ef593ad891a4f2b209ca2bff97c0da6ba96d32d17c2a8f8c6d1b317407f61db4",
                    "5450b088703b42e2f7f8a11b4e66c4b2696a92399c488339e169f4ef81331512",
                    "c0b0d8bca965dc440346504709d1ad83bbe21d2a19de427e90e3e81b8deac4d6",
                ],
            ),
        ] {
            let [
                plan_serde,
                plan_canonical,
                manifest_serde,
                manifest_canonical,
            ] = expected;
            let manifest = manifest(plan.clone());
            for bytes in assert_wire_bytes(&plan, plan_serde, plan_canonical) {
                assert_eq!(StudyPlanV2::parse(&bytes).unwrap(), plan);
            }
            for bytes in assert_wire_bytes(&manifest, manifest_serde, manifest_canonical) {
                assert_eq!(StudyManifestV2::parse(&bytes).unwrap(), manifest);
            }
        }
    }

    fn assert_wire_bytes(value: &impl Serialize, serde: &str, canonical: &str) -> [Vec<u8>; 2] {
        let serde_bytes = serde_json::to_vec(value).unwrap();
        let canonical_bytes = canonical_json(&serde_json::to_value(value).unwrap()).unwrap();
        for (bytes, expected) in [(&serde_bytes, serde), (&canonical_bytes, canonical)] {
            assert_eq!(
                format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
                expected,
            );
        }
        [serde_bytes, canonical_bytes]
    }

    #[test]
    fn plan_preserves_defaults_and_strict_rejections() {
        let minimal = StudyPlanV2::minimal_mock(STUDY_ID);
        let mut defaulted = serde_json::to_value(&minimal).unwrap();
        defaulted
            .as_object_mut()
            .unwrap()
            .remove("mock_treatment_mode");
        let bytes = canonical_json(&defaulted).unwrap();
        let parsed = StudyPlanV2::parse(&bytes).unwrap();
        assert_eq!(parsed.mock_treatment_mode, MockTreatmentMode::LegacyMinimal);
        assert_eq!(parsed, minimal);

        let original = serde_json::to_value(&minimal).unwrap();
        for (object, field) in [
            ("", "prerequisite_registry"),
            ("/windows/0", "max_eligible_opportunities"),
            ("/windows/0", "opportunity_schedule_seed"),
        ] {
            let mut value = original.clone();
            value
                .pointer_mut(object)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(field);
            let bytes = canonical_json(&value).unwrap();
            assert_eq!(
                StudyPlanV2::parse(&bytes).unwrap_err().code(),
                "INVALID_SCHEMA",
                "{field}"
            );
        }

        for (bytes, expected) in [
            (&b"{"[..], "INVALID_JSON"),
            (&br#"{"study_id":"a","study_id":"b"}"#[..], "DUPLICATE_KEY"),
        ] {
            assert_eq!(StudyPlanV2::parse(bytes).unwrap_err().code(), expected);
            assert_eq!(StudyManifestV2::parse(bytes).unwrap_err().code(), expected);
        }

        for (path, invalid) in [
            ("/schema_digest", json!("sha256:invalid")),
            (
                "/material_partition/calibration/0",
                json!("mock-exploration"),
            ),
            ("/prerequisite_registry/0/ref_id", json!("unbound")),
            (
                "/prerequisite_registry/0/content_digest",
                json!(format!("sha256:{}", "8".repeat(64))),
            ),
            (
                "/prerequisite_registry/0/created_at",
                json!("2026-02-29T00:00:00Z"),
            ),
            ("/analysis_plan/alpha", json!("0.050")),
        ] {
            let mut value = serde_json::to_value(&minimal).unwrap();
            *value.pointer_mut(path).unwrap() = invalid;
            let plan: StudyPlanV2 = serde_json::from_value(value).unwrap();
            assert_eq!(
                plan.validate().unwrap_err().code(),
                "INVALID_SCHEMA",
                "{path}"
            );
            assert_eq!(
                StudyPlanV2::parse(&canonical_json(&serde_json::to_value(&plan).unwrap()).unwrap())
                    .unwrap_err()
                    .code(),
                "INVALID_SCHEMA",
                "{path}"
            );
        }
    }

    #[test]
    fn manifest_rejects_invalid_materials_and_unbound_plan() {
        let manifest = manifest(StudyPlanV2::minimal_mock(STUDY_ID));
        for (path, invalid) in [
            ("/material_digests/0", json!("sha256:invalid")),
            (
                "/material_digests",
                json!([&manifest.material_digests[0], &manifest.material_digests[0]]),
            ),
            ("/prerequisite_registry/0/ref_id", json!("unbound")),
        ] {
            let mut value = serde_json::to_value(&manifest).unwrap();
            *value.pointer_mut(path).unwrap() = invalid;
            let bytes = canonical_json(&value).unwrap();
            let invalid: StudyManifestV2 = serde_json::from_value(value).unwrap();
            assert_eq!(
                invalid.validate().unwrap_err().code(),
                "INVALID_SCHEMA",
                "{path}"
            );
            assert_eq!(
                StudyManifestV2::parse(&bytes).unwrap_err().code(),
                "INVALID_SCHEMA",
                "{path}"
            );
        }
    }
}
