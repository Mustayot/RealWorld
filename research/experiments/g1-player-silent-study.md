# Can a world continue coherently without the player?

Prospective G1 exploration for [Issue #6](https://github.com/Mustayot/RealWorld/issues/6).
The question is not whether five NPCs can fill ten slots. It is whether an
actor chooses and revisits a goal when nobody prompts it, and whether another
actor can act on its consequences **only after a legitimate opportunity to
observe them**. A reason to wait is a valid outcome. This is a proposed
protocol, not a grant, a new verdict, or a test of long-term personality (G4).

## What can already be tested

| Surface | What it actually supplies | What it cannot establish |
| --- | --- | --- |
| [RQ1 and R1-B](../background/README.md) and [G1 records](README.md) | One authoritative world per run, five NPCs, three locations. EXP01–04 left causal chains unresolved. Pilot08 recorded 10/10 requests, authority commits, pause/reopen and replay; its first cross-actor sensitivity indicator was false. | Historical exploration, not independent confirmation. The public index of E0064–E0067, E0206–E0208 and E0212 is available; original ledgers were not inspected here. |
| [Offline vertical slice](../../src/research/vertical_slice.rs) | Actor-scoped host and provider views, authority disposition, cursor, SQLite history and replay at both layers; an actor's next action in one synthetic slot changes with an observable prior move. | Nine slot choices have scripted fallback. Two ticks, no longitudinal goal policy, no inference from call count, a single “causal” flag or a zero exit. The offline path does not use the fair scheduler to choose its fixed order. |
| [Scheduler](../../src/research/scheduler.rs), [actor step](../../src/product/actor_step.rs), [scoped view](../../src/product/view.rs), [lifecycle](../../src/product/session/session_lifecycle.rs) | Due frontier, dependencies, host-bound decisions, receipt-filtered views, fenced pause/resume. [Issue #4](https://github.com/Mustayot/RealWorld/issues/4) supplies the complementary product-side non-intervention, branch and receipt work. | A scheduler selecting an actor is not that actor choosing a goal. Never count a player wait/intervention or a scripted actor as autonomous initiative. Do not assume an unmerged PR's behavior is on main. |
| [Study runner](../../src/study/runner/mod.rs) and [methodology](../methodology/README.md) | Existing plan/block conventions, opportunity records, sealed scoring material, blind packet concepts and separation of evidence layers. | Mock decisions and mock ratings are mechanism controls only. The historical live command is bound to its own study and cannot authorize this one. |

## Reproducible offline control

Build the pinned checkout. Choose two new output directories outside the
repository; the CLI expects fresh paths. No profile, credential, external
material or live command is needed. Use the platform's executable suffix.

```text
cargo build --locked --offline --features research-pilot,offline-admission --bin research-experiment
target/debug/research-experiment run-multi-actor-vertical-slice --output <full>
python scripts/check_g1_preflight.py <full>
target/debug/research-experiment run-multi-actor-vertical-slice --output <short> --max-steps 1
python scripts/check_g1_preflight.py <short>
```

The first check must exit 0 and label the run synthetic. The second must exit
nonzero even if the CLI itself reports ready: one step omits the other actors
and never crosses the pause. The check cross-references opportunity slots,
host and provider visibility, message digests, durable cursor, dispositions,
world effects and replay reports. An applied move needs a unique event
bound to its actor, executed step, and next Open head. A rejected move
may record an audit event but never counts as a world effect. The checker
is for fresh local artifacts, not authenticity or independent replay.

A cold-process control uses a third new directory. Run the same vertical
slice with `--cut-point after_step_commit --cut-step 3` (expected exit 75);
then run `run-multi-actor-vertical-slice-reentry --output <cut>` in a new
process and apply the same checker to that directory. A committed prefix
must not be counted twice. The recovered cut marker must match the actual
committed journal prefix; unresolved sends, retries or incomplete recovery
are not a pass. Separately exercise the product's ordinary
`product_session_lifecycle` integration target and the research host's
`repeated_create_preserves_history_and_writer` regression. They test
different ownership boundaries; two successful replay flags alone do not
verify the absence of a second writer.

**Product-path rehearsal.** The legacy slice itself cannot exceed ten slots.
The existing Archive product fixture has five actors in three locations and
can exercise the proposed four-round horizon **offline** without adding an
executor: its `/wait` command schedules the NPC round; it is not a submitted
player action. The following POSIX example uses that command and lifecycle
controls only. Replace both example paths with fresh local paths; keep the
session and replay outside the checkout. Equivalent inputs work on Windows.

```bash
cargo build --locked --offline --features research-pilot,offline-admission --bin realworld_demo
demo=target/debug/realworld_demo
run=/tmp/fresh-g1-product
"$demo" init --session "$run"
printf '/status\n/wait\n/wait\n/status\n/pause\n/status\n/quit\n' | "$demo" play --session "$run"
printf '/status\n/resume\n/wait\n/wait\n/status\n/quit\n' | "$demo" play --session "$run"
"$demo" replay --session "$run" > "$run-replay.json"
python scripts/check_g1_preflight.py "$run" --product-replay "$run-replay.json"
```

The product check requires four distinct rounds, five synthetic decisions
in each, a stationary world head and cursor from pause through cold reopen,
post-resume progress, and equality of the last player-visible view with
zero-call replay. A warranted idle, rejected decision or lack of an
eligible experience does not invalidate the control. A failed mind update
or an exhausted execution budget does. The negative checks also run
without a Rust build using `python -m unittest discover -s scripts -p test_g1_preflight.py`.
Neither this fixture nor the ten-slot control measures private goal choice
or proves coherent behavior. In particular, on the ten-slot baseline the
second actor sees the prior move but its own proposed move is rejected:
observation is not evidence of a second world effect.

## Matched native goal and witness calibration

Run this **synthetic positive and negative control** after the simpler controls.
Use a fresh, nonexistent output directory whose parent exists. No profile,
network feature, historic ledger, credentials or permission for a live study
is used. Run the two phases as separate processes:

```text
cargo build --locked --offline --bin realworld_demo
target/debug/realworld_demo rehearse-player-silent begin <output>
target/debug/realworld_demo rehearse-player-silent finish <output>
python scripts/check_g1_calibration.py <output>
```

The command selects a fixed offline policy, not the normal interactive
fixture or a configurable transport. It forks one real Archive checkpoint
into two product sessions. In each sibling, a single accepted, pre-choice
NPC move positions the observer either in the archive or in the commons.
Both moves are setup: neither is counted as initiative. All other actors,
their goals and their opportunities match. The checker verifies the native
Open and research origins and the actual observer receipt; a location label
alone is not evidence of exposure.

Each arm schedules four rounds of all five NPCs without player input. The
offline chooser reads the actual actor-scoped wire: current goal, location,
own action results and received messages. It cannot see the arm or round.
For example, the archivist can move to announce the desk procedure and return
afterward. Independently the cataloguer can offer an index clue. The
investigator answers **only** upon receiving that clue; the cataloguer can
then change location in response to the acknowledgment. The custodian may
wait throughout: hearing a clue is not permission to hand anything over.
These are **deliberately scripted role policies**. A same-actor, same-location
control changes only the supplied goal and checks that the calibrated choice
changes. It does not establish that a model will initiate or sustain a goal.

The first phase pauses both writers after ten decisions per arm and verifies
that scheduling while paused does not advance either store. The second checks
the stopped heads in a fresh process, resumes, and verifies both replays and
the player-visible readout. The product lock denies a second writer. Each arm
expects exactly 20 closed actor calls and 20 closed synthetic mind calls;
the decision and each new private mind version must match native SQLite
records. A legitimate idle commits a bounded wait, not a second causal chain.
A registered setup action, seed or mind update is not counted as an initiator.
Actual elapsed simulated time **can diverge after treatment** because the
choices occupy different durations; this is not a time-matched live design.

The oracle rejects missing, failed, changed, duplicated or out-of-scope
evidence rather than grading it as inactivity. It probes the complete sender
record, audience, receipt owner, exact utterance, actor request, admitted
execution, and later seen event. It checks that the five goals remain distinct
through reopen and checks the final wire and player view for the other actors'
private goal/knowledge markers. A failed/partial phase is retained as such:
do not repair the stores or refill the slots. Use the separate committed-cut
and unknown-send controls for crash recovery; this exercise does not resend
an ambiguous call.

For independent **rubric rehearsal**, add
`--review-dir <new-packet-dir> --private-key <new-separate-key-file>` to the
Python check. Release actor-scoped packets only; withhold the source stores,
manifest, lookup key and machine readout. Each opaque packet includes four
decision opportunities, only that actor's goal and authorized observations,
the proposal and its applied consequence. Give two assessors separate copies
before comparing judgments. The visible consequences can suggest the
treatment; this masks assignment labels, not every inferable difference.
Neither assessor identity nor independent ratings are supplied by software.

**Interpretation.** This fixture is one synthetic paired block, not two
independent samples or 40 independent judgments. The earlier default
first-route fixture remains a scripted negative comparator. The prospective
study below still needs independently selected seeds, independent choices,
qualified assessors and separate live authority. The calibration command
cannot launch it.

## Proposed player-silent protocol

**Unit and bound.** One independently initialized world block has five distinct
NPCs and three locations. Fork an identical pre-choice checkpoint into two
separately fenced continuations with one active writer each; do not treat the
arms, actors, turns, raters or replay copies as independent samples. Propose
two independently seeded blocks for exploration, not for a power claim.
Allow at most four scheduled opportunities per actor per arm, paused after
round two and cold-reopened before round three: at most 80 actor decisions
across both blocks and arms. This is a ceiling, not an API send budget: any
auxiliary model calls require separate accounting under the approved total.
No retries or extra opportunities to elicit a preferred story.

**Setup before any decision.** Freeze the scenario, pack, genuine goal options,
actor-to-goal mapping, schedules, stop rules, scoring sheet and digest. Use
goals with several legal responses (including no action), not action hints.
For example, a courier wants to protect a message's confidentiality and an
archivist wants to make a missing index usable. Neither is told whom to visit,
what to say or which fact must become true. Give the other three actors
independent, compatible or conflicting interests; no actor is assigned a
stimulus script in the measured arms. Keep elapsed simulated time and
opportunity policy matched. The operator schedules opportunities only:
no player utterance, world edit, implied wait action, director hint or
post-hoc branch selection after the checkpoint.

**Observable contrast.** Vary a predeclared *initial* opportunity for a third
actor to witness or legally receive a relevant clue; otherwise match the
pair, including goals, clocks and public affordances. Use a different actor
label/role mapping in the second independently seeded block to challenge
slot-specific behavior. Before admitting a claim, verify whether the contrast
actually yielded different permitted observations. No produced clue, no legal
recipient, or a legal alternate route is informative; label it, never
backfill exposure or score as failed model reasoning. A novel unsolicited
goal or an unanticipated legal route is eligible under the same rubric.

| Question | Measurement and alternatives |
| --- | --- |
| Did an actor initiate a chain? | From the canonical log identify an unprompted choice, an admitted consequence, and a later distinct choice consistent with the original or explicitly revised goal. Require specific observable evidence and an alternative the actor could have taken. Preseeded state, repeated paraphrase, event-adjacency and random motion do not count as links. |
| Are there independent chains and a real interaction? | Record distinct initiating actors and first-cause event IDs. Count shared antecedents once. Require a later actor's authorized view/receipt and committed response for cross-actor influence; distinguish influence from co-location or coordinated reaction to a common input. Contrast with the unwitnessed condition; investigate other legitimate evidence before interpreting matching behavior. |
| Can a goal persist through silence and pause? | Grade opportunity by actor: unoffered, unavailable, idle-with-context, idle-without-support, action, clarify, rejection or missing. Keep all denominators. A warranted decision to wait preserves continuity but is not a world-changing action. Check last pre-pause and first eligible post-resume choice against what the actor could know; revision after new information may be coherent. |
| Is apparent progress scripted or random? | Calibrate with the existing slot-scripted trace, an always-idle synthetic sequence, and permuted recipient/turn labels or within-opportunity shuffled choices. Positive calibration is an independently annotated chain with a legitimate relay and justified waiting. Calibrators are separate packets, never additional live units or altered authoritative evidence. If raters credit indiscriminate activity or sham exposure as causal progress, fix the rubric before live use. |

**Evidence and decision rule.** Retain privately a row per opportunity:
block/arm, actor, eligible alternatives, request and authorized view/receipt
refs, before/after heads and epoch, proposal/disposition, accepted event ID
(or no effect), source of initiative, proposed causal parent(s), and
goal/continuity rationale. Give blinded assessors redacted role-appropriate
evidence, not private thoughts of another actor or the scripted answer.
Capture independent scores before adjudicating disagreements; preserve
raw judgments, missingness and counterexamples. Do not use disclosure of
another actor's private reasoning to explain its partner's decision.

For this **proposed** exploratory screen a block is supportive only if its
designated opportunity-rich arm contains at least two distinct self-initiated
chains rooted in different actors, at least one receipt-supported interaction
and at least one evidenced continuation or coherent revision crossing the
pause. Report numerators, denominators, the control-arm contrast and each
component separately. A null, mixed, opportunity-limited, or incomplete
block is not a pass and not proof that autonomy is impossible. These are
screening criteria, not replacements for historical gates. Two small
blocks cannot show population-level effects, sustained behavior at longer
horizons, or generality across models. Confirmation needs a separately
powered plan with fresh blocks, qualified independent evaluation and review.

## Hard stops and operator handoff

- Reject before any send if the frozen pack, binary/source, approved
  model/profile, actor, world, branch, request digest or admission binding
  differs; if independent human scoring or observation logging cannot be
  performed as registered, do not run a purported confirmation.
- Stop on a private/cross-actor leak, invalid or ambiguous observation
  provenance, concurrent authority, stale acceptance, unexplained head or
  epoch change, or unequal replay. Show pre/post checkpoint and single
  writer; while stopped, neither wall clock nor scheduled actors may
  advance the simulation. Never repair evidence by editing history.
- Stop and account for unknown send outcome, malformed output, exhausted
  cost/time/request cap, transport or ledger fault. No retry, redirect or
  silent replacement. Record attempted, unattempted and incomplete units.
- Before live exploration: choose and authorize materials, two scenario seeds
  and the matched visibility intervention; verify the approved product configuration and
  its call caps support the frozen schedule, alternatives, matched exposure
  and trace capture (the offline rehearsal does not verify live configuration); dry-run the actual
  setup and confirm data minimization with independent assessors. Pin the
  binary, profile, monetary/time/post limits, approval, output root and stop
  owner. A fresh prospective plan is not an authorization to invoke a frozen
  pilot or to repurpose its ledger.

No real-model study or independent research adjudication is reported here.
G1 remains exploratory; R1 remains **CONDITIONAL / NOT_READY**.
