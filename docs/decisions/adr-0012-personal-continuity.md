# ADR-0012: Keep interpretations private and cite what changed

Status: proposed for ordinary NPCs under #137. Build on the
[reviewed origin](adr-0007-source-interpretation.md),
[opportunity](adr-0010-world-opportunities.md) and
[receipt selection](adr-0011-receipt-recall.md).

## Decision

Use the current actor's scoped starting profile and authorized pack rules,
not a character generator or a plot objective. Separate initial knowledge
from unanswered questions. Start with the reviewed disposition. Let the
interpreter weigh a pattern of encounters, a single turning point or no
change at all. A relationship, an association, a private belief, a plan,
a disclosure decision and a lasting tendency can diverge. Preserve actual
speech, custody and other outcomes in their existing authority paths.
A decision to withhold something is not proof of what was said. A missing
observation alone does not imply forgetting or concealment.

Send personal context to the same actor's decision and post-action
interpretation, never to the player or another actor. Treat earlier
interpretation as perspective, not evidence of current facts. Only the
current selected receipt manifest authorizes citations. Compare the new
snapshot to the one used for interpretation, not to the original profile
on every turn. The host checks attribution and versions, not whether the
interpretation is wise or true.

Use a versioned reflection extension within the existing mind update.
Keep the raw normalized snapshot in the same private record and use its
host-owned before/after versions and original receipt manifest. Do not
invent new mutable state, event types, writer permissions or calls. Keep
the 4096-byte output bound and existing request cap. Preserve legacy
snapshots with update-level citations; do not infer finer attribution for
them. Once reflection is present, require it on subsequent ordinary
updates. Leave matched and player-silent controls on their old contracts.

## Wire and review

`personal-context/1` labels the actor's starting goal, knowledge and
disposition separately from current state. Read this alongside the
authorized rules, including attributed reports and personal ties. The
reviewer decides what is established at entry; the host does not extract
a voice from a text or detect spoilers in misclassified profile prose.
Use the existing current goal and strategy for plans, not a new timer.
The required strategy starts at `Unspecified.` so a first update can
retain it with no invented approach or new citation. Personal guidance
supplements the ordinary agency rules, including involuntary effects,
open routes and the distinction between technical and fictional limits.

The ordinary contract requests `reflection/1` in the v1 response.
It adds lists of associations and disclosure choices and a `basis`
object. These lists share the existing mind collection limits: at most
32 nonempty strings per list and at most 1024 UTF-8 bytes per string.
The full normalized object must still fit 4096 UTF-8 bytes.
Each changed field gets a nonempty list of distinct IDs from
that response's checked citations. No unchanged field may get a new
citation. Compare complete fields, including order, not individual
sentences or semantic similarity. Interpretation is a per-turn note
covered by the response citations. A bare v1 reply is accepted only
before the first reflection. On read, only a named object tagged
`reflection/1` activates that contract. Opaque extras in old v1 records
do not count as reflection. The normal offline fixture preserves a
reflection on return but does not invent one.

Use the private sequence of versioned mind updates to trace a stable
field to the version where it changed. Earlier IDs in memory are not
new receipts. The original event can remain intact but absent from
today's bounded selection. This does not diagnose missing records,
automatically determine credible testimony, guarantee that a cited
receipt entails an interpretation or prevent a model from saying
something indiscreet. Do not expose the investigator's view to a player.

## Offline comparison

Run `cargo test --locked --offline --lib consequence_tests::continuity -- --nocapture`.
The synthetic ferry branches start with the same handoff and the player
upstairs. The test supplies private speech as history, not evidence that
the described favors or breach actually happened. One scripted responder
reads the ordinary requests, not the branch names. It starts a wait,
interprets what was heard, then faces a new request about a ledger after
an interruption, eighteen more messages and a cold return. The old
messages no longer fit the selection.

The comparison checks actual custody, a heard refusal or silence, a
revised plan after transfer, stable disposition, source scope and
zero-send replay. Forking occurs before the first reflection. Carrying
private changes into a later fork is unverified in this comparison.

The spaced comparison uses the same ferry setup with two separate
interpretations and two cold returns. The scripted policy can associate
a first offer with a feeling and cite only a fresh offer for a later
belief. The same or varied offers lead to a handoff; repeated weather,
a single offer or a correction do not. Neither old report remains in
the final decision's selected receipts. Relationships and disposition
stay unchanged. These are session reopens in one process, not real days.

This is a mechanical test, not a measure of trust or a
claim that people behave plausibly. The first and repeated personal
sessions and independent life elsewhere remain NOT_RUN in #133, #142
and #143. They require separate authorization and actual player feedback.
