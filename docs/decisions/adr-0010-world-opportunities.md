# ADR-0010: Schedule opportunities on shared world time

Status: proposed for ordinary play under #134. This reopens the clock
question in [ADR-0005](adr-0005-offline-alternatives.md), not the fixed
research protocols or the [host timer](adr-0009-interactive-pacing.md).

## Decision before implementation

A queue on top of additive actor waits still spends 90 seconds on three
independent 30-second waits. A separate mutable timer file can drift on
crash or fork. Instead, use the existing Open log and writer. Retain
historical event bytes and semantics. Introduce a new reducer version
for scheduled product opportunities and subsequent events on that branch.
Older readers must stop rather than silently replay actor time as world time.

A scheduled wait is a request for the actor's next opportunity, starting
at the current head. Independent requests overlap. A request made after
learning the result starts then, never at the origin. When nobody is due,
the host commits a quiet advance to the next boundary before preparing the
next decision. This is a distinct event without a character action, witness
or model send. A stop after that event leaves the opportunity due. Neither
shutdown nor a slower host adds elapsed time.

Give each actor an initial chance. Prefer the earliest eligible time,
then the least recently served actor, then stable identity. Recompute
after every effect. Coalesce signals for the same actor. Use scoped
evidence, not a keyword, emotional score, secret plan or plot position,
for an early wake. The actor can reconsider, keep waiting or do nothing.
Do not send the cast calendar to a role. Resolve contention serially:
a later attempt reads the committed winner, not a speculative sibling.

Keep the availability projection inside the hashed state and reconstruct
it by replay or from the fork anchor. Slot ownership and call settlement
remain separate: neither a timer nor a replay can retry an uncertain call.
One host tick permits at most one decision and its normal interpretation.
Preserve protected choices, explicit silence, pause, quotas and stale-head
checks. Fixed rounds are comparison controls, not evidence of initiative.

## Scope of evidence

Compare equal independent and dependent waits, changed notification scope,
an interrupted deadline, conflicting attempts and a fork. Check actual
scoped requests and the ordinary offline console separately. A fixture
can establish timing, isolation and ordering, not believable judgment or
human pacing. Real-model and personal play remain NOT_RUN.

## Product contract and limits

The timer, `/step`, `/silent` and ordinary host advance use this policy.
The explicit coarse `/wait`, command streams and study rounds retain fixed
allocation and additive time. Explicit player durations and those controls
can pass a deadline. A later grant reads the actual time and cannot backdate
an effect. Do not mix those controls into a pacing measurement.

- Reducer 5 retains reducer 4 receipt checks and adds per-actor availability.
  Only the selected product slot can mark a scheduled action. A branch
  without such history starts with one opportunity per member of the cast.
  Reopen and fork preserve pending times and coalesced notices. Replay
  consumes no calls and cannot downgrade the reducer.
- A typed WAIT requests a follow-up after that duration. A typed MOVE
  changes location in its atomic action and occupies the mover for one
  minute. This models occupancy, not continuous travel or delayed arrival.
  Other effects get a provisional one-second follow-up. Idle retains the
  existing private 30-second wait receipt but stands down until notified
  or due at a known deadline. A semantic abstention yields with no action,
  including an empty reject or clarify proposal with its matching verdict.
  A rejected attempt to change the world instead stops progress with no
  grant or implicit retry.
- A scheduled slot is marked before issue. If publication of its outcome
  is interrupted, check its exact reservation and the committed scheduler
  key, actor and event kind. An unsent slot cannot strand the next grant.
  An effect or yield already recorded is not repeated. A reserved unknown
  with no matching grant blocks further work and fork, even if the response
  was consumed. Status and offline replay remain available. Recovery does
  not reconstruct the interrupted response or invent a completion.
- A fresh receipt for a listener or recipient can interrupt a wait; another
  person's thought or unseen movement cannot. One pending time per actor
  coalesces redundant notifications. The model sees its own prior due time
  and receipt flag, not the calendar. It can wait again or change course.
  The exact custody cutoff wakes the holder only if the corresponding
  reviewed law is in scope in indexed or role-bound worlds. A hidden law
  can still invalidate an action.
- Order by effective due time, last service sequence and actor ID. An
  initial grant keeps oldest priority across explicit player waits. A
  second service at one instant defers further interrupts by at least
  one millisecond, preventing infinite same-time exchanges. With no
  pending work, one tick commits 30 seconds of quiet without polling.
  Rates, delays and the single next plan are provisional. New kinds of
  timed commitments depend on an actor expressing when to reconsider;
  there is no promise parser or automatic fulfillment.

Run `cargo test --locked --lib -- product_demo::stepping only_a_known_deadline`
and the existing pacing, response-window and lifecycle suites. The ferry
control now expects Kit before Liv or Noor on an initial tie. The rate
control measures shared quiet progress after the cast stands down, not
after just one idle. Reviewed-origin checks inspect every initial actor,
including the porter, independently of array order.

## Interrupted plans across a fork

The timer can survive a fork while the next decision loses the last
action behind it. In ordinary NPC decisions, use the actor's own receipt
for its last scheduled grant, following the [speech join](adr-0011-receipt-recall.md).
Require one exact claim with no speech in that event:

- A deliberate wait must name the actor and match the complete original
  duration, even if a new receipt interrupts it. Standby has no due time.
- A typed move must match the same witnessed position assertion in the
  immutable checkpoint and at the current head, with occupancy until due.
  A location alone does not establish arrival.

Use the original action time and existing selection bounds. Do not infer
an intention, schedule a turn, recover an older plan or broadcast activity.
The clock, storage, replay and comparison readers stay unchanged.

In the offline `an_interrupted_wait_and_arrival` control, a request
after 30 seconds interrupts a 120-second wait in another room. Only
the later check-in reaches the player, after 90 seconds. A third person's
independent wait still matures first at the same instant. Without the
request there is no trip. These are scripted responses to actual scoped
requests, not evidence of unscripted initiative or human play.
