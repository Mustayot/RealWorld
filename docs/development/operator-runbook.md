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
| No concealed regression or coverage loss | Test changes follow [AGENTS.md](../../AGENTS.md): justify replacement, consolidation or retirement and preserve applicable regression coverage; never remove tests to obtain a pass. |
| Ignored only for operator material | An ignore needs an operator-supplied root/nonce/ledger set or a live authorization. |
| No relaxed checks to obtain a pass | Do not weaken production validation or assertions to conceal a failure. |
| Reason strings are the register | `cargo test -- --ignored --list` lists ignored test names; the source attribute and this runbook provide the reason. |

## Frozen G123 material provenance (`research_pilot_tests::*`)

The eight `research_pilot_tests::*` cases in `--bin wp4ab_research` are **not**
ignored.  They run from the packaged synthetic material set at
`fixtures/FROZEN_MATERIALS/` plus `fixtures/g1_wl_a_semantic_fixture_proposal.json`,
which is the intended contract of `materials()`
(`src/bin/research_experiment_cli.rs:7029-7044`): the packaged default is used unless the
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
* Wire audit: the role matrix reads the actual `model-context/2` stable-source,
  authorized-history, and current-task sections. It also checks the raw ordered
  messages for cross-role private-marker leakage. The numeric-array comparison
  retains the original host envelope as its baseline and verifies that the
  ordered provider request omits the host-only numeric witness.

### `g2_offline_semantic_bridge::g2_offline_semantic_bridge_and_g1_audit`

* Needs: `G2_OUTPUT_ROOT` (must not exist yet) and `G1_EXP04_OPEN_DB`. The latter
  must name the original G1 EXP04
  `EVIDENCE/LIVE/open_after.sqlite` database; it is opened read-only.
* Why ignored: same evidence/material shape as above.
* Wire audit: comparisons use ordered model-context/2 messages and normalize
  only event/value audit digests. The negative and unreachable-variant cases
  must preserve identical model-visible ordered messages after that
  normalization.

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

## Ordered wire evidence tools

The offline vertical slice reads the ordered model-context/2 wire. It rebuilds the visible source report from declared sections and history records, and inspects every message for internal protocol text.

    wp4ab_research run-g1-multinpc-vertical-slice --output <new-directory>

The two ignored operator cases in `tests/authorized_context_semantic_bridge.rs` read
ordered model-context/2 sections. The G1 position audit uses the operator's
original EXP04 database read-only. Restore local archive asset A156380 and verify
SHA-256 6f77f42b5784988872cd079c391ff09b55aadc03bee4e59eb1935fe8de3aefbf.
The ignore reasons above list the required output roots and materials.

The product CLI's recorded HTTP response count comes from transport captures in the session's research database. It includes rejected responses recorded since this instrumentation was added. The legacy real_post_count field in the slot ledger counts successfully processed external outcomes. Unknown deliveries without captured responses are tracked separately by the existing call and slot state.

## Optional evidence export hooks

`WP5B4B_EVIDENCE_FIXTURES` and `WP5B4C1_EVIDENCE_FIXTURES` optionally
copy evidence into an operator-selected output directory in the corresponding
integration tests. Without these variables, only the optional copy is skipped;
the normal test still runs. Use a fresh scratch directory, not a formal archive
or frozen input path. Do not enable them in ordinary CI.

## Ignored-test count

| Scope | Before F2 | After F2 |
| --- | --- | --- |
| `--lib` | 13 | 13 |
| `--bin wp4ab_research` | 0 | 0 |
| `--test g2_canary_admission` | 0 | 1 |
| `--test g2_offline_semantic_bridge` | 0 | 2 |
| `--test wp5b2a_export` | 1 | 1 |
| **Total** | **14** | **17** |

## Isolated ignored-test verification (2026-12-02)

The following checks used the local Rust toolchain with Cargo offline and wrote
only under fresh `%TEMP%` directories. Archived inputs were read or copied to
scratch; formal archive paths were not test output targets.

