# Matched product causal-loop preflight

Refs [Issue #4](https://github.com/Mustayot/RealWorld/issues/4).
Status: verified offline engineering preflight at the candidate below; prospective live design.
No new live authorization, research verdict or completed trial is recorded.
R1 remains CONDITIONAL / NOT_READY.

## Starting point and scope

The original preflight started at `da24babb43056639aa39bf3ea18c1a62ccbad6c1`.
The post-#102 integration base is
[`6791f91`](https://github.com/Mustayot/RealWorld/commit/6791f9183a1202c41b757e9cb321854d94ebad21).
The evidence below names its tested revision; do not transfer an older CI
pass to a newer candidate.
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

The proposed schedule uses two explicit NPC rounds in each of three branches.
Five NPCs, one ActorIntent and one MindInterpreter per round give 60 nominal
role calls. Two free-form inputs in each intervention branch and **none** in
control give 64 total: 22/22/20 in help/block/control. The existing
MindInterpreter allows at most one shape repair per NPC per round; if all
30 repairs are needed the ceiling is 94 (32/32/30). These are design
calculations, not approved budgets. A shorter approved schedule or reservation cap takes
precedence. Control silence is no command, not a prompted player idle.
Reserve independently per branch; charge attempts, repairs and ambiguous
deliveries. No extra trials, controls or unused-budget transfers.

For a single-branch engineering diagnostic, use
`realworld_demo command-stream --session <branch>` with a reviewed
UTF-8 command schedule on stdin. This uses the normal session and admission
path, reads one command at a time and has no automatic background turns.
With no configuration it is an offline fixture. Interactive `play` may advance
the world while waiting for input; it is not a matched trial driver.

For example, this disposable **offline** check compares the saved state with
read-only replay and cannot establish H3:

```sh
run="$(mktemp -d)"
demo=target/debug/realworld_demo
"$demo" init --session "$run/base" &&
printf '/fork %s/help\n/fork %s/block\n/fork %s/control\n/quit\n' "$run" "$run" "$run" |
  "$demo" command-stream --session "$run/base" &&
printf '/status\n/wait\n/pause\n/status\n/quit\n' |
  "$demo" command-stream --session "$run/control" &&
"$demo" replay --session "$run/control"
```

### Run the matched driver

For a matched study, use the native driver rather than manually piping three
schedules. It creates a new archive-world checkpoint, forks all three arms,
and freezes the starting heads, session IDs, pack, protocol text, exact input
strings, compiled source lineage and executable digest. A branch belongs to
this study: ordinary play and command streams cannot advance it. The native
execution directory is bound by digest, so archival copies at other paths
remain report-only. This is a single-workspace ledger, not a distributed
quota service or protection against restoring an entire machine snapshot.
Do not resume a backup as a new trial. Old sessions
are unchanged. Use a private destination outside the checkout.

For example, save the following as a **fixture-only** plan. These strings and
limits are illustrative, not an approved provider configuration:

```json
{
  "mode": "offline_fixture",
  "help": "Please convey that the visitor can help verify the registration.",
  "block": "Please ask the archivist to defer action until the registration is checked.",
  "correction": "Please clarify that the registration status is still uncertain.",
  "branch_call_caps": [32, 32, 30],
  "max_total_calls": 94,
  "max_completion_tokens_per_call": 32768
}
```

```sh
demo=target/debug/realworld_demo
"$demo" study-prepare --study "$study" --plan "$plan"
"$demo" study-step --study "$study" --phase help-1
"$demo" study-report --study "$study"
```

The study directory must not already exist. Each step performs exactly one
named intervention (or silence), a five-NPC round, a pause and a comparison
against read-only replay. The second round reopens and explicitly resumes
the same arm before the correction (or silence). Run **one** phase at a
time, in order: `help-1`, `block-1`, `control-1`, `help-2`, `block-2`,
`control-2`. Review each opportunity before advancing. A duplicate command
cannot consume the next opportunity. Completing all six is not an H3 result.

For separately authorized **A3 product exploration only**, prepare a new
plan with `mode: "configured_product_a3"` and the approved per-call token
ceiling. After preparation, bind three distinct fresh approvals to the
reported study manifest digest, implementation manifest digest, individual
session IDs and common pack. Use one approved profile/prompt layout, matching effective completion
limits and nonempty review references. Place the approved configurations in a private
directory as `help.json`, `block.json`, `control.json`; run
`study-bind --study <study> --configs <directory>` to check all three
configurations and freeze their exact byte digests **without sending**.
Independently review the returned pins and preflight report. Only then may
a separately authorized `study-step` with the same configurations send.
All three bindings are rechecked before each opportunity.
Preparing, reporting, reading a profile or passing tests grants no approval.
A4 research admission, exact-request registration where required, and
independent adjudication are separate. Do not run this as an A4 shortcut.

The sum of nontransferable arm allowances cannot exceed the aggregate
ceiling. The product's existing SQLite reservation charges each role,
including shape repairs and uncertain sends, before transport. Smaller
approval/profile caps take precedence. Unused budget cannot move to another
arm. The maximum requested completion capacity is the sum of allocations
times the plan's per-call ceiling; this is **not** a count of used tokens or
a price quote. Billing is not observable here; configurations requiring
a cash ceiling are rejected, not treated as if it were enforced.

Every started opportunity is written durably **before** product execution.
After a crash, a read-only report shows the interrupted opportunity and
the current role ledger, even if the last actor committed an event but its
mind response never arrived. Do not restart, replace or skip the interrupted
or stopped opportunity. Preserve its evidence and later unstarted slots.
A concurrent process cannot advance the same study. A read-only report
shows per-call job, role, request/response digests, state, byte lengths,
capture and normalized provider usage, plus recorded and observed phase
boundaries. Missing usage remains unknown; reported subtotals are not
whole-study totals when unknown reservations remain. Each boundary binds
the trace, transcript and capture files by digest. Use the private trace and
receipts to assess attribution; the study report is not player-facing data.
No report opens a writer or calls any provider.

Stop a branch on unauthorized input, stale state, writer conflict, invalid
schema, unsafe output, ambiguous delivery, exhausted budget, lost evidence,
or an invariant violation. In command-stream mode the existing one-attempt MindInterpreter shape repair
is limited to `INVALID_SCHEMA`. An invalid or unauthorized receipt, ambiguous
delivery, or an exhausted cap is not a repair opportunity. Stop before
another actor or input on an operational failure; a valid semantic refusal,
clarification, or lack of a world effect is not an operational failure.
Preserve the ledger and trace, including any accepted event before a failed
mind update. A fresh command-stream process checks the product slot history
and the research ledger for unsettled reserved sends by either role. A
committed actor action is not proof that its separate mind exchange finished.
If blocked, use read-only replay and inspect the existing evidence; do not
rerun the failed branch or overwrite/clear the ledger. Do not retry ambiguous delivery or substitute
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

## Post-#102 controls

The integrated preflight preserves strict v1 replay, v2 new events, inherited
receipt ownership, per-occurrence input identity, terminal-queue handling,
and the Open read-set/epoch check before fresh admission. The selected-world
narration regression checks a real co-located speaker and persisted player
receipt in both supported worlds, then checks that an idle outcome cannot
re-announce that actor or an earlier message. Repeating the same explicit
speech after reopen yields two ordered receipts for its listener and none
for the other NPC.

The [configured CLI tests](../../tests/product_configured_provider.rs) contrast
ordinary play with a bounded command stream: a transport failure stops before
the next actor/command; a valid clarification is not a failure; the call cap
also covers the mind step. A dropped mind response after a committed action
retains that event on replay and prevents a new process from sending.
The same tests distinguish a real preceding event from an actor clarification
when shape repair fails. These are engineering controls, not live trials.
Use the tested revision and matching checks on [PR #72](https://github.com/Mustayot/RealWorld/pull/72)
for the current status; preserve the earlier candidate record below.

## Acceptance disposition for the original verified offline candidate

| Issue #4 criterion | Offline evidence at the candidate above | Still required for a live claim |
| --- | --- | --- |
| Matched checkpoint and predeclared design | Native product forks share the Open head and sequence; hypotheses, alternatives, controls and stops are stated above. | Approve the matched protocol before execution. |
| Free-form intervention and response opportunity | Synthetic configured-provider cases cover acceptance, clarification, rejection and idle; matched branches show changed NPC actions without an unchosen player action. | Evaluate real semantic judgment and attributable effects. |
| Bounded G2 | Synthetic requests show a receipt-backed correction and relay, private-state isolation and rejection of a foreign source. | Evaluate actual trials; full RQ2 is outside scope. |
| Product lifecycle and positive progress | Reopen preserves history until explicit resume; a subsequent round advances it. Stale responses are denied. Replay matches the recorded player view and sequence without another loopback request. | Check actual trial traces, receipts, progress and zero additional calls on replay. |
| Preflight and bounded live proposal | The linked CI run passed the applicable offline checks. The design and proposed ceilings are not approval. | Obtain fresh authorization and applicable registrations, account for every slot, and secure independent review. Live execution and adjudication: NOT_RUN. |

Issue #4 remains open. No claim of live reliability or R1 GO follows.
