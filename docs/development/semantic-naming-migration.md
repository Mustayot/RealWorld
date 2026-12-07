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
`research-pilot,offline-admission`.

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

The module aliases retained by #14 were engineering navigation surfaces, not research identities; they are now removed from the active API and replaced by responsibility-based module names.


## Active interface migration beyond Cargo targets

The follow-up audit migrated the remaining active engineering surfaces:

| Retired engineering name | Canonical name | Boundary |
| --- | --- | --- |
| `BOpportunitySpec` | `DecisionOpportunitySpec` | Rust request record |
| `BPlanStep` | `GoalPlanStep` | Rust plan record |
| `BPlanSpec` | `GoalPlanSpec` | Rust plan record |
| `BAutonomyReport` | `AutonomyReport` | Rust result record |
| `create_wp3_a1_scenario` | `create_cancellation_scenario` | Runtime fixture constructor |
| `create_wp3_a2_scenario` | `create_action_workflow_scenario` | Runtime fixture constructor |
| `create_wp3_a3_scenario` | `create_frontier_scenario` | Runtime fixture constructor |
| `create_wp3_b_scenario` | `create_autonomy_scenario` | Runtime fixture constructor |
| `create_wp3_c_scenario` | `create_administration_scenario` | Runtime fixture constructor |
| `create_c_scenario` | removed | Unused orphaned WP2C constructor with no current caller; its WP2C-specific protocol behavior is not aliased to another scenario. |
| `run_g3_c0_offline` | `run_controlled_intervention_fixture` | Offline fixture entry point |
| `run_g3_c1_offline` | `run_three_branch_offline_study` | Offline study entry point |
| `r1-research-pilot` | `research-pilot` | Cargo feature; active research capability |
| `g2-admission-offline` | `offline-admission` | Cargo feature; active offline admission capability |

The old Rust exports and constructor wrappers are removed; callers were migrated
in place. The old feature spellings `r1-research-pilot` and
`g2-admission-offline` are removed from the current Cargo interface, aliases,
current workflows, scripts and operator documentation. The two
historical overlay workflows retain their old feature and module selectors
because they check out the pinned historical revision; they are not current
checkout interfaces.

## Semantic CLI command migration

The active research CLI now uses responsibility-based commands while keeping
registered experiment/version identities in output, approvals and evidence:

| Retired command | Canonical command |
| --- | --- |
| `run-g2-admitted-offline` | `run-admitted-offline-study` |
| `run-g2-b03d-offline` | `run-commit-witness-offline` |
| `prepare-g2-b03e` / `freeze-g2-b03e` / `execute-g2-b03e` | `prepare-admission` / `freeze-admission` / `execute-admission` |
| `run-g2-b03e-offline` | `run-admission-offline` |
| `prepare-g2-b03f-canary` | `prepare-prior-binding-canary` |
| `prepare-g2-b03g-canary` | `prepare-reopen-canary` |
| `run-g2-b03h-c0` | `run-external-approval-dry-run` |
| `run-g2-b03i-c0` | `run-live-entry-preflight` |
| `run-g2-b03j-c0` | `run-stable-ledger-entry` |
| `run-g3-c1{,r,r2,r3,r4}-offline` | `run-three-branch-offline`, `run-three-branch-offline-r1` ... `-r4` |
| `run-g3-c1{,r,r2,r3,r4}-real` | `run-three-branch-batch`, `run-three-branch-batch-r1` ... `-r4` |
| `prepare-g3-c1r3-release` / `prepare-g3-c1r4-release` | `prepare-three-branch-release-r3` / `prepare-three-branch-release-r4` |
| `run-g1-s1-research-once` | `run-lock-study-research-once` |
| `pilot-preflight-s1` / `pilot-preflight-s1-user-message` | `pilot-preflight-lock-study` / `pilot-preflight-user-message` |
| `pilot-preflight-s1-live-bridge` / `pilot-replay-s1-run06-content` | `pilot-preflight-live-bridge` / `pilot-replay-locked-content` |
| `pilot-preflight-multinpc` | `pilot-preflight-multi-actor` |
| `run-g1-multinpc-vertical-slice` | `run-multi-actor-vertical-slice` |
| `run-g1-multinpc-vertical-slice-reentry` | `run-multi-actor-vertical-slice-reentry` |
| `run-g1-multinpc-live-bounded` | `run-multi-actor-live-bounded` |

