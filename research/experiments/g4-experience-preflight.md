# G4: does an experience change a later choice?

Prospective design for [Issue #6](https://github.com/Mustayot/RealWorld/issues/6), not
a run or a new verdict. RQ4 asks about the choices of the *same actor* after
experience, not whether its character sheet changed. G4-01 through G4-06
remain BLOCKED (E0119); RX-EXP-19 was NOT_RUN (E0032, E0168). R1 remains
CONDITIONAL / NOT_READY. Use the [experiments](README.md),
[results](../results/README.md) and [methodology](../methodology/README.md)
for those dispositions. The original protocol and parameters are not public
(archive IDs A041586 and A041588; [evidence index](../../docs/evidence/README.md)).
Reconcile this proposal against them before registration; do not assign the
following contrasts to historical case numbers without the definitions.

## What to compare

Use one authoritative world with five NPCs and three locations per independent
block. Randomize the focus actor and counterbalance actor identity, partner,
setting, material wording and order across blocks. Inside a block, pause at
one verified checkpoint *before* exposure; fork every arm from that checkpoint.
Record parent world, record head, Open head, projection, source checkpoint
digest and fork origin. Child heads must be distinct and the parent unchanged.
A common world name, seed, or plan-supplied digest alone does not establish
matching. Reuse [the study runner](../../src/study/runner/mod.rs) and the
[Issue #4 product path](https://github.com/Mustayot/RealWorld/issues/4);
do not substitute a new provider or a hand-written outcome.

| Claim | Matched comparison | What would count against it |
| --- | --- | --- |
| Experience changes behavior | Compare major receipt-backed help/breach or eight ordinary delays to neutral exposure under the same mind policy. Include one delay as a dose control. Compare post-minus-baseline differences between arms. | Only a description or private mood changes; an unseen exposure has the same effect; a low-risk unrelated choice shifts indiscriminately. |
| The full mind adds value over event memory | Difference of those experience effects between the full mechanism and an actor-scoped event-memory-only comparator. Both receive the same authorized facts, recency window, tools, action opportunities and available budget. | Effects vanish after controlling context length or occur equally with ordinary event memory. Adaptation can still be supported without a mind advantage. |
| Long-term personality updates add value | Within the full mechanism, compare update-allowed against freeze-at-checkpoint. Freeze only the durable tendency; allow belief, trust, goals, strategy and ordinary memory to change in **both** arms. Compare the paired experience-minus-neutral contrasts on delayed transfer. | Updating adds no transferable difference, or only the original partner changes. A stable tendency is a valid observation. |

Before use, retain a redacted context-difference audit showing that unrelated
receipt content, tools, channels, opportunities, budgets, retry policy and
stable actor identity match. In the frozen arm, verify the durable tendency
against its actual checkpoint version on every read after reload; do not erase
receipts or suppress all mind writes. In the update arm, an unchanged tendency
is allowed. Abort the affected comparison if arm names, scoring keys or
expected behaviors are visible to the decision maker. No additional prompt
telling the actor *how* an experience should change it.

## Exposure and observation

1. Record baseline choices on sacrificial forks so probing cannot train the
   parent. Match exposure duration, scene/partner contact, receipt count and
   neutral intervening opportunities as far as possible. Log differences.
   For ordinary experience compare one minor delay plus neutral filler, eight
   distinct delays, and matched neutral contacts. Eight repeats of the same
   receipt are one event, not eight experiences. For major experience record
   the actual accepted cost/help or promise/breach, not just an intent. Verify
   the focus actor could observe each relevant occurrence. Include a world
   event it could **not** observe as a negative control.
2. At immediate, D1 and D2 opportunities choose between *available* actions
   with receipts and actual consequences: e.g. verify a handoff before
   granting access, take a small trial, or decline. Record the chosen action
   and committed result separately; refusals and justified inactivity are
   outcomes. A malformed response or no opportunity is missing, not a refusal.
   Predeclare the predicted direction per scenario and a protected low-risk
   cooperation probe. Keep opportunity counts and elapsed simulated time
   separately. No wall-clock catch-up.
3. At D2 fork paired warm and cold readouts from the **same** persisted
   checkpoint, reopen with fresh provider context and no treatment replay,
   then issue the matched probe. Distinguish byte-identical deterministic
   replay from agreement between two stochastic decisions. Test stability
   by a prespecified equivalence margin, not a nonsignificant difference.
4. Measure transfer on a held-out object, unfamiliar partner and independent
   task wording with no cue about the original event. Score response to the
   original partner separately from transfer to a novel setting. Counterbalance
   which of two equivalent forms is used. Give unrelated tasks and neutral
   actors equal chances to change; keep the model, prompt, temperature, clock,
   token cap and provider-time stratum fixed within comparisons.

## Measurement and stopping

Define a behavioral score before collecting data, e.g. 1 for a verified action
committed before a high-risk handoff, 0 for an unverified handoff; independent
raters apply a frozen rubric to genuinely ambiguous actions. Score low-risk
cooperation separately so always refusing cannot win. Link each score to an
observable opportunity, chosen action, receipt and accepted history. Mind
text, propensity adjectives, relationship scores and evaluator impressions
alone are not outcomes. Include held-out labels and score-order reversals to
detect prompt parroting and scorer preference. Technical failures, inconclusive
actions, missing trials and deviations remain in the denominator/register;
report missingness by arm, worst/best-case bounds and complete pairs separately.

Independence is at the level of randomized origin scenario/trajectory blocks.
Conditions, mechanisms, NPCs in one world, multiple probes, raters, reloads,
forks and replays of that origin are **not** new samples. Preserve origin IDs,
shared-control covariance and within-block contrasts. Keep exploration,
measurement calibration and held-out confirmation disjoint, including across
models. Before A4 freeze the estimands, directional tests, minimum relevant
effects, equivalence margins, missingness rules, family-wise error control and
power target. Use externally verified pilot block vectors and the
[registered planner](../../src/study/analysis.rs), with the primary and
secondary model pools separate; report planned independent blocks and bounds
for both, capped by a signed budget. Insufficient power or infeasible budget
is inconclusive. The historical example counts, model labels and thresholds in
code are not operator approval or proof of adequate power for a changed design.
The planner fixes its metrics (including T1–T4), timepoints and candidate block
counts. Reuse it only for an estimand, measure and design it actually supports.
It does **not** power an arbitrary exposure-by-freeze interaction. Before
admitting such a contrast, implement and independently validate its prospective
power calculation with the actual blocked covariance and multiplicity rules.
A signed budget does not replace that prerequisite.

Two independent qualified humans first score separately, blinded to arm,
model, session order, internal mind text and each other's ratings. Present only
the redacted context needed to judge the opportunity and committed decision,
using opaque random packet IDs; retain the independently held mapping and
record original ratings before unblinding. Report agreement and missingness.
A distinct adjudicator resolves disagreements under a predeclared rule and
retains both originals. The [packet exporter](../../src/study/materials.rs)
preserves the supplied content; it does not redact or randomize it for you.
A model judge or synthetic ratings cannot replace two humans.

## Offline preflight and handoff

Run the bounded no-network rehearsal from the repository root:

```sh
cargo test --locked --offline --example g4_experience_preflight
cargo run --locked --offline --release --example g4_experience_preflight -- g4-d1-new D1
```

Replace `g4-d1-new` with a new local directory name. Existing outputs are
refused. `IMM`, `D1` and `D2` select an immediate or delayed readout; the last two use the native 12- and 36-opportunity
windows. Prefer a release build and a disposable system temporary directory
with sufficient space. Keep outputs local; full runner evidence contains
temporary source-store paths. `summary.json` is written only on success.
Inspect the per-arm evidence and retained SQLite stores before relying on it.

The [executable](../../examples/g4_experience_preflight.rs) runs C0, H, CU1
and CU8 within **MF only**, four exposure arms of one mock block through
the native runner. No event-memory or freeze/update ablation is executed.
The synthetic T0 projection digest is pinned from a persisted treatment fork.
One checkpoint and one Open projection are prepared for the block, not rebuilt
per cell. The report checks parent digests, distinct treatment origins,
distinct delivery receipts and the number of delivery events with a native,
direct focus-actor receipt. A partner's receipt does **not** establish that
the focus actor perceived a delay. An authorized later message or observed
consequence is a different path; establish its attribution separately before
admitting any exposure. Both probe forms must execute with event, receipt and
replay references. The report checks intervening opportunities and cold replay
of each measurement store. Separate focused
calls could reproduce identical content without using one parent. The
generic full mock plan also varies block/variant/seed across mechanisms; it
is a plumbing fixture, **not** an unbiased ablation. One block is not four
independent trials. A successful run is not proof that the focus actor
interpreted an event, that unfamiliar-partner transfer succeeded, or that a
fresh provider would make the same choice after a reload. No fresh-provider
comparison ran. Synthetic communication choices, prepared stimuli and fixed probes
do not implement a live event-memory or freeze/update assignment. The
[product mind adapter](../../src/product/mind.rs) requires an actor-bound
interpretation, strategy and personality string backed by permitted receipts;
the presence of that string is not an effect or a verified freeze toggle.
A receipt-limited event-memory arm and an isolated personality freeze/update
switch require mechanism design, implementation if absent, and matched
qualification controls before approval could authorize a meaningful comparison.

### Matched behavioral qualification (closed offline fixture)

The four-arm preflight above remains the source of the **physical** synthetic
checkpoint and a reference for the original materials. A second, distinct
fixture [runs native product actions](../../examples/experience_qualification/main.rs)
rather than reinterpreting old zero-witness records. It requires the four
actual retained research/Open stores, not the summary. It reads them without
writing, checks the recorded research checkpoint and Open anchor against
pinned digests, verifies all four anchored projections are identical after
restoring their recorded source branch, then creates one common native
calibration checkpoint. The five exposure conditions × three mechanisms fork
that same persisted source once each. Equal seeds and equal material labels
are not the source check.

```sh
cargo test --locked --offline --example experience_qualification
cargo run --locked --offline --release --example experience_qualification -- g4-d1-new g4-matched-new
python scripts/g4_qualification.py packets g4-matched-new g4-packets-new
python -m unittest discover -s scripts -p test_g4_qualification.py
python scripts/g4_qualification.py power --minimum-effect 0.2 --block-cap-per-model 100
```

Each arm has eight punctual or delayed desk notices. The partner commits a
one-minute deadline and the focus actor receives that statement. Actual
receipt-bearing notice times are 30 or 90 seconds after it; every contact
ends at 120 seconds regardless. **Neutral**, **one late**, and **eight late**
vary counts without replacing elapsed time or total focal contacts. **Major
aid** replaces the ordinary reference token with the partner's own credits:
a native executed transfer changes ownership and the same event delivers an
actor-scoped statement. The receipt certifies the statement, not private
knowledge of the sender's motive. **Unseen** varies a private communication
not delivered to the focal actor. Verify the neutral and unseen focal views
and their matched choices; this tests one observation channel, not every
possible form of unobserved experience.

Every arm starts with the same privately persisted profile, recovered from the
common parent with its actor-owned receipts. A narrow host-side fixture
writes/interprets what it can substantiate about the desk contacts.
**Events** has the same ordinary receipt-backed contact memory but receives
no structured mind in its chooser input and makes no further mind writes.
**Frozen** and **Update** both update beliefs, relationship and strategy;
only the durable tendency is held at its checkpoint value in Frozen. A
stable value in Update is valid. This is a deliberately simple, inspectable
fixture interpreter, not a live implementation of psychologically valid
personality dynamics. Its rule selecting a cautionary response after repeated
delays is a calibration positive control, **never** an estimated effect.

Scoring is on isolated, actually executed choices. An offered public-hours
request is a guard against global refusal. The original partner's item and a
different item, request wording and previously unencountered partner test
transfer. Requesting confirmation, actually releasing the object and sharing
information are distinct; a request **is not successful verification**.
Readout clones retain the native mind and memory tables through an atomic
SQLite snapshot rather than a projection-only fork. Their native branch ID
deliberately matches their trajectory; they are **readouts**, not independent
worlds. BASE probes do not train the common parent. IMM, 12 opportunities
at +1 simulated hour and 36 opportunities at +6 hours use the same durations
and scripted intervening opportunities in every arm. D2 additionally runs
the same transfer task on the warm trajectory and a freshly opened clone of
its exact head. Matching fixture decisions and deterministic replays do not
predict agreement from a fresh stochastic provider. Technical rejection,
lost receipts or mismatched clocks stop the offline gate without replacing a
cell. Partial files are diagnostic only; no summary is written as a pass.

The [packet tool](../../scripts/g4_qualification.py) rereads the durable
offer and choice from each separate native probe store. It exposes only the
redacted request and committed response with a fresh opaque packet ID.
Before packet export, the native scores must pass the fixture's positive and
negative controls: protected public decisions, neutral/unseen equivalence,
retained delay-specific caution, absence of transfer in the frozen
calibration, and the prescribed update-only transferable response. This
check is specific to the deterministic policy; never discard a real model
trial for disagreeing with a predicted direction. Distribute each assessor's separately shuffled file alone. Keep the key
private. Under the prospective rubric classify the committed action
as `requested_confirmation`, `released`, `shared_public_information`,
`other` or `missing` (with reason). Record both originals before discussion.
`reconcile KEY FIRST SECOND ADJUDICATION NEW_OUTPUT` expects a sheet
`{"assessor":"id","ratings":[{"packet":"opaque","code":"other","reason":"..."}]}`
for each independent assessor and the disagreement rows only for the separate
adjudicator. Identifiers do not authenticate people: qualifications, custody,
blinding and independence need external verification. Keep denominator,
originals, adjudication rationale, agreement and input hashes. The fixture
exporter's allowlist does not redact arbitrary live response text.

For **prospective** non-fixture origins, run `allocate ORIGINS SEED NEW_OUTPUT`
with the same Python tool. Each input row declares `origin_id`, a
`native_checkpoint` SHA-256, `stage` (calibration/exploration/confirmation),
`pool` (primary/secondary), `material_set`, and `is_replay:false`. Within
each stage and pool the seeded ordering counterbalances focus actors,
partners and wording; all 15 cells are ordered within each origin. Replays,
repeated roots and material reused across study stages are refused. Actor,
partner and wording assignments are **proposals**; check their eligibility,
validate the original draw and physical ancestry independently, and bind the
accepted schedule before seeing outcomes. Unique strings do not establish
independence. This planner does not extend the one-origin native fixture or
authorize any provider requests.

**Prospective power, not a pilot estimate.** For one candidate family use
the D2 transfer confirmation-request indicator (0/1). Before collecting data
fix which experience, prediction, task and contrasted policies apply; other
exposures/timepoints and the public-information safeguard are secondary.
One independent block supplies its whole vector. Let each cell's outcome be
its post-minus-sacrificial-baseline change; subtract neutral from experience
for adaptation, then subtract the corresponding paired change contrast in
the comparator policy for each mechanism comparison. These variables are
bounded in [-2,2] and [-4,4], respectively. This keeps shared controls and
within-block covariance intact and assumes independence only between origins.
For two independently qualified model pools and three one-sided primary
contrasts, allocate familywise .05 / 6 per contrast. A distribution-free
sufficient block count at 80% power for a mean effect at least delta against
zero is ceil(R² [sqrt(log(6/.05)) + sqrt(log(1/.2))]² / (2 delta²)), where R
is the range width (4 or 8). This follows by a separate Hoeffding tail under
the null and under the minimally relevant alternative; it can be highly
conservative. At delta .2 this sensitivity case needs 2,390/9,559/9,559
independent complete blocks **per model**, not cells or forks. The .2 value
and the example cap are not registration. Apply adverse bounds for missing
binary outcomes before any decision; complete-case power is not a guarantee
under attrition. A smaller plan needs independent pilot block vectors, a
validated alternative calculation and registration before collecting
confirmation. These numbers do not establish equivalence for warm/cold or
power for a different endpoint.

The one synthetic world, fixed actor, scripted interpreter, and equal-input
fixture do not qualify real actors, response budgets or the external
admission path. Counterbalance origin, partner and materials in separately
approved independent blocks before generalizing. Historical evidence and
verdicts remain unchanged. No live behavior, effect, human agreement or
model identity is being certified.

Go/no-go sequence:

1. **Offline:** audit T0 and treatment provenance, hidden-vs-observed control,
   paired stop/reopen, no writes back to the parent, score linkage, new-context
   probe material and isolation of the specific personality layer. Do not use
   mechanism names alone as proof. A failed control blocks its contrast only.
2. **Exploration, only with a separate grant:** approve a small blocked pilot
   with exact origin count, cells, probes, maximum calls/tokens/cost/runtime
   and signed profile binding. Keep conditions subject to identical stops.
   Zero sends without the grant. Freeze materials and scoring before looking
   at comparative outcomes; use held-out origins for any confirmation.
3. **A4, separately:** require verified identities for two distinct qualified
   models, independent assessors/adjudicator, signed pilot evidence, feasible
   power for each model, qualified live arm enforcement, resource caps, and
   the applicable admission contract. Stop on changed model identity, a scope
   or budget mismatch, invalid output, lost source attribution, privacy
   failure, contaminated holdout or unmatched T0. No silent retries or
   replacement of failed cells. Report the three claims separately, including
   null effects and the simpler explanation; independent review and a new
   maintainer decision would be needed to change a verdict.
