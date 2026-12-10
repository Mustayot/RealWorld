# Known limitations and open issues

The [debt and capability-gap inventory](debt-inventory.md) is the canonical
current-status and backlog index. The L-01–L-21 records below retain the
technical details and historical evidence; read their current dispositions
in the inventory.

Apply these limitations when interpreting the codebase. The research verdict
is CONDITIONAL / NOT_READY; live verification is authorization-bound. The
user-message compatibility layout completed a scoped product run. Model identity
is unverified. The last integrated research test inventory recorded 17 operator-gated cases.
Each limitation states its status and, where applicable, resolution action.
The inherited piped-input UTF-8 BOM defect was reproduced, fixed and
regression-tested (L-07).

Historical status terms: **FIXED** (fixed with regression tests), **STILL OPEN**
(unfixed), **BY DESIGN** (intentional), **NOT RUN** (no evidence, not a
failure), **UNRESOLVED** (no conclusion). PARTIAL separates the resolved
engineering subset from remaining evidence or capability gaps.

---

## L-01 Research verdict is CONDITIONAL / NOT_READY

- Status: STILL OPEN.
- Facts: H and X are SCOPED_PASS; P, G4 and E are BLOCKED (E0116). The
  60-case matrix is SCOPED_PASS 6 / BLOCKED 15 / NOT_RUN 39 (E0119).
  Delivery state machine: `claim=NOT_READY`, `new_live_authorized=false`,
  six blockers (E0114).
- Implication: **Engineering closeout acceptance is not R1 research GO.**
  No repository document or build artifact may present this recorded R1
  adjudication as GO. A later adjudication requires new evidence and review
  under the [research methodology](../../research/methodology/README.md).
- Resolution: P needs a new A3 plan and explicit provider schema contract;
  G4 needs A4 authorization, second model, blind assessment and statistical
  power; E needs an independent oracle sign-off owner.

## L-02 Six SCOPED_PASS cases do not equal a pass

- Status: BY DESIGN (record scope).
- Facts: matrix notes for CLK-01, MIND-01, T0-01 (engineering test scope),
  REPLAY-01, KNOW-06 (local deterministic demo) and AUTO-01 (mock autonomy)
  explicitly exclude real-model proof, full G2 gate or full research
  confirmation (E0119).
- Implication: reporting SCOPED_PASS as PASS misrepresents evidence.
  Use SCOPED_PASS with scope.

## L-03 Open semantics SEM-01…05 have no real evidence

- Status: NOT RUN (live semantic cases unexecuted; authoritative matrix
  remains BLOCKED).
- Facts: all five are BLOCKED (E0105, E0119). Code implements proposals,
  admission, reduction and atomic commit, but there is no live evidence
  that the model freely produces valid semantic changes with traceable
  consequences.
- Implication: valid proposals in demos/tests come from fixtures or mocks,
  demonstrating gates rather than model semantic quality.
