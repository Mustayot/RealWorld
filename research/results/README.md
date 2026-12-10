# Results and credibility: CONDITIONAL / NOT_READY

The research verdict is CONDITIONAL / NOT_READY. Three of five gates are
BLOCKED; the remaining two are explicitly scoped SCOPED_PASS. Of 60
authoritative cases, 6 are SCOPED_PASS, 15 BLOCKED and 39 NOT_RUN. This
document records the verdict, gate table, case matrix and credibility
grading.

The [current debt inventory](../../docs/limitations/debt-inventory.md#research-gates-and-uncovered-obligations)
maps these frozen gate and case dispositions to remaining work. The inventory now accounts for every case identifier and disposition using the
2026-12-10 operator-side recovery report. The authoritative E0119 original
was recovered locally with reported hash and provenance agreement; it remains
restricted. No re-adjudication or new execution is implied.

## 1. Verdict

**CONDITIONAL / NOT_READY (not GO).**

Four independent lines of evidence:

1. The adjudication proposal itself says `NOT_READY` and explicitly grants
   no new live POSTs, next-batch authorization or replay of failed batches
   (E0115).
2. P / G4 / E are BLOCKED; the other two gates are only SCOPED_PASS (E0116).
3. Of 60 cases, only 6 are scoped passes, 15 BLOCKED and 39 NOT_RUN (E0119).
4. Independent G3 adjudication records H3 as `G3_REAL_H3_UNPROVEN` and
   `R1_GO_NOT_MET` (E0129). Even Pilot08's 10/10 real POSTs on 2026-11-29
   cover only the G1 multi-NPC exploratory batch (E0212).

No new adjudication document after 2026-11-29 changed the verdict to GO.
The latest delivery was a batch completion statement, not a research
adjudication (E0206).

**Engineering closeout acceptance is not R1 research GO.** Repository
engineering measurements (zero failures in both feature configurations) do
not determine this verdict.

## 2. Five gates

| Gate | Status | Blockers | Explanation |
| --- | --- | --- | --- |
| H (history/correctness) | `SCOPED_PASS` | B_ORACLE_QUAL, B_G123_REAL | Current source engineering tests and local deterministic demo cover some boundaries, **not** full historical reruns or independent qualification (E0116, E0148, E0154) |
| P (product closed loop) | `BLOCKED` | B_G123_REAL, B_SEM_REAL | Real-model product closed loop incomplete; historical 005 provider schema invalid (E0116, E0130) |
| G4 (long-term personality) | `BLOCKED` | B_NO_NEW_LIVE_AUTH, B_G4_HUMAN | Offline resource plan only; no new authorization, second model, blind assessment or statistical measurement (E0116, E0168) |
| X (managed transfer/evidence) | `SCOPED_PASS` | B_WP5_PROVENANCE | Historical E10 limited CLI/SQLite comparison reviewable; closeout copy lacks historical Git provenance, not a full WP5/WP6 pass (E0116, E0122, E0123) |
| E (independent oracle) | `BLOCKED` | B_ORACLE_QUAL, B_WP5_PROVENANCE | Independent oracle qualification, complete WP5 source snapshot and final full review incomplete (E0116, E0146) |

Delivery state machine: `stage=GATE`, `claim=NOT_READY`,
`new_live_authorized=false`, six blockers (E0114).

## 3. Sixty-case matrix

Authoritative matrix: **SCOPED_PASS 6 / BLOCKED 15 / NOT_RUN 39** (E0119).

Six SCOPED_PASS cases and scope:

| Case | Scope |
| --- | --- |
| CLK-01 | Current engineering test scope |
| MIND-01 | Current engineering test scope |
| T0-01 | Current engineering test scope |
| REPLAY-01 | Local deterministic demo scope |
| KNOW-06 | Local deterministic demo scope |
| AUTO-01 | Mock autonomy positive |

All six matrix notes exclude real-model proof, a full G2 gate or full
research confirmation. Changing SCOPED_PASS to PASS misrepresents evidence.

Fifteen BLOCKED cases: `ACT-01..03`, `AUTO-02`, `G4-01..06`,
`SEM-01..05`. All 39 NOT_RUN identifiers are confirmed in the recovered
matrix summary and enumerated in the [authoritative case crosswalk](../../docs/limitations/debt-inventory.md#authoritative-case-coverage).

## 4. Layered conclusions

| Layer | Conclusion | Strength |
| --- | --- | --- |
| Engineering | Both feature configurations had zero failures; offline product path works; replay does not call the model | Verified (local determinism only) |
| Mechanism | Authorization, admission, ledger, fencing, atomic commit and deterministic reduction exist with local evidence | Verified (mechanism existence only) |
| Real model | Six categories of real-batch records, two stopped on failure, one complete exploratory batch | Experimental |
| Semantic openness | All SEM-01…05 BLOCKED | Unresolved (a claim of established semantics is unsupported by evidence) |
| Long-term personality | No real batch | Unresolved (a claim of established personality is unsupported by evidence) |
| Model identity | `LABEL_VARIANT_UNVERIFIED` | Unresolved |

## 5. Credibility grading: directly quotable numbers

- **Directly quotable (byte-level reviewable):** SHA-256, byte counts, exit
  codes, ledger slot states and Boolean declarations such as
  `credential_included=false` (e.g. E0063, E0130, E0206). Closeout
  cross-checked three identical 005 ledger copies (E0140), the original 005
  response's 38,287 bytes against its record (E0127, E0130), and byte
  equality between Pilot08 `research.sqlite` and its reopened copy
  (E0228, E0230).
- **Label as provider-reported:** token usage, cache hit rate and model
  self-reported identity (E0180, E0195, E0219).
- **Historical claims only:** early work-package acceptance and partial
  passes, E10/E11 review (E0055, E0044, E0047, E0139); not rerun during
  closeout.
- **Not evidence of a conclusion:** R0 survey-volume judgments
  (E0016–E0020 all `unverified`) or the word PASS alone.

## 6. The verdict is not a conservative estimate

Relationship to the governing contract:

- Any unproven SEM prevents full open-core GO. SEM counterevidence applies to
  its corresponding mechanism and does not automatically refute verified
  deterministic infrastructure (E0105).
- Failure to meet the five gates means R1 is not GO (E0107).
- Preserve six legacy `process_crash` exceptions, not an all-green rewrite;
  add the thinnest trusted ACTIVE offer/fence entry point without a CLI
  registry-write bypass (E0113).

CONDITIONAL / NOT_READY follows directly from the contract.

## 7. What is needed to change the verdict

| Gate | Resolution condition |
| --- | --- |
| P | New A3 plan + explicit provider schema contract + one completed product closed-loop batch |
| G4 | A4 authorization + second model + two independent blind assessors + statistical power confirmation |
| E | Assign an oracle sign-off owner independent of execution and complete qualification records |
| H / X | Full historical reruns + WP5 snapshot with Git metadata + full reconciliation |
| SEM | Apply the recovered E0105 acceptance conditions below with applicable authorization and independent review |

### SEM acceptance conditions

This is a summary of E0105 section 6 from the 2026-12-10 operator-side
recovery report, not verbatim contract text or a new adjudication.
All five remain BLOCKED under E0119.

| Case | Discriminating condition | Evidence required |
| --- | --- | --- |
| SEM-01 | Novel legal natural-language action versus illegal and ambiguous controls | Real model proposal, trusted acceptance and traceable consequence; an action list or predetermined outcome is insufficient. |
| SEM-02 | Matched branches differing only in a sourced and scoped setting rule | Real model judgments consistent with the respective rules and accepted facts; unrelated changes do not qualify. |
| SEM-03 | Novel object, relation or event detail followed by independent later interaction | Real model evidence, stable identity, time, source, scoped knowledge, conflict handling, reopen and model-free replay. |
| SEM-04 | Local judgment under incomplete rules, reused under matching conditions but not generalized beyond them | Real model evidence of source-bound, scope-bound precedent, with branch and privacy isolation. |
| SEM-05 | Pre-display contradiction, bounded re-judgment failure and material post-display error | Recorded pause/rejection, or explicit correction/new branch; no silent history mutation. Qualified targeted fault injection can support safety, but real re-judgment claims require original real-call evidence. |

SEM-01 through SEM-04 require real-model semantic evidence. The Owner
demonstration must include actual legal SEM-01 and SEM-03 paths. Unproven
SEM cases block a full open-core GO; counterevidence must be attributed to
the affected mechanism rather than invalidate independent deterministic
evidence. Recovery establishes criteria, not their satisfaction or
authorization for new calls.

See [known limitations](../../docs/limitations/known-limitations.md) and
[experiments](../experiments/README.md).
