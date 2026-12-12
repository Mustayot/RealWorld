# Stage 0 evidence and readiness

This record covers [#120](https://github.com/Mustayot/RealWorld/issues/120),
[#4](https://github.com/Mustayot/RealWorld/issues/4) and
[#121](https://github.com/Mustayot/RealWorld/issues/121). Review it with
the [roadmap](../roadmap.md) and its two cards. Baseline:
[`f91e26ef01e0fd695daefbe0987b1d65f2500b20`](https://github.com/Mustayot/RealWorld/commit/f91e26ef01e0fd695daefbe0987b1d65f2500b20).
This is local prospective engineering work. No real provider received a
request. It does not change frozen authority, fixtures, or verdicts.

## Claim-to-evidence map

| Claim or requirement | Engineering witness | Interpretation and unresolved evidence |
| --- | --- | --- |
| A player may leave, and no autonomous time is advanced until intentional continuation. | CLI cold-open/replay in the two-sitting rehearsal; existing product lifecycle and cross-store regressions. | R0 TIME, EDITING-B and OBSERVATION-B (E0001, E0010), R1 E01/E07. Keyboard/focus integration and broad notification policy are not qualified. |
| Knowledge is attributed, private, and not proof of truth. | Compare the actual wire, distinct recipient receipts, private actor state and player replay. See [product controls](../../tests/product_open_semantics.rs) and [scoped view controls](../../tests/authorized_context_semantic_bridge.rs). | RQ2; bounded. A recorded statement or receipt of an utterance does not establish new possession or factual truth. Full G2 remains open. |
| A lawful transfer can change a choice after reopen. | [PR #119](https://github.com/Mustayot/RealWorld/pull/119), recipient receipts and independent cold readback in [consequence tests](../../src/product/session/consequence_tests.rs). | Tests hard-wire the return, so only the transport of an observed actionable fact and host lawfulness are verified. History cannot replace a qualified model response. |
| Different offers produce an independently distinguishable later response. | [Six-phase loopback](../../tests/support/matched_study_checks.rs) and [two sittings at the product CLI](../../tests/product_open_semantics/cross_session.rs). | Both use controlled responses. Real H3 not established. Distinguish authority rejection from a changed model proposal, and a changed proposal from what a participant understands. |
| A player has a response opportunity. | [Manual/timer CLI parity](../../tests/product_open_semantics/response_window.rs) covers new addressed speech and silent transfer. | A closed world reopens stopped and its lawful frame can be read; this is not human acknowledgment or comprehensive ambient observation. Fixed-round matched study is a separate boundary. |
| Replay must not regenerate the past. | Before/after event bytes and independent SQLite readback, provider fixture counters, stale result and recovery regressions. | R0 invariants and R1 H/E require broader independent oracle coverage. Native product forks are not managed migration. |

Historical source coverage: R0 AgentDocs requirements and decisions
(E0001/E0010), the WP0 runtime/test/parameters and G4 protocol, and the revised
R1 technical validation specification supply original design context
(E0026/E0027/E0032). They were examined as archived documents, not replayed;
no candidate numerical thresholds or old permissions have been adopted.
See [archive access](../../docs/evidence/README.md) and [research
history](../history/README.md). Later E0105/E0119 are represented here by
their published summaries and operator recovery crosswalk; this work does
not supply their restricted originals. It did not independently rerun or
re-adjudicate 004, 005, Pilot08, E10, or the archive as a whole.
[Results](../results/README.md) still govern H/P/G4/X/E.

## Reproduction

Run ordinary tests only, with no private profile or provider credentials.
The configured test responders are restricted to local loopback. They are
scripted and exercise code; they are not behavioral or human assessments.

```sh
cargo test --locked --offline --features live-model --test product_open_semantics response_window -- --nocapture
cargo test --locked --offline --features live-model --test product_open_semantics cross_session -- --nocapture
cargo test --locked --offline --features live-model --test product_configured_provider matched_study_checks -- --nocapture
cargo test --locked --offline --lib stale_product_actor_response_cannot_create_a_fresh_open_job
cargo test --locked --offline --lib paused_and_reopened_product_cannot_admit_an_old_response
python -m unittest discover -s scripts -p test_roadmap_calibration.py
```

For a fresh blind calibration, use `python scripts/roadmap_calibration.py
prepare <new-private-directory>`. Send only `packet.json` to each reader
who has not seen the key; provide the rubric in the acceptance card, not the
listed examples. Independently score the cards as `supported`,
`counterevidence`, `valid_no_effect`, `inconclusive` or `hard_stop`. Keep a
separate sheet with one `{"id":"opaque-id","rating":"..." }` per card.
The custodian runs `python scripts/roadmap_calibration.py reconcile <key>
<sheet>`. Changing the ID order does not make a known case an independent
one. The code checks complete coverage and exact results; it cannot verify
a human reviewer, reviewer independence, or custody. An independent
qualification of a **real** rubric requires unseen instances and separate
review, not a machine sanity check on these fixtures.

## Measured preparation results

Linux x86-64, Rust/Cargo 1.100.1, locked offline dependencies. The
measurements are from ordinary CLI tests against the Stage 0 candidate
based on the SHA above; not a production provider revision. The six-phase
configured harness measured 64 reserved and captured requests, all loopback;
the captured byte lengths are recovered from the durable role ledger
(`length(provider_request_bytes)`), not from transcript size or text
tokenization. Cold replay and study reporting did not add another request.

| Arm | ActorIntent calls / bytes / peak bytes | MindInterpreter calls / bytes / peak bytes |
| --- | ---: | ---: |
| Help | 12 / 309,973 / 33,002 | 10 / 207,229 / 27,602 |
| Block | 12 / 306,402 / 31,122 | 10 / 203,274 / 25,724 |
| Control | 10 / 254,629 / 29,889 | 10 / 201,329 / 24,411 |

Observed total: **1,482,836 request body bytes**, no repair in the completed
block. A separate negative/control case showed the counted shape repair
without replaying the actor action. The suite also blocked undersized caps,
missing/changed binding and replaying a consumed phase, and retained an
interrupted mind attempt. The observed byte sizes are not a bound on later
generated history or repair messages. The [native wire guard](../../src/product/wire.rs)
limits each product request body to 128 KiB; for 94 requests that is up to
11.75 MiB of bodies alone, before transport overhead and any stricter
provider bound. At the fixture's 512 requested completion-token cap, 94
reservations could request at most 48,128 completion tokens. That cap is a
fixture setting, not an approved or recommended live budget. Exact provider
tokenization, billing, quotas and latency were not measured. Include the
current provider's actual limits and independent spend control in the
private packet.

The no-timer player-value test replayed three same-origin siblings: changed
arrangement, confirmed arrangement and neutral contact. The same final cue
and unchanged visible location and inventory did not determine the answer.
A scripted actor read authorized requests and proposed three different next
offers. After each cold reopen, the admitted utterance was visible and a
separate private mind update did not contaminate the player reply wire or
view. The test locks the event prefix before submitting a free-form reply,
then verifies a new player-authored utterance and recipient receipt. Opening
while stopped and replay advanced neither the event prefix nor the fixture
transport. Each branch used two loopback requests for the choice and mind,
and one for the reply. These are not autonomous/model or participant data.
The unseen-contact and equally fluent foil conditions remain prospective;
existing privacy/retrieval controls do not certify those complete study arms.

A separate automated reviewer scored ten opaque synthetic calibration cards
before the key was opened. All ten matched after mapping qualitative
answers to the documented labels, including writer-only denial,
seeded-only verification, missing evidence and invented consent. That is a
blinded rubric dry run, **not** independent human calibration or
qualification of the eventual trial. No human participant outcome was
collected. No live model experiment was run.

## Observed response-window discrepancy

On the baseline, the new process regression reached a visible addressed
message from a manually requested step. After `/look` and one ordinary
timer interval, the loopback server had counted **3** requests rather than
**2** (the actor and its own mind). The timer path set the hold from the
frame, while generic foreground handling cleared the hold after a successful
command even when that command returned a visible frame.

Both advance paths now carry the outcome into the interactive host.
Read-only inspection, pause and fork do not release a held window. A
deliberate reply or continuation does. Explicit `/wait` still runs a whole
round; if it displayed a permitted message or delivery, the next
automatic advance waits. This is a console state correction, not a new
durable receipt protocol or an assertion about human acknowledgment.
A quiet step does not stop because of another actor's private activity.
At cold open validity depends on existing lifecycle authority and scoped
views, not the console bit. Fact corrections visible in the player's own
semantic submission have a separate regression. The current observer
contract does not grant broad ambient sight, and not every accepted fact is
a player-visible stop. No new observation or editing authority is enabled.

## Readiness and next decision

See the [request-contract and budget worksheet](offline-admission-review.md)
for the later independently pregraded offline review.

**Offline engineering candidate:** reviewable from the commands and fixture
evidence here. Request-format and budget calculations apply to the pinned
fixture/implementation only. Synthetic calibration is not an independent
human readout. Do not promote these results to research evidence.

**Untimed #4 authorization request:** **not ready** until independent readers
pass a previously unseen calibration, the selected profile and exact request
format are qualified, all arms fit a private resource/stop packet, and the
maintainer agrees that seed-only verification is not the success criterion.
The next decision is whether to approve that exact matched research design
after review, not whether to run more offline prototypes or start production.

**Timed #121 execution:** **not ready** for a live human experiment. The
CLI mechanism has focused parity coverage, not real input-start/focus
integration, powered participant evidence, reviewed masking, a verified
event-memory comparator or a qualified live causal loop. The actual native
fixture proves receipt-linked variation and a separate explicit reply with
no invented action. It does not establish that players will notice or value
the difference. Run masked offline reviewer calibration and lock the current
profile and budget for #4 first. Do not alter the larger architecture based
on these rehearsals.