The suffixes `-r1` through `-r4` distinguish registered study/release
variants; they are version qualifiers, not responsibility names. No legacy
command aliases remain in the current CLI. The multi-actor selectors retain
the registered `G1-MULTINPC-*` evidence values.

## Runner identity decision

The machine-readable offline admission report keeps schema
`g2.admission.offline-runner/2`, ledger fields, approval bindings, protocol
values, error codes, and persistence contracts unchanged. The `runner` and
`feature` fields are descriptive current-run metadata: the active report uses
`offline-admission-runner` and `offline-admission`. The repository-wide
reader/fixture/manifest audit found no consumer binding the historical
`wp4ab_g2_admission` / `g2-admission-offline` values as an evidence or schema
identity; the in-repository consumer is
`admission_identity_and_reuse::offline_runner_report_uses_semantic_identity`,
which asserts both active metadata values while separately asserting the
unchanged schema. The historical values remain recorded here only as migration
history; no frozen evidence or external contract was rewritten.

## Report-field contract audit

The offline admission report has two distinct classes of fields:

| Field(s) | Classification | Verified consumer and decision |
| --- | --- | --- |
| `authority_commit`, `authority_commit_boundary`, `admission_gate`, `next_real_boundary` | Machine-readable boundary diagnostics | `tests/admission_canary_candidate.rs` asserts the route boundary values. Retain the historical `invoke_g2_admitted` and `AdmissionLedger::commit_success_with_witness` text as protected diagnostic labels while the Rust methods remain semantic. |
| `runner`, `feature` | Current runner metadata | `tests/admission_identity_and_reuse.rs` asserts `offline-admission-runner` and `offline-admission`; the schema `g2.admission.offline-runner/2` is unchanged. These values are not used as persistence keys or approval identities in this repository. |

No field migration changes authorization bindings, persistence fields, protocol values, or historical evidence identities.

## Case-level crosswalk and inventory

The machine-readable before/after case crosswalk is
[semantic-naming-case-crosswalk.json](semantic-naming-case-crosswalk.json).
It records changed harness-qualified cases, module-prefix mappings, ignored and
operator-only classifications, and exact CI runner/filter evidence. The
inventory is evidence rather than a permanent target allow-list.

## CI identity reconciliation

The actual full CI records are run #142 (`47539206318`, baseline
`fc50180001f29bd0619de64746f194bed6d3b415`) and run #189
(`47616239533`, prior semantic-migration head). The crosswalk records the
machine-readable details. The ordinary nextest totals are:

| Platform/configuration | #142 | #189 | Classification |
| --- | ---: | ---: | --- |
| Windows/default (two hash partitions) | 712 | 712 | 4 ignored, 3 operator-only |
| Linux/default | 715 | 715 | 4 ignored, 3 operator-only |
| Windows/research (two hash partitions) | 844 | 845 | 17 ignored, 11 operator-only |
| Linux/research | 847 | 848 | 17 ignored, 11 operator-only |

Windows partition summaries are preserved separately because nextest's
`skipped` count includes tests assigned to the other hash partition and is
not an ignored-test count. The generated test inventory is 931 -> 932, including 39 macro-expanded registry-stage cases and excluding two helper functions that were never Rust tests, with 19 ignored and 13 operator-only declarations across all feature-gated declarations. No baseline test coverage was removed; the sole additive declaration is the semantic runner-report regression case.

## Follow-up audit at PR #50 head

