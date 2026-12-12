# Experiment ledger

Index of experiments grouped by research question and result scope. Five
experiment classes failed; four were not root-caused. The full ledger
(per-experiment records, slots and digests) is archived as
`experiment_ledger.md`. This durable index provides purpose, result scope
and evidence IDs, **not copies of the ledger**. Retrieve archived originals
for slot-level records.

## 1. G1: sustainability, pause and autonomous chain (RQ1)

| Experiment | Type | Result scope | Evidence |
| --- | --- | --- | --- |
| RX-EXP-01 G1 multi-NPC live exploration EXP01–EXP04 | Live | Partial: simulated clock, multi-step causal chain and valid multi-NPC contributions unproven | E0064–E0067 |
| RX-EXP-02 Pilot08 (10/10 real POSTs) | Live | 10/10 POSTs, 0 retries, 0 redirects, 10 authority commits, pause/reopen passed, dual-chain replay passed | E0206–E0208, E0212, E0214 |
| RX-EXP-03 Pilot08 canary | Live (not counted) | Stopped after one step, `INVALID_SCHEMA`, `real_model_calls=0`, `external_requests=0` | E0226 |

Pilot08 was the only completed real multi-NPC research batch, but
**covers only G1 multi-NPC exploration**. Its causal sensitivity record
contains `npc_b_tick0_used_actual_request_state=false`, insufficient to
change G3 H3 (E0212, E0129).

## 2. G2: cognition isolation and propagation (RQ2)

| Experiment | Type | Result scope | Evidence |
| --- | --- | --- | --- |
| RX-EXP-04 C5S four cells (archive/mirror × mind on/off) | Live | All four have requests/responses/decisions/ledgers/world stores; limited cells usable | E0070–E0089 |
| RX-EXP-05 C4D isomorphic scoring comparison (REPAIRED2) | Live | Two request paths + scoring comparison; exploratory, not constructed to SEM-02 requirements | E0098–E0102 |
| RX-EXP-06 Other G2 semantic bridge batches | Inventory | No file-by-file evidence collection | — |

## 3. G3: free intervention and causality (RQ3)

| Experiment | Type | Result scope | Evidence |
| --- | --- | --- | --- |
| RX-EXP-07 G3-C0 offline gate (help / block / control) | Offline | Zero-POST witness and expected/actual comparison | E0090–E0095 |
| RX-EXP-08 G3-C1R2 live batch | Live | HTTP 200 + empty content + `finish_reason=length` | E0061, E0062 |
| RX-EXP-09 G3-C1R3 / 004 live batch | Live | Same as above; failed closed | E0129 |
| RX-EXP-10 G3-C1R4 / 005 live batch | Live | HTTP 200 with invalid provider response schema → `INVALID_PROVIDER_RESPONSE` | E0063, E0130, E0127 |

Independent adjudication records G3 H3 as `G3_REAL_H3_UNPROVEN`,
`R1_GO_NOT_MET` (E0129). The two failure boundaries involved neither retry
nor automatic continuation to the next batch, as expected for fail-closed
behavior.

The prospective [matched product causal-loop preflight](matched-product-causal-loop.md)
is separate from these historical fixtures and does not authorize a live run.

## 4. Licensing and managed transfer (E10 / E11 / WP5)

| Experiment | Type | Result scope | Evidence |
| --- | --- | --- | --- |
| RX-EXP-11 E10 managed-transfer CLI black-box processes | Local real processes | Six stages exit 0; one negative case failed as expected | E0133 |
| RX-EXP-12 E11 license review | Static | 47 COVERED / 1 wasm-only / 0 unresolved | E0134, E0139 |
| RX-EXP-13 WP5C fault injection all-target | Local | Six legacy `process_crash` cases returned 101 (preserved by contract, not root-caused) | E0169, E0171 |

## 5. Engineering test baseline

| Experiment | Type | Result scope | Evidence |
| --- | --- | --- | --- |
| RX-EXP-14 Product-library test baseline | Local | Historical rounds recorded 13 `study_runner` fixture failures; closeout measured zero failures | E0192, E0198 |

Historical counts are not the current baseline. See the two measured feature
configurations in [build and test](../../docs/development/build-and-test.md).

## 6. Cache-specific experiments

| Run | Response samples | Provider-reported cached tokens / input tokens | Weighted hit rate |
| --- | ---: | ---: | ---: |
| Initial three-part requests (E0180, E0183) | 51 | 157,568 / 693,517 | 22.72% |
| Append-only history v6 (E0187) | 127 | 1,697,536 / 2,250,955 | 75.41% |
| Append-only history without repeated projection (E0187, E0189) | 125 | 1,497,344 / 2,101,389 | 71.25% |
| 2026-12-01 Phase 1.1 product validation | 22 | 2,304 / 9,453 | 24.37% |
| 2026-12-01 initial formal engineering single-round validation | 5 | 0 / 1,848 | 0% |
| 2026-12-01 compatibility-fix candidate, standard layout | 5 | 512 / 1,848 | 27.71% |
| 2026-12-01 compatibility-fix candidate, WorkBuddy-compatible layout | 34 | 161,536 / 240,819 | 67.08% |
| 2026-12-01 final release, standard layout before midnight | 5 | 640 / 1,848 | 34.63% |
| 2026-12-01 final release, WorkBuddy-compatible layout | 35 | 179,840 / 251,541 | 71.50% |
| 2026-12-02 final release, standard layout after midnight | 33 | 156,928 / 238,536 | 65.79% |

