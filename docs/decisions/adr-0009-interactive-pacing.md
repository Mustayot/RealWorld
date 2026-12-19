# ADR-0009: Pace interactive decisions without advancing a second clock

Status: proposed for #128 under #125.

## Decision

The console waits on a monotonic deadline, calls the existing single-step
interface once and starts a new interval after the work and display finish.
There is no debt after slow calls, pauses or shutdown. The rate is local
to the host, not a world law. Only committed operations change simulated
time. Quotas, repair policy, the writer fence and replay do not change.
A failed scheduled decision, incomplete interpretation or exhausted quota
cannot silently authorize another tick. A failed mind update after a
committed effect does not resend the effect.

`/silent` is a deliberate one-step absence of a player submission, not
a recorded answer, timed waiver or new action type. An earlier hold
survives even an uneventful step. The coarse `/wait` remains explicit.
For a plain quiet result, ordinary play acknowledges which request the
player entered. The acknowledgement uses the input verb, not the world
clock or scheduled work. It is not a receipt and does not generate a
background frame.

## Which speech yields

A listener is not necessarily the addressee. Treating every group message
as ambient would miss direct questions. Treating them all as prompts
would make a bystander direct the conversation. Do not guess by matching
words or punctuation.

Only when the interactive host advances a single NPC and the authorized
audience includes the player and another listener does it advertise
`ordinary_play.group_speech`. A public `speak` may add one root
`aside_to` listener ID for speech directed elsewhere with no imminent
opportunity for the player. The actor must omit it when uncertain.
The product decoder checks that it is another authorized listener.
The hint never changes who hears the speech. Invalid use is a protocol
failure, not permission to continue. Player decisions, command streams
and fixed study decoders have no such extension.

The capture remains unchanged. The derived mapping records the judgment
and decoder `product-group-speech-v2/1`. Only the player's receipt of
the accepted public speech may suppress a **new** timer hold. No actor
can clear another hold. Deliveries, whispers and unmarked speech still
yield. On cold return there is no remembered exemption: the host protects
unanswered speech rather than trusting a transcript or a side file.
No event format, identity, visibility, model permit or replay change.
The host cannot verify a semantic judgment about urgency. Count unnecessary
stops and missed opportunities separately in #133 and #142.

## Input and limits

The ordinary console's `/pause`, `/resume` and `/quit` controls do not
accept arguments. An invalid suffix does not request a transition, restore
a parked draft or exit. The command-stream protocol retains its existing
parsing.

An ordinary terminal opens paused in both the guided and direct entry
paths. This includes a running save left by an interrupted process and a
newly opened fork. Inspect the opening before explicitly using `/resume`.
Direct piped sessions and command-stream controls retain their current
starting behavior.

An explicit terminal `/pace` choice is a local preference for that save.
Direct and guided reopen restore it from optional `console-pacing.json`,
using a new deadline after ordinary resume. No timer deadline or wall
time is stored; protected response and pause behavior stays independent.
Saves without the file and new forks start at normal pace. Malformed
preferences show a warning and fall back to normal rather than blocking
play. If storing a change fails, the console reports it and retains its
prior rate. Pipes keep their per-process choice; replay and command-stream
do not read or write the preference.

The default line reader and pipes do not receive key or focus events.
The opt-in xterm adapter uses a separate single-line editor. A delivered
character or paste holds the next tick until submission or cancellation;
it does not perform repeated durable pauses while typing. A delivered
focus-loss event requests the existing durable pause. Refocus is not
consent. Backspace on an empty prompt does not change the editing hold;
erasing the last character of an active draft still holds until submit
or cancel. An empty or rejected multiline paste does not start an editing
hold or alter an existing draft. A delivered resize redraws the current
preview without editing the draft or resetting the step deadline. Esc
discards the terminal's current and parked draft without submitting it or
releasing a durable pause or a protected response. The synchronous owner
consumes queued input between steps; it cannot cancel a step already
running or see an unreported focus change, uncommitted IME composition
or a missing terminal event.

The adapter is experimental. It requires an emulator that supports focus
reporting. Use explicit pause on unsupported terminals. A Linux PTY can
exercise real key parsing and injected focus sequences, not establish
physical window-manager behavior, cross-platform support or human
readability. No mobile or independent UI integration is claimed.
