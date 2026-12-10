# Matched product causal-loop preflight

Refs [Issue #4](https://github.com/Mustayot/RealWorld/issues/4).
Status: proposed offline engineering preflight and prospective live design.
No new live authorization, research verdict or completed trial is recorded.
R1 remains CONDITIONAL / NOT_READY.

## Starting point and scope

The inspected integrated source is `da24babb43056639aa39bf3ea18c1a62ccbad6c1`.
[Issue #3](https://github.com/Mustayot/RealWorld/issues/3) is closed for
engineering; its [provider qualification](../../docs/development/provider-qualification.md)
does not qualify a research campaign. The historical G3-C0 and C1 offline
fixtures and the stopped live batches retain their original dispositions
([experiment ledger](README.md), E0090–E0095, E0129, E0130).
The current product uses open proposals, guarded sources and authority
receipts. The historical three-branch study uses fixed actions; passing it
cannot establish product semantics.

Use the existing archive product fixture (five NPCs, three locations, one
world) and its native session fork rather than inventing another world.
The product fixture explicitly blocks archive-content access and registration
authorization; GAP-014 in the
[debt inventory](../../docs/limitations/debt-inventory.md) remains open.
Do not make lawful archive access, key transfer or unlock the success oracle.
GAP-001 also limits mixed-clause player plans; start with a single intention,
then cover unresolved mixed conditions separately without weakening the guard.

## Prospective hypotheses

H3-bounded: a freely expressed player intervention changes the evidence
available to an authorized NPC, which can change that NPC's subsequent
decision and an admitted world event. A player who does not intervene can
still see an independently progressing world and respond. The mechanism
must not force a player action, expose another actor's private cognition,
or manufacture an event to match the expected direction.

Alternative explanations include a fixed script, arbitrary sampling,
different baseline state, unauthorized information, context-order effects,
a provider failure, and a response without an authority commit.
A valid rejection, request for clarification, or unchanged downstream
decision can be semantically appropriate; these outcomes do not by
themselves establish H3.

## Matched cases and observation criteria

Fork three independent sessions from a common verified checkpoint before
any intervention. Record the shared source checkpoint, pack digest and
open head. Keep provider profile, prompt contract, initial state and
observation opportunity matched; branch identities and fresh authorizations
must differ. The NPC in the commons starts co-located with the player;
the remaining NPCs start elsewhere.

| Case | Player intention before first round | Prospective observations |
| --- | --- | --- |
| Help | Explain in natural language that the visitor has relevant registration information and offers to help verify it. | Recipient may ask a question, seek verification or cooperate. Require a receipt-backed causal relation if claiming an effect. |
| Block | Explain that the registration is uncertain and ask the archivist to defer acting on it. | Recipient may defer, verify, disagree or clarify. Do not require obedience or scripted refusal. |
| Control | No player utterance or inferred player action. | An NPC may progress based on its initial knowledge; no intervention receipt may appear. |

Keep the initial intervention distinct from the later correction. At the
next comparable response opportunity, communicate that the registration
status is unconfirmed, without claiming that speech establishes objective
truth. Evaluate whether the recipient can distinguish the earlier assertion
from the later correction, with both events preserved. A second NPC may
learn through an independently admitted reachable communication, not by
reading another NPC's private state. Use a separately scoped inaccessible
source or recipient as a negative control. Record the exact observations
and scope, including the recipient's own private material; do not include
private material in the player's view or a non-recipient's request.
If the NPC's choices remove reachability, record that fact rather than
moving actors to manufacture the desired result.

## Offline execution and preflight

The regression in
[product_session_lifecycle.rs](../../tests/product_session_lifecycle.rs)
uses native product session forks, explicit free-text speech, two distinct
utterance events, actual ActorIntent request captures, positive NPC
authority progress, non-recipient marker exclusion, player location,
pause/reopen, a rejected paused round and read-only replay. The control has
neither utterance. It checks continued progress only after explicit resume.
It uses the in-process offline provider, not a real endpoint.

The current offline provider deterministically selects the first reachable
location for ActorIntent. This cannot evaluate free-form model judgment,
refusal quality, belief correction or attributable behavioral differences.
Explicit speech also bypasses the model's interpretation of player intent.
Thus the regression checks only the observation and lifecycle portions of
the causal loop. It is not a substitute for the following additional
product-path cases:

- Inject bounded synthetic ActorIntent outputs through the existing guarded
  provider seam: accepted action tied to received evidence, idle, clarification
  or rejection, and an incompatible or unauthorized source. Compare the
  actual player intent, proposal, committed events and receipts. Do not
  create a second send path or fake permit.
- Exercise correction-sensitive decisions using actual receipt-backed state,
  not the branch label as the sole decision input. Check private-profile and
  mind-state isolation and an explicit unauthorized-source rejection.
- Prepare a result at a prior head/epoch, intervene or pause/reopen, and
  verify rejection at the current product admission boundary without mutation
  or another send. Historical G3 stale-plan evidence is complementary, not
  a replacement.

Run the ordinary offline targets in a clean checkout, with no live operator
configuration and a disposable output root. Use the
[build matrix](../../docs/development/build-and-test.md) for the final
candidate, including both feature configurations and lineage check.

```sh
cargo test --locked --test product_session_lifecycle
cargo test --locked --test controlled_intervention_fixture
cargo test --locked --test three_branch_offline_study
cargo test --locked --features live-model --test product_configured_provider
cargo test --locked --features research-pilot,offline-admission --test admission_live_entry_preflight
cargo test --locked --features research-pilot,offline-admission --test admission_reopen_recovery
```

Run only ordinary tests, not ignored live cases. The candidate-specific
results are NOT_RUN at drafting; hosted CI or an equivalent matching
execution must supply the actual command outcomes. Inspect the actual
requests, event IDs, replay digests and receipt links rather than counting
a successful process as a positive causal effect.

## Bounded live proposal, not an approval

After the missing offline cases pass, prepare a new approval packet using
the current provider contract. Select the exact approved profile, model,
material digests, request bytes, roles, expiry, per-call token and byte caps,
total call and cost budget, and review references with the maintainer.
Use the program's existing admission path; do not reuse historical campaign
pins, permits or failed slots. A product-path A3 exploration is not an A4
research confirmation.

A candidate matched trial uses the three conditions above with at most two
explicit NPC rounds per branch and at most two model-mediated player
responses per branch (including the initial intervention where applicable).
Five NPCs and at most two role calls per NPC per round give a structural
upper bound of 66 role calls across the three conditions before any
additional controls. This is a design ceiling, not an authorized budget;
the approved envelope may be smaller or require staged execution.
Count every reserved slot against the approved limit, including ambiguous
delivery. Do not leave the live session idle: automatic ticks may consume
slots. Choose and verify the runner's scheduling behavior before approval.
Additional trials or controls require a separately bounded plan.

Stop a branch on unauthorized input, stale state, writer conflict, invalid
schema, unsafe output, ambiguous delivery, exhausted budget, lost evidence,
or an invariant violation. Do not automatically retry or substitute a branch
that produced an inconvenient outcome. Preserve completed, stopped and
unstarted slots, including the reason and whether transport began.
Pause before operator review; replay must perform zero model calls.

## Evidence and independent evaluation

For each decision retain privately the exact request/response digests,
authorized sources, role result, authority disposition, accepted event
range and receipt IDs, branch origin, epoch, replay projection digest,
provider accounting (unknown remains unknown), and actual call counters.
Record provenance, candidate SHA, toolchain, timestamps and approved
limits. Use the publication check before releasing any derived evidence.

An independent reviewer must reconstruct the causal path from the actual
records, compare the matched conditions against the predeclared criteria,
consider the alternative explanations, and record contrary or inconclusive
observations. A valid HTTP response, scripted difference, single anecdote,
or passing CI does not establish RQ3/H3 or gate P. Bounded G2 coverage
does not confirm RQ2. The
[research methodology](../methodology/README.md) governs any stronger claim;
maintainer-approved independent adjudication remains separate.

## Acceptance disposition at proposal

| Issue #4 criterion | Status |
| --- | --- |
| Common checkpoint, hypotheses, alternatives, controls and stops | Design recorded; offline fork regression proposed, NOT_RUN |
| Free-form intervention, refusal, clarification, changed downstream behavior | Explicit speech preflight only; semantic comparison remains open |
| Bounded G2 propagation, correction, privacy and negative control | Recipient request and correction marker regression proposed; semantic correction and unauthorized-source probe remain open |
| Pause/reopen, stale result, no catch-up, replay | Lifecycle regression proposed; product stale-result probe remains open |
| Offline preflight and bounded live proposal | Proposal recorded; execution, operator approval and independent review NOT_RUN |

Issue #4 remains open. No claim of live reliability or R1 GO follows.