The follow-up audit started from commit `ed38113b350ed0e2251e995e54d0787dd003320a` and the final active-source audit was completed at source revision `12db1bb94a96aa84698ffff298fc17e683a65865`. It found and migrated active Rust identifiers that still exposed delivery-stage labels:

| Retired engineering identifier | Canonical identifier | Contract treatment |
| --- | --- | --- |
| `research_multinpc` module/file | `research_vertical_slice` | Source/module responsibility; source lineage changed and was regenerated. |
| `G2AdmissionIdentity`, `G2AdmissionLedger`, `G2AdmissionReceipt`, `G2AdmissionFaultPoint` | `AdmissionIdentity`, `AdmissionLedger`, `AdmissionReceipt`, `AdmissionFaultPoint` | Active Rust API; serialized schema and protocol values unchanged. |
| `G2AdmissionAttempt`, `G2AdmissionTransportFaultPoint`, `invoke_g2_admitted*` | `AdmissionAttempt`, `AdmissionTransportFaultPoint`, `invoke_admitted_request*` | Active transport boundary; no compatibility aliases retained. |
| `run_g2_b03*`, `prepare_g2_b03*`, `execute_g2_b03*`, `freeze_g2_b03*` | Responsibility-based admission/preflight/ledger entry points | Active Rust API and CLI callers migrated together. |
| `G3_C1_*` Rust constants and `run_g3_c1_real` | Three-branch offline/live-batch names | Rust identifiers migrated; registered G3 values remain byte-for-byte unchanged. |
| `g2_b03j_*` stable-ledger test names | Stable-ledger responsibility names | Test selectors migrated; evidence strings remain protected. |

The active `provider_admission_ledger`, `provider_live_admission` and `three_branch_study` module names were reviewed and retained with explicit domain reasons: they identify the admission ledger, live-admission transport boundary and actual three-branch study design, not delivery stages. The pinned incident workflows retain old feature/module/test selectors only after checking out their historical revisions.

The remaining active Rust API and test identifiers were then audited and migrated:
`OpenRuntime::g2_authority_commit_witness` is now
`OpenRuntime::authority_commit_witness`; the `b03k_tests` modules are now
`admission_contract_tests`; and Admission test functions use
`admission_commit_witness_*`, `admission_external_approval_*`,
`admission_live_entry_*`, `admission_reopen_*`, and
`admission_runtime_entry_*` names. The controlled-intervention regression
test and multi-actor CLI/API identifiers were migrated similarly. G2/G3/C4/C5
strings, error codes, evidence filenames, registered study IDs, and the
`c1r3/c1r4` research-variant test identities remain because they are consumed
as protocol, evidence, or registered study identities rather than source
navigation names.

The final audit also renamed `MultinpcLedgerSnapshot` to `MultiActorLedgerSnapshot`, `wp3_a1_transition_tests` to `cancellation_replay_tests`, the two residual semantic-bridge test functions, the legacy-open-schema test selector, and the `R1_TABLES`/`r1_database` test helpers to legacy-inventory names. The persisted `r1.open/1.0` schema value and its table contract remain unchanged. The generated admission-canary diagnostics are emitted by the active `OpenRuntime::authority_commit_witness` path, but their machine-readable values are retained as a protected boundary description. `tests/admission_canary_candidate.rs` consumes the exact `authority_commit` value and the exact `admission_gate` / `next_real_boundary` labels; `authority_commit_boundary` is the corresponding recovery diagnostic. The `invoke_g2_admitted` text is therefore a protected diagnostic/evidence label, not a live Rust identifier. The registered G2/C1 evidence IDs and protected fixture identities remain unchanged.

The final residual selector audit also migrated the active test-navigation names
`c5_action_comparison_tests` -> `action_comparison_tests`,
`c5_strict_comparator_*` -> `strict_comparator_*`,
`c4_belief_proposal_*` -> `belief_proposal_*`, and
`c4c_authority_*` -> `authority_*`. These were Rust test/module selectors, not
registered evidence values. The C4/C5 stage labels that remain in serialized
study IDs, output schemas, approval bindings or evidence filenames are retained
because the named consumers read those exact values; the source-level test
selectors no longer require the stage prefix.