ActorIntent subsets for initial and v6 runs were 24.66% and 78.92%;
weighted totals are above. All 22 Phase 1.1 responses were HTTP 200 but
failed JSON parsing; the flow did not reach MindInterpreter or produce NPC
world commits. The formal project subsequently completed a no-player-input
round: all five responses failed JSON parsing and replay stopped at seven
seed events. The two December 1 runs differ from old long sessions in role
coverage and history growth.

In the old cache closeout and Phase 1.1 retest, npc-a's first ActorIntent
request body was 23,703 bytes, SHA-256
0bf1ba0e63ebd04776d77b8dfb1f66a07f7040634671357849844ce100b71fbb.
The historical successful sample reported 6,281 input tokens; Phase 1.1
reported 373.

Raw HTTP resend at the same WorkBuddy endpoint also reported 373 input tokens
and prose. Merging system messages and adding response_format reproduced it.
A comparison placed 800 short tokens and a fixed marker in system, developer
or user messages. The first two both counted 45 input tokens and omitted the
marker. User content counted 1,654 and returned the marker. Sending the actual
request segments in original order as user messages restored the count to
6,306 and returned a valid decision. The WorkBuddy panel showed 1.11.11-panel,
passthrough. This version's handler replaces system/developer during downgrade
until midnight the next day, Shanghai time. After 01:40 on December 2, under
the same gateway process and configuration, the byte-identical long system
probe recovered from 45 to 1,629 input tokens and returned the marker. The
identical first ActorIntent request recovered from 373 to the historical
6,281 and returned JSON twice consecutively. The cross-midnight comparison
matches the downgrade branch's behavior. Initial trigger logs and gateway
outbound bodies remain missing; the initial trigger is unconfirmed and a
concurrent upstream policy change cannot be ruled out.

The compatibility-fix candidate committed 15 NPC decisions, 15 mind updates
and one player model decision after three rounds. Final-release compatibility
verification received 35 responses, 34 parseable, committing 15 NPC decisions
and 15 mind updates; one player response was rejected. After midnight, three
standard-layout rounds yielded 33 parseable responses, 15 NPC decisions,
15 receipt-bound mind updates and one player model decision committed.
Two mind validations triggered controlled retries and then committed. Mainline
and derived branch both replayed to event 37 with zero real calls. A separate
max_calls=1 check confirmed one send across restart; missing configuration
and child reuse of parent approval were rejected.

Compatibility-fix candidate first round: 45,312 / 53,196 (85.18%). The
remaining two rounds and player request together: 116,224 / 187,623
(61.95%). Prior diagnostics and compatibility runs had warmed some prefixes.
Different history lengths, role shares and cache warmth limit direct
comparison with v6. Counts are provider-reported. Local archive ID for
original sessions and HTTP comparisons: RW-R1-CLOSEOUT-LIVE-RECHECK-20261201.

## 7. G4: long-term personality (RQ4)

| Experiment | Type | Result scope | Evidence |
| --- | --- | --- | --- |
| RX-EXP-19 G4 personality study | **Not run** | No real batch, second model, blind assessment or statistical measurement | E0032, E0168 |

The formal demo verifies that NPC mind updates can commit, be read after
restart and be loaded into the next private context by actor and source
receipt. Existing study materials, execution, blind-assessment data and
analysis entry points support future long-term experiments. Offline fixtures
use fixed decisions and cannot test whether experience produces attributable
behavioral changes in the same actor after long intervals or in new settings.
G4 still lacks a real comparison batch, second model, blind assessment and
statistical power evidence. Closeout cannot determine the architecture's
capability ceiling.

## 8. Failed experiments

Five failure classes in the ledger; four were not root-caused:

1. G3-C1R2 / C1R3: HTTP 200 + empty content (provider-side truncation).
2. G3-C1R4: HTTP 200 + invalid schema.
3. Pilot08 canary: `INVALID_SCHEMA`, zero external calls.
4. `study_runner` fixture: `INVALID_PROVIDER_RESPONSE` (historical rounds).
5. Six legacy `process_crash` cases: `SOURCE_FILE_FAMILY_UNCERTAIN`
   (preserved by contract).

None of these failures was hidden by rerunning to obtain a pass.

## 9. Unregistered or outstanding experiments

- SEM-01…05: all not run (E0119).
- All G4 categories: not run.
- Joint managed-transfer and product-layer scenario: not run (the chains
  never coexisted historically; see [history](../history/README.md)).
- Concurrent multi-device writes: neither experiment nor commitment.

For current decisions and prospective work see the [development
roadmap](../roadmap.md), [causal-loop card](causal-loop-acceptance.md)
and [player-value card](cross-session-player-value.md).
