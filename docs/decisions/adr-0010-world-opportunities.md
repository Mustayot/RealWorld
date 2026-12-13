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