The active `source-inventory` flags are now
`--open-world-db`, `--administration-db` and `--administration-registry`.
They describe the database responsibilities. The JSON role values
`r1_primary`, `wp3c_registry`, `wp4a_primary` and `wp4a_registry` remain
unchanged because they are machine-readable output roles used by the inventory
consumer and schema-family dispatch; this is a contract value, not an active
CLI selector. The lock-study commands likewise use
`pilot-preflight-lock-study`, `pilot-preflight-user-message`,
`pilot-preflight-live-bridge` and `pilot-replay-locked-content`; their
registered `G1-S1-*` run and fixture identities remain unchanged.

`scripts/verify_semantic_naming_crosswalk.py` validates the revision-bound
one-to-one mapping, historical counts/classifications, protected runner
contract and recorded CI evidence. Its live rules reject retired interfaces
and duplicate or invalid Cargo targets without freezing the target set.
`scripts/verify_semantic_naming_discovery.py` invokes
`cargo nextest list --message-format json` for the supported default,
live-model, offline-admission, research, fault-injection and test-authority
configurations. When the source/test/target tree matches `after_commit`,
it requires exact suite-qualified identities, ignored disposition, platform
applicability and feature configuration, with no missing or extra identities.
Once source, test, Cargo target or test-configuration files change, it records
current discovery without imposing the historical case identities or metadata
on the evolved tree. The report explicitly marks that historical comparison
as not applicable; ordinary quality gates and review still require preserved
applicable regression coverage. CI writes the machine-readable report to
`target/semantic-naming-discovery.json`.

The source-lineage digest changed from the earlier PR #50 value `sha256:d0d6613243db58c724984f9c59339eeef9476e07a872fed4506615284318045d` to `sha256:eb6211d30c00417d8d58e752ba7ea0ab34d468ded55665b842f6352d900fdfd8` after removing the orphan constructor. This is an intentional implementation-identity change; no prior approval or evidence identity was reinterpreted as approving the new source.

The complete machine-readable case inventory and mapping is generated in [semantic-naming-case-crosswalk.json](semantic-naming-case-crosswalk.json). It records target/path/function-level matches, ordinary/ignored/operator-only classification, platform and runner context, the one additive `offline_runner_report_uses_semantic_identity` regression case, and zero removed coverage. Its `after_commit` is the exact source revision for the snapshot; live nextest evidence is generated independently for the final checkout.

## Discovery correction

Run [47638483360](https://github.com/Mustayot/RealWorld/actions/runs/47638483360)
exposed a static feature-labeling defect on both Windows and Linux. The two
discovery artifacts agree on all 260 reported feature mismatches. Of these,
166 are incorrect required-feature labels; the remaining 94 reflect Cargo
feature implication or the supported research configuration rather than
different test coverage. The corrected after-inventory preserves the original
labels on changed cases for traceability. Nine negative feature gates, five
Linux-only declarations and fifteen nontrivial fully qualified test identities
are recorded explicitly. The live verifier checks exact identities, all six
supported configuration presences and absences, platform gates and ignored
disposition; additional current tests remain permissible. The historical
declaration IDs and before/after mapping are unchanged. The baseline feature
labels are static historical estimates; they are not independent six-way
nextest discovery evidence.

The two existing discovery artifacts were inspected to derive these
corrections; a new hosted run is required to establish the final result.

The full baseline Windows inventories and current Windows research inventory
also expose 39 macro-generated S05/S10 registry-stage tamper cases that the
static declaration scan omitted. Their exact names are identical before and
after, their Cargo target alone changes, and all are ordinary non-ignored
cases. The before/after inventory includes these cases explicitly, preserving
the historical matrix case labels. The only added case is still the runner
identity regression; no mapped case was removed.
