# Matched product causal-loop preflight

Refs [Issue #4](https://github.com/Mustayot/RealWorld/issues/4).
Status: verified offline engineering preflight at the candidate below; prospective live design.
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
[#71](https://github.com/Mustayot/RealWorld/pull/71) repaired the GAP-001 typed
prerequisite hint on integrated main, not the full semantic qualification
of mixed-clause plans. Start with a single intention, then cover unresolved
mixed conditions separately without weakening the guard.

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
Thus the original regression checks only the observation and lifecycle
portions of the causal loop. The additional candidate regressions extend it
through the same configured-provider path and persisted admission boundary:

- [Configured-provider tests](../../tests/product_configured_provider.rs)
  inject bounded synthetic ActorIntent outputs through the existing guarded
  provider seam: accepted action tied to received evidence, idle, clarification
  or rejection, and an incompatible or unauthorized source. Compare the
  actual player intent, proposal, committed events and receipts. Do not
  create a second send path or fake permit.
- The matched configured-provider test exercises correction-sensitive
  decisions using actual receipt-backed state,
  not the branch label as the sole decision input. Check private-profile and
  mind-state isolation and an explicit unauthorized-source rejection.
  The continuation also exercises mind sources backed by receipts inherited
  from the verified common-history checkpoint. The same fork-origin check
  is used for ordinary retrieval and inherited mind receipts; ownership and
  the persisted mind record remain independently checked.
- The product-session unit regression captures a response at a prior Open
  head, commits an intervening player utterance, and attempts admission using
  the original provider commit ticket. It requires a stale-read rejection
  with no additional world event or provider reservation. A second test
  captures a result before pause, reopens and resumes the session, then
  denies admission of the original response without any additional send. Historical G3
  stale-plan evidence is complementary, not a replacement. The session
  lifecycle regression separately exercises pause, reopen and replay.

Run the ordinary offline targets in a clean checkout, with no live operator
configuration and a disposable output root. Use the
[build matrix](../../docs/development/build-and-test.md) for the final
candidate, including both feature configurations and lineage check.

```sh
cargo test --locked --lib stale_product_actor_response_cannot_create_a_fresh_open_job
cargo test --locked --lib paused_and_reopened_product_cannot_admit_an_old_response
cargo test --locked --test product_session_lifecycle
cargo test --locked --test controlled_intervention_fixture
cargo test --locked --test three_branch_offline_study
cargo test --locked --features live-model --test product_configured_provider
cargo test --locked --features research-pilot,offline-admission --test admission_live_entry_preflight
cargo test --locked --features research-pilot,offline-admission --test admission_reopen_recovery
```

Run only ordinary tests, not ignored live cases. These focused commands
are for reproduction; CI uses the repository's full matrix, not this exact
command sequence. For candidate `a4befd23742ab90c5400ad3d5abb744c1136b1f6`,
the [hosted quality gate](https://github.com/Mustayot/RealWorld/actions/runs/48704194640)
passed. Its [Linux research log](https://github.com/Mustayot/RealWorld/actions/runs/48704194640/job/149711501485)
records the individual lifecycle, stale-admission, configured-loopback,
historical fixture, and admission preflight/recovery passes. This records
offline behavior of that candidate only. Re-run the matrix after changes.

## Bounded live proposal, not an approval

Before any live trial, prepare a new approval packet using the current
provider contract. Select the exact approved profile, model,
material digests, request bytes, roles, expiry, per-call token and byte caps,
total call and cost budget, and review references with the maintainer.
Use the program's existing admission path; do not reuse historical campaign
pins, permits or failed slots. A product-path A3 exploration is not an A4
research confirmation.

A candidate matched trial uses the three conditions above with at most two
explicit NPC rounds per branch and at most two model-mediated player
responses per branch (including the initial intervention where applicable).
Five NPCs, two rounds, and one ActorIntent plus one MindInterpreter call
per NPC per round give a nominal ceiling of 66 role calls, including up to
six player calls. The current MindInterpreter path permits one controlled
schema retry, so its structural ceiling is 96 before additional controls.
Both are design calculations, not approved budgets. A lower authorized
reservation cap must stop the run before any excess call; schema retries
count against it. Drive the product session with explicit
`ProductSession::handle_line` commands as in the matched regression.
Do not substitute interactive `realworld_demo play`: it can initiate
background rounds while waiting for input. Record and verify the command
schedule before approval. Every reserved slot counts, including ambiguous
delivery.
Additional trials or controls require a separately bounded plan.

Stop a branch on unauthorized input, stale state, writer conflict, invalid
schema, unsafe output, ambiguous delivery, exhausted budget, lost evidence,
or an invariant violation. The existing single MindInterpreter schema retry
is a bounded protocol repair, not a replacement trial; preserve both attempts
and stop on a remaining error. Do not retry ambiguous delivery or substitute
a branch that produced an inconvenient outcome. Preserve completed, stopped and
unstarted slots, including the reason and whether transport began.
Pause before operator review; replay must perform zero model calls.

## Evidence and independent evaluation

For each decision retain privately the exact request/response digests,
authorized sources, role result, authority disposition, accepted event
range and receipt IDs, branch origin, epoch, replay projection digest,
provider accounting (unknown remains unknown), and actual call counters.
Record provenance, candidate SHA, toolchain, timestamps and approved
limits. Keep the full session transcript and trace as private research
artifacts; they are not the player-facing console or intrinsically safe
to publish. Use the publication check before releasing derived evidence.

An independent reviewer must reconstruct the causal path from the actual
records, compare the matched conditions against the predeclared criteria,
consider the alternative explanations, and record contrary or inconclusive
observations. A valid HTTP response, scripted difference, single anecdote,
or passing CI does not establish RQ3/H3 or gate P. Bounded G2 coverage
does not confirm RQ2. The
[research methodology](../methodology/README.md) governs any stronger claim;
maintainer-approved independent adjudication remains separate.

## Acceptance disposition for the verified offline candidate

| Issue #4 criterion | Offline evidence at the candidate above | Still required for a live claim |
| --- | --- | --- |
| Matched checkpoint and predeclared design | Native product forks share the Open head and sequence; hypotheses, alternatives, controls and stops are stated above. | Approve the matched protocol before execution. |
| Free-form intervention and response opportunity | Synthetic configured-provider cases cover acceptance, clarification, rejection and idle; matched branches show changed NPC actions without an unchosen player action. | Evaluate real semantic judgment and attributable effects. |
| Bounded G2 | Synthetic requests show a receipt-backed correction and relay, private-state isolation and rejection of a foreign source. | Evaluate actual trials; full RQ2 is outside scope. |
| Product lifecycle and positive progress | Reopen preserves history until explicit resume; a subsequent round advances it. Stale responses are denied. Replay matches the recorded player view and sequence without another loopback request. | Check actual trial traces, receipts, progress and zero additional calls on replay. |
| Preflight and bounded live proposal | The linked CI run passed the applicable offline checks. The design and proposed ceilings are not approval. | Obtain fresh authorization and applicable registrations, account for every slot, and secure independent review. Live execution and adjudication: NOT_RUN. |

Issue #4 remains open. No claim of live reliability or R1 GO follows.
