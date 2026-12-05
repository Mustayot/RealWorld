# Semantic naming migration

This record describes the active engineering-interface migration for Issue #47.
It is deliberately separate from historical research records: protocol strings,
evidence identities and frozen paths are not rewritten to match current source
names.

## Baseline

The migration starts at integrated `origin/main` commit
`fc50180001f29bd0619de64746f194bed6d3b415`. Cargo metadata exposes 15 binary
targets and 46 integration-test targets. Ten binary selectors and 41 test
selectors below carried delivery-stage labels; the other targets already had
semantic names. The baseline Cargo inventories were 716 ordinary / 4 ignored
cases for the default feature set and 861 ordinary / 17 ignored cases for
`r1-research-pilot,g2-admission-offline`.

## Target mapping

### Binary targets

| Retired selector | Canonical selector | Responsibility |
| --- | --- | --- |
| `wp4ab_crash_probe` | `open-execution-crash-probe` | Open execution fault-point probe |
| `wp4ab_g2_admission` | `offline-admission-runner` | Offline admission preflight runner |
| `wp4ab_mock` | `mock-experiment` | Mock completion and trajectory-pack CLI |
| `wp4ab_research` | `research-experiment` | Research runbook CLI |
| `wp5b0_bundle_guard` | `bundle-format-guard` | Frozen bundle-format oracle |
| `wp5b1a_source_inventory` | `source-inventory` | Source/database inventory and digest |
| `wp5b2a_export` | `bundle-export` | Managed bundle export |
| `wp5b2b_stage_import` | `bundle-stage-import` | Managed staged import |
| `r1_managed_transfer` | `managed-transfer` | Managed transfer lifecycle CLI |
| `g3_c0_offline` | `controlled-intervention` | Controlled-intervention fixture CLI |

`crash_probe`, `player_cli`, `realworld`, `realworld_demo` and `research_cli`
already describe their current responsibility and are unchanged.

### Integration-test targets

| Retired selector | Canonical selector |
| --- | --- |
| `g1_cross_store_crash_recovery` | `cross_store_crash_recovery` |
| `g2_admission_runner` | `admission_identity_and_reuse` |
| `g2_b03_rebase` | `admission_host_rebase` |
| `g2_b03c_ledger_atomic` | `admission_ledger_atomicity` |
| `g2_b03c_live_entry` | `admission_transport_binding` |
| `g2_b03d_authority` | `admission_commit_witness` |
| `g2_b03d_runtime_entry` | `admission_runtime_entry` |
| `g2_b03e_faults` | `admission_same_entry_faults` |
| `g2_b03e_prefreeze` | `admission_prepare_and_freeze` |
| `g2_b03f_faults` | `admission_transport_faults` |
| `g2_b03f_prior_binding` | `admission_prior_commit_binding` |
| `g2_b03g_candidate` | `admission_canary_candidate` |
| `g2_b03g_recovery` | `admission_reopen_recovery` |
| `g2_b03h_execution` | `admission_external_approval_dry_run` |
| `g2_b03i_entry` | `admission_live_entry_preflight` |
| `g2_b03j_live_entry` | `admission_stable_ledger_entry` |
| `r1_managed_transfer_cli` | `managed_transfer_cli` |
| `wp4ab_live_provider` | `research_live_provider` |
| `wp5b0_bundle_guard` | `bundle_format_guard` |
| `wp5b1a_source_inventory` | `source_inventory` |
| `wp5b2a_export` | `bundle_export` |
| `wp5b2b_stage_import` | `bundle_stage_import` |
| `wp5b3b_authority_registry` | `authority_registry` |
| `wp5b3b_authority_subprocess` | `authority_subprocess` |
| `wp5b4a_writer_ingress` | `managed_writer_ingress` |
| `wp5b4b_runtime_authority` | `managed_runtime_authority` |
| `wp5b4c1_managed_seal_pause` | `managed_seal_pause` |
| `wp5b4c2a_managed_bundle` | `managed_bundle` |
| `wp5b4c2b_source_seal` | `managed_source_seal` |
| `wp5b4c2c1_transfer_grant` | `managed_transfer_grant` |
| `wp5b4c2c2_destination_prepare` | `managed_destination_prepare` |
| `wp5b4c2c3_registry_stage_binding` | `managed_registry_stage_binding` |
| `wp5b4c2c4_source_release` | `managed_source_release` |
| `wp5b4c2c4_target_activation_publication` | `managed_target_activation_publication` |
| `wp5b4c2c4_verified_activation_admission` | `managed_verified_activation_admission` |
| `wp5c_full_state_continuation` | `managed_full_state_continuation` |
| `g2_canary_admission` | `admission_canary_preparation` |
| `g2_offline_semantic_bridge` | `authorized_context_semantic_bridge` |
| `g2_rebase_wire_compat` | `provider_action_wire_compat` |
| `g3_c0_offline` | `controlled_intervention_fixture` |
| `g3_c1_offline` | `three_branch_offline_study` |

The canonical test names follow their already-semantic source basenames. They
identify one existing harness each; no second compatibility harness is added.

## Names intentionally retained

| Retained class | Reason |
| --- | --- |
| `G2Admission*`, `G3*` protocol-specific types and entry points | Registered admission/study schemas and evidence consumers use these identities. Internal helpers may use semantic names, but the registered contract is not restyled. |
| `WP*_PROTOCOL_VERSION`, reducer/scheduler versions and `wp*.protocol/*` strings | Persisted protocol/version identifiers read by old data and compatibility tests. |
| `G2_B03*`, `G3_*`, `EXP*`, `S*`, `RQ*` case IDs, error codes and ledger selectors | Historical evidence identity, approval binding or registered test case identity. The target/module mapping above provides the current engineering selector. |
| `WP5B*` environment variables and `wp5b*` SQLite/JSON fields or filenames | Operator tooling and persistence contracts. |
| `fixtures/`, `tests/fixtures/`, `research/` and `docs/evidence/` paths/content | Frozen or historical material; protected byte-for-byte and path-for-path. |
| `realworld-source-lineage/1` and implementation-manifest hash domains | Security/identity contracts; source moves change the digest rather than being hidden. |

The active module aliases retained by #14 are not in this table: they are
engineering navigation surfaces, not research identities, and are migrated to
their responsibility-based module names in the implementation.
