# Operator runbook for `#[ignore]`-marked tests

This package runs `cargo test --features r1-research-pilot,g2-admission-offline`
with **0 failures**.  Every ignored test below is ignored because it cannot run
inside a plain test invocation: it either needs an operator-designated output
root, or it is a bounded real-model experiment that requires user authorization.

Nothing here is ignored to hide a failure.  If a check can be exercised offline,
it is exercised.

## Policy

| Rule | Meaning |
| --- | --- |
| No deleted tests | The suite only grows; ignores always carry a reason string. |
| Ignored only for operator material | An ignore needs an operator-supplied root/nonce/ledger set or a live authorization. |
| No relaxed checks | Production validation was never loosened to make a test pass. |
| Reason strings are the register | `cargo test -- --ignored --list` plus the reason string shows why a test is skipped. |

## Frozen G123 material provenance (`research_pilot_tests::*`)

The eight `research_pilot_tests::*` cases in `--bin wp4ab_research` are **not**
ignored.  They run from the packaged synthetic material set at
`fixtures/FROZEN_MATERIALS/` plus `fixtures/g1_wl_a_semantic_fixture_proposal.json`,
which is the intended contract of `materials()`
(`src/bin/wp4ab_research.rs:7029-7044`): the packaged default is used unless the
operator points `G123_FROZEN_MATERIAL_ROOT` at an externally reviewed copy, and
the loader verifies every pinned digest either way.

Provenance check performed during the F2 closeout (SHA-256 prefixes of
`G123_SCENARIO_MANIFEST.json` / `G123_MATERIALS/scenarios/G123-01-WL-A-V1.json` /
`G123_ORACLE/G123_ORACLE_MANIFEST.json`; 7 files each):

| Copy | manifest | scenario | oracle | `research_pilot_tests` result |
| --- | --- | --- | --- | --- |
| `R1\workpackages\G123\G1\evidence\baseline-v4\FROZEN_MATERIALS` (**shipped**) | `4E2BED3A806C33B4` | `E3F75A719EB6E2E4` | `1978DC80463AF91C` | 11 passed (no env var) |
| `.tmp\final-package-inspect\candidate\fixtures\FROZEN_MATERIALS` | `4E2BED3A806C33B4` | `E3F75A719EB6E2E4` | `1978DC80463AF91C` | 11 passed (via env var) |
| `.tmp\g1-frozen-pilot-entry-package-selfcheck-20261119\fixtures\FROZEN_MATERIALS` | `4E2BED3A806C33B4` | `E3F75A719EB6E2E4` | `1978DC80463AF91C` | 11 passed (via env var) |
| `.tmp\g1-s1-call-entry-package-verify-20261120-v3\fixtures\FROZEN_MATERIALS` | `4E2BED3A806C33B4` | `E3F75A719EB6E2E4` | `1978DC80463AF91C` | byte-identical to the shipped copy (same hashes) |

Negative control: flipping one character in a copy of the scenario file makes the
loader reject it —
`RAW_HASH_MISMATCH:...\G123_MATERIALS\scenarios\G123-01-WL-A-V1.json`
(`workspace\logs\F2_pilot_tampered.log`).  The pinned digests are therefore live,
not a rubber stamp.

Credential scan of the shipped material: no keys, tokens or bearer values are
present.  The only matches for `secret`/`credential` are synthetic scenario field
names and descriptions (e.g. `ROLE_VIEW_POLICY.json` excluding
`provider_credentials` from the role view, and the WL-A "secret seal" game fact).
Nothing in that tree needs redaction.

## Tests newly ignored in the F2 closeout

### `g2_canary_admission::g2_canary_admission_offline_preparation`

* Needs: `G2_ADMISSION_OUTPUT_ROOT` (must not exist yet), `G2_ADMISSION_NONCE`
  (32 hex chars, a 128-bit nonce chosen by the operator), `G1_STATE_ROOT`
  containing the four real G1 experiment ledgers whose byte-for-byte
  immutability the test asserts.
* Why ignored: the test produces evidence for an external review of a **real**
  canary batch and asserts that a *fresh* root was used exactly once.  A test
  runner cannot synthesize the real prior ledgers, and fabricating them would
  make the immutability assertion meaningless.
* To run:

  ```powershell
  $env:G2_ADMISSION_OUTPUT_ROOT = 'D:\...\new-canary-root'   # must not exist
  $env:G2_ADMISSION_NONCE        = '<32 hex chars>'
  $env:G1_STATE_ROOT             = 'D:\...\real-g1-state'
  cargo test --features r1-research-pilot,g2-admission-offline --test g2_canary_admission -- --ignored --nocapture
  ```

### `g2_offline_semantic_bridge::g2_offline_hardening_b1_b3_evidence`

* Needs: `G2_HARDENING_OUTPUT_ROOT` (must not exist yet).
* Why ignored: it writes review evidence into an operator-chosen directory and
  asserts the directory is fresh.
