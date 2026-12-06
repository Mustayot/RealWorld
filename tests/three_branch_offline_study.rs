use realworld::three_branch_study::run_three_branch_offline_study;

#[test]
fn g3_c1_offline_gate_emits_matched_three_branch_evidence() {
    let root = std::env::temp_dir().join(format!(
        "realworld-g3-c1-offline-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let manifest = run_three_branch_offline_study(&root).expect("G3-C1 offline evidence");
    assert_eq!(manifest["actual_post_count"], 0);
    assert_eq!(manifest["branch_count"], 3);
    assert_eq!(manifest["decision_windows_per_branch"], 2);
    assert_eq!(manifest["all_assertions_pass"], true);
    assert_eq!(manifest["negative_read_measurement"], true);
    assert_eq!(manifest["stale_plan_lifecycle_measured"], true);
    assert_eq!(manifest["denied_access_probes"], true);
    for branch in ["help", "block", "control"] {
        let summary = manifest["branches"]
            .as_array()
            .expect("branches")
            .iter()
            .find(|value| value["branch"] == branch)
            .expect("branch summary");
        assert_eq!(summary["actual"]["model_task_uses_shared_body"], true);
        assert_eq!(summary["actual"]["denied_access_probe"]["pass"], true);
        if branch == "block" {
            assert_eq!(
                summary["actual"]["stale_plan"]["created_before_intervention"],
                true
            );
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