- Resolution: apply the recovered [SEM acceptance conditions](../../research/results/README.md#sem-acceptance-conditions). SEM-01–04 require real-model evidence; qualified targeted fault injection may support the SEM-05 safety path, but real re-judgment claims require original real-call evidence. The original historical dispositions are unchanged.

## L-04 Real-model outputs and cache measurement scope

- The identical standard request resent before and after midnight reported
  373 and 6,281 input tokens respectively; gateway process and configuration
  were unchanged. This matches the gateway 1.11.11 restoring system prompts
  at Shanghai midnight. Initial trigger logs and gateway outbound bodies
  are still missing.
- During the anomaly, final release with explicit compatibility layout
  committed 15 NPC decisions and 15 receipt-bound mind updates; one player
  response failed JSON validation. After midnight, all 33 standard-layout
  responses were JSON and one player model decision committed. A bounded
  run in a synthetic world was verified; long-term semantic quality
  requires independent evaluation.
- Live mode requires A3/A4 approval matching materials and provider profile
  and in-process credentials. See [experiment ledger](../../research/experiments/README.md)
  for comparison conditions and measurements.

## L-05 Historical live failure boundary: HTTP 200 with invalid content

- Status: PARTIAL. Issue #3 closed the engineering provider contract;
  the historical stops and research qualification remain unresolved.
- Facts:
  - G3-C1R3 / 004: HTTP 200, empty content, `finish_reason=length`,
    stopped on failure (E0062, E0129).
  - G3-C1R4 / 005: HTTP 200 with invalid provider response schema →
    `INVALID_PROVIDER_RESPONSE`, stopped at first slot (E0063, E0130).
- Implication: neither retried nor automatically continued. Failure originals
  are preserved but must not be replayed. G3 H3 is explicitly
  `G3_REAL_H3_UNPROVEN`, `R1_GO_NOT_MET` (E0129).
- Resolution: use the qualified provider contract with fresh campaign-specific
  approval and admission; the original stopped batches remain immutable.

## L-06 Unverified model identity: `LABEL_VARIANT_UNVERIFIED`

- Status: STILL OPEN.
- Facts: requested and returned provider label mismatch is recorded as
  `LABEL_VARIANT_UNVERIFIED` (E0219; batch records E0208, E0212, E0131).
- Implication: mechanism unaffected, but attribution to a particular model
  is not established. Comparisons requiring model identity (G4 second
  model, C4D) must resolve this first.

## L-07 Piped input with first-line UTF-8 BOM breaks command parsing (fixed)

- Status: **FIXED** (recorded at post-`v0.1.0-research` baseline `df7b9e4`;
  current source retains fix and two regression tests). Covers only
  documented BOM lexical defect and corresponding pause/reopen scenario.
- Prior symptom: scripted/piped `play` input beginning with UTF-8 BOM
  (`U+FEFF`) was not recognized as a command. E.g. `/resume` became natural
  language, hit the pause guard and returned
  `{"error":"WRITER_NOT_ACTIVE"}`, appearing unable to resume.
- Root cause: `U+FEFF` is not Unicode whitespace; `str::trim` does not
  remove it. `dispatch` in `src/product/session/mod.rs` identifies commands by
  `strip_prefix('/')`, routing the line to `player_action_or_speech`.
  The world was actually paused; `ensure_running` correctly rejected
  writes. The bug was lexical, not the guard.
- Fix: `normalize_input_line()` strips BOM and leading whitespace, called
  by `handle_line`, `dispatch` and the `run_cli` `/quit` check.
  Pause guard, `run_epoch` advancement, `REOPENED` audit and authority
  validation were unchanged.
- Regressions: `byte_order_mark_prefixed_command_lines_still_run_as_commands`
  (negative comparison: old implementation fails) and
  `resume_after_pause_and_quit_reopens_both_writers_and_keeps_playing`.
- Historical external evidence: `workspace/probe_R/RESUME_FIX.md`,
  `workspace/logs/R_*.log`, `workspace/logs/G5_demo3_play2.log`
  belong to the original closeout workspace and are not published.
  Locate via [archive guidance](../evidence/README.md), not as repository
  files.

## L-08 Seventeen `#[ignore]` cases: manual authorization and operator material

- Status: BY DESIGN.
- Facts: with `--features research-pilot,offline-admission`, 17 ignored
  cases: `--lib` 13, `--test admission_canary_preparation` 1,
  `--test authorized_context_semantic_bridge` 2, `--test bundle_export` 1.
  Each has a reason string; **none conceals failure**.
- Thirteen library cases (bounded live experiments or offline recovery
  of captured responses):

| Case | Requirement |
| --- | --- |
| `research_vertical_slice::admission_contract_tests::admission_user_authorized_next_c0_once_records_outcome` | Bounded alternative-model C0 experiment |
| `research_vertical_slice::admission_contract_tests::admission_user_authorized_real_c0_once_records_outcome` | Bounded user-authorized live C0 |
| `research_vertical_slice::admission_contract_tests::admission_user_authorized_structured_c0_once_records_outcome` | Bounded structured-decision C0 |
| `research_vertical_slice::admission_contract_tests::admission_user_authorized_secret_propagation_once_records_outcome` | Bounded G2 C1 |
| `research_vertical_slice::admission_contract_tests::c2_user_authorized_current_state_correction_once_records_outcome` | Bounded G2 C2 |
| `research_vertical_slice::admission_contract_tests::c3_user_authorized_belief_correction_once_records_outcome` | Bounded G2 C3 |
| `research_vertical_slice::c4_user_authorized_model_belief_proposal_once_records_outcome` | Bounded C4 |
| `research_vertical_slice::c4b_neutral_counterfactual_behavior_once_records_outcome` | Bounded C4-B |
| `research_vertical_slice::c4c_matched_source_provenance_belief_once_records_outcome` | Bounded C4-C |
| `research_vertical_slice::c4d_scored_isomorphic_real_comparison_once_records_outcome` | Bounded C4-D |
| `research_vertical_slice::c5_new_session_mind_ablation_once_records_outcome` | Bounded C5 ablation |
| `research_vertical_slice::admission_contract_tests::c1_recover_captured_response_without_network` | Offline recovery of captured response |
| `research_vertical_slice::c5r_recover_auth_stopped_campaign_evidence_without_transport` | Offline completion of stopped batch evidence |

Four integration cases:

| Case | Requirement |
| --- | --- |
| `admission_canary_preparation::admission_canary_offline_preparation` | `G2_ADMISSION_OUTPUT_ROOT` (must not exist), `G2_ADMISSION_NONCE` (32 hexadecimal digits), `G1_STATE_ROOT` (four real G1 ledgers) |
| `authorized_context_semantic_bridge::offline_hardening_evidence` | `G2_HARDENING_OUTPUT_ROOT` (must not exist) |
| `authorized_context_semantic_bridge::semantic_bridge_and_g1_audit` | `G2_OUTPUT_ROOT` (must not exist) and read-only `G1_EXP04_OPEN_DB` |
| `bundle_export::generate_sample_bundle_for_independent_verifier_when_requested` | Generates a sample only, no assertions |

- Inventory: `docs/development/operator-runbook.md` includes each manual
  command and reason string. List ignored cases with
  `cargo test ... -- --ignored --list`; see source and
  [runbook](../development/operator-runbook.md) for reasons.
- `research_pilot_tests::*` is not among these 17. Its frozen materials
  ship in `fixtures/FROZEN_MATERIALS/`. Historical ordinary tests ran
  and passed; loader validates each pinned digest.

## L-09 Operator-supplied evidence-test directories

- Status: BY DESIGN.
- Facts: `WP5B4B_EVIDENCE_FIXTURES` and `WP5B4C1_EVIDENCE_FIXTURES` are
  **optional** hooks. When set, copy run evidence to the designated
  directory; otherwise skip copying silently without affecting test pass
  (`tests/managed_runtime_authority.rs`, `tests/managed_seal_pause.rs`,
  both use `env::var_os`).
- See [runbook](../development/operator-runbook.md) for operator
  configuration and output boundaries. Optional copying is not a normal
  test prerequisite.
- Related mandatory variables: `admission_canary_preparation` and
  `authorized_context_semantic_bridge` fail via `expect(...)` without corresponding
  roots; those cases are ignored (L-08).

## L-10 `bundle_export` requires `.git`

- Status: STILL OPEN (structural dependency).
- Facts: `current_build_head()` in `tests/bundle_export.rs` executes
  `git rev-parse HEAD` in the working directory and asserts success,
  length 40 and all hexadecimal. The target fails in tarballs or export
  directories without `.git`.
- Implication: normal Git repository builds work; the integration target
  is unavailable in source archives.
- Resolution: retain minimal Git metadata in archives or inject build
  identity (a code change not made during closeout).

## L-11 Legacy provider message readers

- Status: FIXED. Formal review verified production readers and two
  G2 operator cases.
- Facts: provider wire migrated to ordered `model-context/2`
  (`build_ordered_product_messages` in `src/product/wire.rs`).
  Phase 1.1 (FH-02) changed `causal_planned_kind`,
  `visible_source_report_from_provider` and `provider_contract_report`
  to read ordered-wire section/history records and added negative
  regressions (malformed/missing/non-string content fails closed, not
  silently skipped). Measured `run_offline_vertical_slice` completed ten
  steps with `private_source_violations == 0`.

| Location | Prior symptom | Status |
| --- | --- | --- |
| `causal_planned_kind` in `src/research/vertical_slice.rs` | Legacy envelope parsing | FIXED (reads `authorized_world_delta`) |
| `visible_source_report_from_provider` in `src/research/vertical_slice.rs` | Same | FIXED (reconstructs wire source surface) |
| `provider_contract_report` in `src/research/vertical_slice.rs` | Scans first user message only | FIXED (scans all message sections) |
| Audit in two evidence cases in `tests/authorized_context_semantic_bridge.rs` | Legacy envelope parsing | FIXED (reads ordered sections; independently verified with archived EXP04 DB, L-08) |

## L-12 Two-level ledger semantic discrepancy and input field naming contamination

- Status: PARTIAL. Issue #3 reconciled engineering accounting, including
  raw/content byte domains and semantic/authority outcomes. Historical
  prompt-causality attribution remains unresolved; historical C1 request
  reconstruction is a separate compatibility stop (GAP-002).
- Facts: Archived 004 and 005 each show one started exchange and complete
  HTTP capture, followed by a provider-response rejection and no accepted
  role decision. The old success-path byte-domain ambiguity was documented
  in E0129. The current three-branch ledger records raw and accepted-content
  digests and lengths separately. The older lock-study summary now
  distinguishes protocol rejection from a valid role result.
- Implication: Interpret historical transport counts separately from
  semantic and authority outcomes. The exact G3 capture pairs do not
  attribute either stop to input-field copying. See the
  [reconciliation and A3 qualification procedure](../development/provider-qualification.md).

## L-13 No evidence for WP5 ACTIVE initiation entry point

- Status: UNRESOLVED.
- Facts: managed-transfer evidence starts at `SOURCE_SEALING`. There is no
  proof of the legal ACTIVE-to-SEALING entry point (E0122, E0176), one
  reason X is only SCOPED_PASS.
- Implication: state machine supports the phase
  (`TransferPhase::SourceSealing`), but the minimal trusted ACTIVE
  offer/fence entry point lacks independent evidence.
- Constraint: adding it must not open a CLI registry-write bypass.

## L-14 Bundle resource closure and typed-reference resolution remain open

- Status: UNRESOLVED (CAP-033, verdict `UNRESOLVED`; Phase 1.1 FH-04
  review found no incorrect closure declarations).
- Facts: outstanding resource closure and typed-reference resolution in
  `src/migration/import/mod.rs`. Export reports `resource_closure_status`:
  empty `resource_manifest` → `EMPTY_CLOSED` / `DATA_PORTABLE_CANDIDATE`;
  nonempty → `UNRESOLVED` / `NOT_FULL_PORTABLE`.
  `validate_resource_paths` rejects absolute paths, `..`, drive letters
  and source filename fields. Bundles missing resources are not declared
  fully portable. Remote activation and client handoff remain incomplete
  aspirations.

## L-15 Product worlds do not support the existing managed-transfer chain

- Status: CONFIRMED UNSUPPORTED (Phase 1.1 FH-03 measured).
- Facts: using release binaries, `managed-transfer status` on product
  `open.sqlite` returned `AUTHORITY_MISSING` (product does not initialize
  authority registry); `bundle-export` returned
  `UNSUPPORTED_SCHEMA_VERSION` (product schema `r1.open/1.0` +
  `open_v1_*`; protocol only supports `wp3c.protocol/0.1` +
  `meta/control/branch_registry`). Persistence contracts are incompatible.
  Integration requires rewriting the data model or a new product migration
  bridge, beyond minimal repair.
- Implication: worlds created by `realworld_demo` cannot use this chain.
  The `managed_transfer_cli` black-box tests exercised the chain on worlds
  using the `wp3c.protocol/0.1` protocol. This conclusion is limited to
  product worlds, not all wp3c worlds.

## L-16 No real data for G4 long-term personality

- Status: NOT RUN.
- Facts: no real batch, second model, blind assessment or statistical
  measurement (E0168); protocol requires second model, two independent
  blind assessors and third-party adjudication (E0032, E0106).
- Implication: `src/study/` is a mechanism, not a research result.
  Historical `study_runner` fixture had 13 `INVALID_PROVIDER_RESPONSE`
  failures (E0192, E0198); historical closeout baseline measured 0 failed.
  This establishes engineering status only.

## L-17 Two world layers coexist

- Status: BY DESIGN.
- Facts: legacy core (`src/legacy/runtime/mod.rs`, `src/legacy/storage.rs`, `src/legacy/action.rs`,
  etc.) coexists with open semantics (`src/open/`). The legacy path
  carries early crash recovery, branching and compatibility evidence and
  must not be removed; product uses open semantics.
- Implication: identify the layer before reading code. Tables differ
  (`meta`/`events` versus `open_v1_*`); mixing is a bug.

## L-18 Legacy CLI observation commands have side effects

- Status: BY DESIGN.
- Facts: legacy `realworld` commands `status`, `events`, `replay` and
  `sqlite-info` with `--db <path>` call `Runtime::open`, safely reopen
  the world as PAUSED and invalidate old `run_epoch`. They are **not**
  side-effect-free observers. Help text documents this.
- Implication: running these on a database in use changes its control
  state. Product `replay` takes another path (`replay_session`) without
  legacy `Runtime::open`.

## L-19 Cost and latency grow with NPC count

- Status: BY DESIGN.
- Facts: standard world advances up to five NPC decisions per round.
  Experience receipts can trigger mind calls; bounded mind retries count
  toward live-call quota.
- Implication: distinguish offline fixtures and real models before
  discussing performance. Fixture time is not live performance evidence.

## L-20 Static quality baseline: about 419 existing Clippy style warnings

- Status: HISTORICAL (not a current warning count).
- Facts: `cargo clippy --all-targets --features research-pilot,offline-admission`
  recorded zero errors and about 419 existing style warnings.
  `cargo fmt --check` passed.
- Implication: these were baseline warnings, not introduced in closeout.
  The repository makes no zero-warning commitment.

## L-21 Reproducibility boundary: Git cannot prove historical evidence

- Status: STILL OPEN.
- Facts: active mainline originated in an archived delivery without Git
  metadata, so historical branch / HEAD / clean tree cannot be independently
  verified (E0123, E0126). Most research evidence is preservation copies
  and cannot establish live-file immutability (E0129 item 5).
- Implication: newly created Git history proves this repository's
  contents only, not provenance of historical batches.

---

## Summary

Program-side contracts (fail-closed, sole authorization path, write-authority
fencing, deterministic replay, atomic commit) are implemented and locally
verifiable. **World semantics and research conclusions remain unproven.**
Conflating these is a common misreading of this project.