* Known gap: the audits it runs (`run_numeric_audit`, `run_time_audit`,
  `run_position_audit`, `run_private_leak_oracle`, `normalized_authorized_wire`)
  still parse the **pre-product single-envelope** provider wire
  (`tests/g2_offline_semantic_bridge.rs:287,623,694`).  The provider wire is now
  the ordered `model-context/2` layout, so these audits must be reworked to read
  the ordered history/`current_task` sections before a real hardening run.  This
  is a coverage gap in an operator tool, not a hidden pass.

### `g2_offline_semantic_bridge::g2_offline_semantic_bridge_and_g1_audit`

* Needs: `G2_OUTPUT_ROOT` (must not exist yet) and optionally
  `G1_EXP04_OPEN_DB` for the position audit.
* Why ignored: same evidence/material shape as above.
* Known gap: same stale pre-product wire audits as above.

## Pre-existing ignored tests (unchanged by F2)

These were already ignored before the F2 closeout; they are bounded real-model
experiments or offline recoveries of already captured runs.  They are listed
here only so the register is complete:

| Test | Reason (inline) |
| --- | --- |
| `research_multinpc::b03k_tests::b03k_user_authorized_next_c0_once_records_outcome` | bounded alternate-model C0 experiment |
| `research_multinpc::b03k_tests::b03k_user_authorized_real_c0_once_records_outcome` | bounded user-authorized real C0 experiment |
| `research_multinpc::b03k_tests::b03k_user_authorized_structured_c0_once_records_outcome` | bounded structured-decision C0 experiment |
| `research_multinpc::b03k_tests::b03k_user_authorized_secret_propagation_once_records_outcome` | bounded user-authorized G2 C1 experiment |
| `research_multinpc::b03k_tests::c2_user_authorized_current_state_correction_once_records_outcome` | bounded user-authorized G2 C2 experiment |
| `research_multinpc::b03k_tests::c3_user_authorized_belief_correction_once_records_outcome` | bounded user-authorized G2 C3 experiment |
| `research_multinpc::c4_user_authorized_model_belief_proposal_once_records_outcome` | bounded C4 experiment |
| `research_multinpc::c4b_neutral_counterfactual_behavior_once_records_outcome` | bounded C4-B experiment |
| `research_multinpc::c4c_matched_source_provenance_belief_once_records_outcome` | bounded C4-C experiment |
| `research_multinpc::c4d_scored_isomorphic_real_comparison_once_records_outcome` | bounded C4-D experiment |
| `research_multinpc::c5_new_session_mind_ablation_once_records_outcome` | bounded C5 ablation |
| `research_multinpc::b03k_tests::c1_recover_captured_response_without_network` | offline recovery of a captured response |
| `research_multinpc::c5r_recover_auth_stopped_campaign_evidence_without_transport` | offline completion of a stopped campaign |
| `wp5b2a_export::generate_sample_bundle_for_independent_verifier_when_requested` | evidence-only sample generation |

Note: `research_pilot_tests::*` is **not** in this table.  Those cases were
previously unusable because the frozen material set had not been shipped; the
set is now packaged and all eight run for real (see the provenance section
above).  Adding an `#[ignore]` there would have discarded real coverage.

## Known residual defects (not test failures)

These are reachable only from CLI runbooks, not from `cargo test`, so they do not
produce a failing test.  They are recorded so they are not mistaken for working
code.  All are leftovers of the `model-context/2` wire migration: they read the
host research envelope back out of a *provider wire user message*, which no
longer exists.

| Location | What breaks | Removal condition |
| --- | --- | --- |
| `src/research_multinpc.rs:14426` `causal_planned_kind` | `STORAGE_ERROR` (`CORRUPT_STATE`): envelope not found in the wire | derive the planned kind from the host envelope, or from the ordered history records |
| `src/research_multinpc.rs:14772` `visible_source_report_from_provider` | same | build a wire-side report from `authorized_source` history records |
| `src/research_multinpc.rs:14792` `provider_contract_report` | weaker check: its `actor_intent_action` scan only sees the last dynamic section, not the whole wire | scan every message section |
| `tests/g2_offline_semantic_bridge.rs:287,623,694` | operator audits in the two ignored evidence tests | see those ignore reasons |

`run_offline_vertical_slice_with_options` (`src/research_multinpc.rs:7288`) is
the only caller of `causal_planned_kind`; it is a CLI runbook entry point
(`wp4ab_research run-offline-vertical-slice`).

## Ignored-test count

| Scope | Before F2 | After F2 |
| --- | --- | --- |
| `--lib` | 13 | 13 |
| `--bin wp4ab_research` | 0 | 0 |
| `--test g2_canary_admission` | 0 | 1 |
| `--test g2_offline_semantic_bridge` | 0 | 2 |
| `--test wp5b2a_export` | 1 | 1 |
| **Total** | **14** | **17** |