| Ignored test | Result | Evidence |
| --- | --- | --- |
| `g2_offline_hardening_b1_b3_evidence` | PASS (1/1) | B1/B2/B3 checks true; zero external requests and model calls. |
| `g2_offline_semantic_bridge_and_g1_audit` | PASS (1/1) | Original EXP04 database matched the pinned SHA-256 and remained unchanged; bridge summary `G2_OFFLINE_SEMANTIC_BRIDGE_READY`. |
| `g2_canary_admission_offline_preparation` | PASS (1/1) | Four archived G1 ledgers matched their recorded hashes and were unchanged; four slots prepared, zero posts. The fresh nonce is only a local offline uniqueness value; the artifact approval remains `SOL-G2-REAL-CANARY-01-PENDING`. This did not authorize or send a canary. |
| `generate_sample_bundle_for_independent_verifier_when_requested` | PASS (1/1) | Bundle written under a fresh temporary output directory. |
| `c5r_recover_auth_stopped_campaign_evidence_without_transport` | PASS (1/1) | Ran on an isolated copy with the existing stopped result; read-only result path, archived inputs unchanged. |
| `c1_recover_captured_response_without_network` | BLOCKED (fails closed) | On both the staged source and exact `df7b9e4` build, call ID and reconstructed pending request bytes matched the capture. The current provider serializer generated six messages (24,543 bytes) while the captured request has two messages (21,290 bytes); `G2_C1_RECOVERY_REQUEST_RECONSTRUCTION_MISMATCH` stopped before send reservation or commit. The exact request and response captures remain intact. The archived `recovered/c1_recovered_receipt.json` is still available and records the prior offline recovery with zero network calls. |
| C4 capture-recovery branch of `c4_user_authorized_model_belief_proposal_once_records_outcome` | PASS (1/1) | Ran the explicit `G2_C4_RECOVERY_INPUT` branch on a scratch copy of archived `ATTEMPT2` inputs, with a fresh `G2_C4_OUTPUT`; no config or credential was used. Result `C4_MODEL_PROPOSAL_PERSISTED`, `recovered_without_network_retry=true`, zero retries, no world-fact write, input hashes unchanged. Its `real_http_post_count=1` records the historical captured POST; recovery made no network call. This is separate from the fresh real-model C4 branch, which was not run. |

The remaining live branches use their original one-shot research admission.
The current product approval covers the Demo, so it does not renew these
historical admissions. No live request was sent for the
specific campaigns below.

| Live branch | Required admission and frozen inputs |
| --- | --- |
| B03K next C0 | Fresh one-shot batch and nonce, matching approval, source digest, selected model and hashed catalog preflight. |
| B03K real C0 | Owner-approved C0 WorkBuddy config and a fresh experiment output. |
| B03K structured C0 | Approved structured-decision alias config, frozen source digest and a fresh output. |
| G2 C1 secret propagation | Frozen C0 open and research databases, exact source manifest, catalog preflight and approved C1 send. |
| G2 C2 current-state correction | Frozen C1 open and research exit state, catalog preflight and matching C2 batch admission. |
| G2 C3 belief correction | Frozen C2 open state, catalog preflight and matching C3 batch admission. |
| G2 C4 belief proposal | Frozen C2 open state, catalog preflight and new C4 send admission. The recovery branch above passed offline. |
| G2 C4-B neutral counterfactual | Frozen C2 open state and C4-B's own counterfactual send admission. |
| G2 C4-C source provenance | Frozen C2 open state and C4-C's source-matched send admission. |
| G2 C4-D scored isomorphism | Frozen C2 open state and C4-D's scored comparison send admission. |
| G2 C5 ablation | Four condition-specific parent-open databases, catalog preflight, matched C5 approval and scoped credential. |

The C1 result is a compatibility stop between the current provider-message
builder and the archived C1 wire capture. The pending research request still
reconstructs byte-for-byte. The changed provider-body paths are `messages`
(length), `messages[0].content`, `messages[1].content`,
`messages[1].role`, and the current-only `prompt_cache_key`. Do not weaken the
request digest or exact pending-request checks to make this recovery pass; use
a serializer compatible with the archived provider request before attempting
recovery again.

For offline product sessions, `/look` displays the selected world's public location
names. Enter a displayed reachable name (for example `去阅览室` in the archive or
`去风口马厩` in the inn). Unknown or foreign destinations clarify using the active
world's public locations; clarification does not authorize movement. Archive-only
investigation and transfer shortcuts are not available in the inn. The authority
still determines reachability and execution.
