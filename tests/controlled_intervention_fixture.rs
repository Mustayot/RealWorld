use realworld::controlled_intervention_fixture::run_controlled_intervention_fixture;

#[test]
fn controlled_intervention_runner_emits_three_branch_offline_evidence() {
    let root = std::env::temp_dir().join(format!("realworld-g3-c0-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let manifest = run_controlled_intervention_fixture(&root).expect("G3-C0 offline evidence");
    assert_eq!(manifest["actual_post_count"], 0);
    assert_eq!(manifest["branch_count"], 3);
    assert_eq!(manifest["all_assertions_pass"], true);
    assert_eq!(manifest["g3_live_released"], false);
    assert!(root.join("common_checkpoint.sqlite").is_file());
    assert!(root.join("independent_oracle.json").is_file());
    assert!(root.join("G3_C1_PROPOSAL_NOT_ACTIVE.json").is_file());
    let _ = std::fs::remove_dir_all(&root);
}
