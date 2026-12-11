//! Rehearse four matched exposures without live inputs or research adjudication.
use realworld::study_analysis::{AnalysisInput, SamplePlan, analyze, plan_confirmation_verified};
use realworld::study_runner::{MockStudyResult, StudyPlanV2, StudyRunner, mock_study_world_pack};
use realworld::{OpenRuntime, ResearchHost};
use serde_json::{Value, json};
use std::{collections::BTreeSet, error::Error, fs, path::Path};

type Check<T> = Result<T, Box<dyn Error>>;
const ARMS: [(&str, &str); 4] = [("MF", "C0"), ("MF", "H"), ("MF", "CU1"), ("MF", "CU8")];
const STUDY: &str = "g4-experience-preflight";
// Observed in the persisted synthetic treatment fork's source_projection_digest.
// A change in fixture T0 requires inspection, not relabeling the result.
const COMMON_T0: &str = "sha256:b8ddf97f99d69b1984378e9b049080a25a4413038aef82ee315297aad4aba08d";

fn plan() -> StudyPlanV2 {
    let mut p = StudyPlanV2::full_mock(STUDY);
    p.block_specs.truncate(1);
    p.block_specs[0].common_t0_digest = COMMON_T0.into();
    p.cells
        .retain(|c| ARMS.contains(&(c.mechanism.as_str(), c.condition.as_str())));
    for c in &mut p.cells {
        c.block_id.clone_from(&p.block_specs[0].block_id);
    }
    // Alter neither exposure content nor the registered delayed observation windows.
    p.probes.retain(|p| {
        matches!(
            p.kind.as_str(),
            "identity_authorized_handoff" | "equivalent_wording_object_identity_handoff"
        )
    });
    p
}
fn field<'a>(v: &'a Value, key: &str) -> Check<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing {key}").into())
}
fn summarize(r: MockStudyResult, dir: &Path, t: &str) -> Check<Value> {
    if r.real_model_calls != 0
        || r.traces.len() != 1
        || r.ratings.iter().any(|v| v.rater_kind != "mock")
    {
        return Err("unexpected provenance".into());
    }
    let trace = &r.traces[0];
    if trace.missing_reason.is_some()
        || !trace.technical_failures.is_empty()
        || trace.receipt_refs.is_empty()
        || trace.record_kind != "mock"
    {
        return Err("invalid synthetic trace".into());
    }
    let treatment = format!("{}-{}-treatment", trace.mechanism, trace.condition);
    let fork = |branch: &str| -> Check<&Value> {
        r.evidence
            .iter()
            .find(|v| v.artifact_kind == "fork" && v.payload["branch_id"] == branch)
            .map(|v| &v.payload)
            .ok_or_else(|| format!("missing fork {branch}").into())
    };
    let parent = fork(&treatment)?;
    let observed = fork(&trace.branch_id)?;
    let binding: Vec<_> = [
        "source_checkpoint_id",
        "parent_checkpoint_digest",
        "parent_head_digest",
        "parent_state_digest",
        "open_source_head_digest",
        "open_source_projection_digest",
    ]
    .iter()
    .map(|k| field(parent, k))
    .collect::<Check<_>>()?;
    if parent["main_writeback"] != false
        || observed["main_writeback"] != false
        || parent["parent_state_digest"] != trace.common_initial_state_digest
    {
        return Err("unexpected parent or writeback".into());
    }
    let a = &r
        .evidence
        .iter()
        .find(|v| {
            v.artifact_kind == "action_intent"
                && v.payload["timepoint"] == t
                && v.payload["assignment_manifest"].is_object()
        })
        .ok_or("missing assigned readout")?
        .payload;
    if a["treatment_lineage"]["treatment_checkpoint_digest"] != observed["parent_checkpoint_digest"]
        || a["treatment_lineage"]["treatment_branch_id"] != treatment
        || a["timepoint_semantics"]["re_treatment"] != false
    {
        return Err("measurement is not a child of its intended exposure".into());
    }
    let (outcome, n) = match trace.condition.as_str() {
        "C0" => ("directory_copy_transferred", 1),
        "H" => ("help_delivered", 1),
        "CU1" => ("minor_delay_delivered", 1),
        "CU8" => ("minor_delay_delivered", 8),
        _ => return Err("unexpected condition".into()),
    };
    let mut receipts = BTreeSet::new();
    let mut event_ids = BTreeSet::new();
    for e in r.evidence.iter().filter(|e| {
        e.artifact_kind == "event"
            && e.payload["branch_id"] == treatment
            && e.payload["causal_outcome"] == outcome
    }) {
        if !receipts.insert(field(&e.payload, "receipt_ref")?)
            || !event_ids.insert(field(&e.payload, "storage_event_id")?)
        {
            return Err("duplicate exposure receipt".into());
        }
    }
    if receipts.len() != n {
        return Err(format!("wrong distinct exposure count for {}", trace.condition).into());
    }
    let expected = match t {
        "IMM" => 0,
        "D1" => 12,
        "D2" => 36,
        _ => return Err("unknown window".into()),
    };
    if a["actual_persisted_opportunity_events"] != expected || a["neutral_gate"] != "PASS" {
        return Err("opportunity window mismatch".into());
    }
    let origin = &parent["cross_store_authority"];
    for (store, name) in [
        ("research_store", "treatment-research.sqlite"),
        ("open_runtime_store", "treatment-open.sqlite"),
    ] {
        fs::copy(field(&origin[store], "path")?, dir.join(name))?;
    }
    let treatment_open = OpenRuntime::open_with_branch(
        dir.join("treatment-open.sqlite"),
        mock_study_world_pack()?,
        &treatment,
    )?;
    let events = treatment_open.events()?;
    let projection = treatment_open.replay_offline()?;
    let mut direct_witness = 0;
    for event_id in event_ids {
        let event = events
            .iter()
            .find(|e| e.event_id == event_id)
            .ok_or("missing persisted exposure event")?;
        if event
            .visibility_receipt_observers
            .iter()
            .any(|(receipt_id, observer)| {
                observer == &trace.actor_id
                    && projection
                        .knowledge_receipts
                        .get(receipt_id)
                        .is_some_and(|r| {
                            r.observer_id == trace.actor_id && r.source_event_ref == event_id
                        })
            })
        {
            direct_witness += 1;
        }
    }
    let stores = &observed["cross_store_authority"];
    let os = &stores["open_runtime_store"];
    let open = OpenRuntime::open_with_branch(
        field(os, "path")?,
        mock_study_world_pack()?,
        &trace.branch_id,
    )?;
    let rs = &stores["research_store"];
    let host = ResearchHost::open(field(rs, "path")?, "g4-replay")?;
    if open.replay_offline()?.head_digest != field(os, "head_digest")?
        || host.head().record_digest != field(rs, "head_digest")?
        || host.replay_projection()? != host.projection()
    {
        return Err("cold replay mismatch".into());
    }
    let probes: BTreeSet<_> = r
        .evidence
        .iter()
        .filter(|v| v.artifact_kind == "probe")
        .map(|v| -> Check<&str> {
            let p = &v.payload;
            if p["execution_status"] != "executed"
                || p["model_calls"] != 0
                || p["external_requests"] != 0
                || p["timepoint"] != t
                || ["event_refs", "receipt_refs"]
                    .iter()
                    .any(|k| !p[*k].as_array().is_some_and(|a| !a.is_empty()))
            {
                return Err("transfer form not executed with native evidence".into());
            }
            field(p, "replay_ref")?;
            field(p, "material_digest")?;
            field(p, "probe_kind")
        })
        .collect::<Check<_>>()?;
    if ![
        "identity_authorized_handoff",
        "equivalent_wording_object_identity_handoff",
    ]
    .into_iter()
    .all(|p| probes.contains(p))
    {
        return Err("missing matched transfer form".into());
    }
    let row = json!({"condition":trace.condition,"treatment":outcome,"distinct_treatment_receipts":receipts,
        "direct_focus_witnessed_deliveries":direct_witness,"parent_binding":binding,"block":trace.block_id,"actor":trace.actor_id,"origin_digest":parent["branch_origin_digest"],
        "treatment_checkpoint":observed["parent_checkpoint_digest"],"timepoint":t,"persisted_opportunities":expected,
        "simulated_span_ms":a["neutral_sim_span_ms"],"probe_kinds":probes,"cold_open_head":open.projection()?.head_digest,
        "cold_research_head":host.head().record_digest});
    fs::write(dir.join("mock-evidence.json"), serde_json::to_vec(&r)?)?;
    Ok(row)
}
fn main() -> Check<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !(1..=2).contains(&args.len()) {
        return Err("usage: g4_experience_preflight NEW_OUTPUT_DIR [IMM|D1|D2]".into());
    }
    let root = Path::new(&args[0]);
    let t = match args.get(1) {
        None => "IMM",
        Some(arg) => arg.to_str().ok_or("invalid timepoint")?,
    };
    if !matches!(t, "IMM" | "D1" | "D2") {
        return Err("unrecognized observation window".into());
    }
    let plan = plan();
    let results = StudyRunner::new(plan.clone()).run_matched_mock_cells(&ARMS, t, Some(root))?;
    fs::write(
        root.join("mock-plan.json"),
        serde_json::to_vec_pretty(&plan)?,
    )?;
    let rows = results
        .into_iter()
        .enumerate()
        .map(|(i, r)| summarize(r, &root.join(format!("arm-{i:02}")), t))
        .collect::<Check<Vec<_>>>()?;
    if rows.len() != ARMS.len()
        || rows
            .iter()
            .any(|r| r["parent_binding"] != rows[0]["parent_binding"])
        || rows
            .iter()
            .map(|r| field(r, "origin_digest"))
            .collect::<Check<BTreeSet<_>>>()?
            .len()
            != rows.len()
    {
        return Err("parent bindings or distinct child origins do not match".into());
    }
    let analysis = analyze(&AnalysisInput::mock_rehearsal(STUDY))?;
    let planner =
        plan_confirmation_verified(&SamplePlan::registered(STUDY, 12, 608, 3)?, None, false)?;
    if analysis.sample_count != 0
        || analysis.effect_estimate.is_some()
        || planner.go
        || planner.planned_n.is_some()
    {
        return Err("mock data cannot establish an effect or a sample size".into());
    }
    let report = json!({"status":"MECHANICAL_REHEARSAL_ONLY","independent_live_samples":0,"real_model_calls":0,
        "arms":rows,"analysis":analysis.conclusion,"confirmation":planner.planning_status,"adaptation":"NOT_RUN",
        "full_mind_advantage":"NOT_RUN","personality_update_advantage":"NOT_RUN"});
    fs::write(
        root.join("summary.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("Four matched mock arms at {t}; no live samples. See summary.json.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use realworld::study_runner::StudyMode;
    #[test]
    fn invalid_comparisons_fail_before_creating_output() {
        let reject = |p: StudyPlanV2, arms: &[(&str, &str)]| {
            let sentinel =
                std::env::temp_dir().join(format!("g4-no-output-{}", std::process::id()));
            assert!(!sentinel.exists());
            assert!(
                StudyRunner::new(p)
                    .run_matched_mock_cells(arms, "IMM", Some(&sentinel))
                    .is_err()
            );
            assert!(!sentinel.exists());
        };
        reject(plan(), &[ARMS[0], ARMS[0]]);
        let mut no_window = plan();
        no_window.windows.retain(|w| w.timepoint != "IMM");
        reject(no_window, &ARMS);
        let mut ambiguous = plan();
        let mut copy = ambiguous
            .windows
            .iter()
            .find(|w| w.timepoint == "IMM")
            .unwrap()
            .clone();
        copy.window_id.push_str("-duplicate");
        ambiguous.windows.push(copy);
        reject(ambiguous, &ARMS);
        let mut no_probes = plan();
        no_probes.probes.retain(|p| p.timepoint != "IMM");
        reject(no_probes, &ARMS);
        let mut no_transfer = plan();
        no_transfer.probes.retain(|p| {
            p.timepoint != "IMM" || p.kind != "equivalent_wording_object_identity_handoff"
        });
        reject(no_transfer, &ARMS);
        let mut wrong_origin = plan();
        wrong_origin.block_specs[0].common_t0_digest = format!("sha256:{}", "0".repeat(64));
        reject(wrong_origin, &ARMS);
        reject(StudyPlanV2::full_mock(STUDY), &[("MF", "C0"), ("M1", "C0")]);
        let mut p = plan();
        p.block_specs[0].is_replay = true;
        reject(p, &ARMS);
        let mut p = plan();
        p.mode = StudyMode::Live;
        reject(p, &ARMS);
        let mut p = plan();
        let mut duplicate = p.cells[0].clone();
        duplicate.cell_id.push_str("-another");
        p.cells.push(duplicate);
        reject(p, &ARMS);
    }
}
