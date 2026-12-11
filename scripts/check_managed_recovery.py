"""Check the actual fault JUnit, not just a nonempty nextest selection."""

import argparse
from pathlib import Path

from compare_regression_runners import expected_outcomes, junit_outcomes, nextest_inventory, require_equal


ADMISSION = "managed_verified_activation_admission"
PUBLICATION = "managed_target_activation_publication"
INTEGRATION = {
    "managed_runtime_authority", "managed_seal_pause", ADMISSION, PUBLICATION,
}
# Removing a gate or renaming a case must not silently remove this acceptance
# criterion. All other registered cases in the four complete targets still run.
REQUIRED = {
    "managed_runtime_authority": (
        "authority_registry_sqlite_hot_journal_recovers",
        "managed_same_key_processes_progress_and_serialize",
        "managed_transition_waits_for_real_world_transaction",
        "managed_open_contender_waits_for_live_writer_fence",
        "managed_pre_world_begin_failure_releases_fence_without_mutation",
        "managed_crash_before_commit_recovers_managed_world_after_sqlite_rollback",
        "managed_crash_after_commit_preserves_one_idempotent_effect",
    ),
    "managed_seal_pause": (
        "c1_02_transition_waits_behind_ordinary_commit",
        "c1_08_crash_after_sealing_before_world_begin_recovers_once",
        "c1_09_crash_during_world_transaction_has_real_hot_journal",
        "c1_10_crash_after_world_commit_is_idempotent",
    ),
    ADMISSION: (
        "a01_valid_verified_stage_to_one_pending",
        "a04_before_pair_lock_toctou_material_change_is_rejected",
        "a10_pair_lock_blocks_compliant_source_transition",
        "r04_read_only_select_and_static_reserved_call_path_witness",
        "r05_reversed_pair_lock_blocks_compliant_source_transition",
        "a15_after_insert_real_kill_rolls_back_pending",
        "a16_after_commit_real_kill_leaves_one_pending_and_retry_denies",
        "a17_pre_lock_real_kill_leaves_no_pending_and_retry_allowed",
        "a18_locked_real_kill_leaves_no_pending_and_releases_locks",
        "hot_registry_rollback_uses_the_actual_retry_without_a_preliminary_open",
    ),
    PUBLICATION: (
        "p01_root_without_external_registry_publishes_paused_managed_world",
        "p06_same_operation_retry_returns_same_published_artifact_without_repromotion",
        "fault_matrix::c01_same_id_two_publish_children_have_one_final_and_one_revision",
        "fault_matrix::c02_different_id_cannot_claim_second_final",
        "fault_matrix::c03_reverse_key_construction_has_one_ordered_winner_without_deadlock",
        "fault_matrix::c06_legal_source_read_competition_never_unseals_source",
        "fault_matrix::k01_before_pair_locks_kill_recovers_in_a_new_child",
        "fault_matrix::k08_new_process_opens_active_paused_final_without_receipt_response",
        "fault_matrix::n10_orphan_attempt_sidecars_do_not_poison_a_fresh_retry",
        "fault_matrix::n11_final_probe_tamper_keeps_registry_staged_and_rejects_recovery",
        "fault_matrix::n12_final_material_tamper_classes_are_rejected_without_promotion",
        "fault_matrix::p03_real_process_kill_fault_matrix_recovers_each_required_window",
        "fault_matrix::p04_published_before_final_registry_denies_managed_and_legacy_open",
    ),
}
LOCK_CASES = {
    "competing_writer",
    "reserved_digest_matches_path_digest_and_preserves_the_os_lock",
    "reserved_reads_reject_reversed_and_other_root_pairs",
    "reserved_digest_rejects_unavailable_sidecars_without_releasing_the_lock",
    "retained_cold_journal_hashes_the_bound_bytes_without_releasing_either_lock",
    "preexisting_unrecognized_cold_header_is_not_a_recovery_witness",
    "damaged_cold_journal_record_does_not_qualify_for_recovery",
}


def verify(listing, report, platform):
    inventory, ids = nextest_inventory(listing)
    lib = ("lib", "realworld")
    if set(inventory) != {lib} | {("test", name) for name in INTEGRATION}:
        raise RuntimeError("missing or unexpected fault target")
    module = f"bundle_import::{platform}_reserved_lock_regressions::"
    inventory[lib] = {name: flag for name, flag in inventory[lib].items() if name.startswith(module)}
    expected = expected_outcomes(inventory)
    anchors = [(("test", target), name) for target, names in REQUIRED.items() for name in names]
    lock_cases = LOCK_CASES | ({"reserved_digest_rejects_a_same_size_replacement"} if platform == "unix" else set())
    anchors.extend((lib, module + name) for name in lock_cases)
    for key, name in anchors:
        if expected.get((key, name)) != "ok":
            raise RuntimeError(f"required fault case missing or ignored: {key}::{name}")
    for name in INTEGRATION:
        if not any(not ignored for ignored in inventory[("test", name)].values()):
            raise RuntimeError(f"empty recovery suite: {name}")
    observed = junit_outcomes(report, ids)
    require_equal(expected, observed, "managed recovery execution")
    print(f"Verified {len(expected)} binary-qualified recovery results ({len(anchors)} required cases)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("listing", type=Path)
    parser.add_argument("junit", type=Path)
    parser.add_argument("platform", choices=("windows", "unix"))
    args = parser.parse_args()
    verify(args.listing.read_text(encoding="utf-8"), args.junit, args.platform)
