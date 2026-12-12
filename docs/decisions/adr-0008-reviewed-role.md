# ADR-0008: Bind a reviewed character once, at entry

- Status: Proposed for implementation in #130
- Scope: New reviewed origins only. Builds on [owned saves](adr-0006-reviewed-worlds.md)
  and [indexed evidence](adr-0007-source-interpretation.md).

## Decision

Use `realworld.reviewed-world/3` for a cast of existing people. An author
marks eligible logical IDs. The player selects one when starting a life.
The role is not supplied by a model, a line of dialogue, a display name or
a resume option. Include the eligibility list, selection and original cast
in the canonical revision bound to the pack. Recompute it on cold open,
replay and fork. Reject an absent, conflicting or substituted binding.
A different choice requires a fresh origin.

Keep three identities distinct. The product principal is session-derived.
The selected logical character keeps its source identity. At the boundary
to Open and the ledger its sole runtime address is `player`. Reserve that
address in authored data. Resolve position, custody, private audiences
and attribution through the same mapping. Do not seed a second body or
retain an autonomous slot under the original ID. All other actors retain
their logical addresses. The roster drives listeners, decisions and mind
updates. The material digest and ordinary job, branch, epoch and head
checks bind decisions to one history. A child inherits the role, not a
parent's pending job or session principal.

Do not copy the occupied character's NPC profile into player state or
requests. Review inherited knowledge separately as scoped evidence.
Allow read-only recall of that person's reviewed past, including reports
and uncertain beliefs. Preserve the distinction between what was learned
and what is true now. No past habit, promise or opinion chooses a response,
grants a new audience or limits what the player can attempt.

## Alternatives and compatibility

Adding a player next to the selected actor duplicates custody and allows
the original to keep acting. Accepting both IDs as principals would
require a new authorization and replay protocol. Bind at the reviewed
boundary instead. Preserve the existing session, event, pack and provider
versions, research fixtures and version 1 and 2 reviewed identities.
Earlier readers reject version 3. No existing history is rewritten.

## Data and reader impact

See the [ferry dossier](../examples/ferry-roles.json) and the
[entry procedure](../getting-started/quickstart.md#choosing-a-role).
Use `realworld.source-review/2` with a nonempty `playable_roles` array
of distinct actor IDs on every entry. All people have ordinary profiles.
No actor, place, unit or statement can claim the reserved ID `player`.
The review digest has a separate version domain. Review and compilation
check all offered choices, not just one convenient default.

The compiled version 3 origin adds `casting` to the version 2 shape.
Its `playable` array is the approved list. Leave `selected` null or
absent. Only initialization can set it, once. The canonical bound copy
has the selected source ID, original profiles, private knowledge and all
other authoring IDs. Treat it as private. A save is not a template.
Listing options exposes only the eligible IDs, names and occupations.

Validate every logical reference before translating the occupied address
in the runtime copy. Keep the original typed document for revision and
save. Translate actor identity, unit owners, private statement audiences
and attributed speakers together. Evidence follows its statement.
Descriptions are not searched or rewritten. Reference characters by name
in prose and by logical ID in structured input. A private fact need not
be the same as an outsider's report. Include a former habit or relationship
as private reviewed material for each person who remembers it; one
person's account does not make the memory mutual.

The seed creates and activates each person once. Open receipts, current
facts, the authorized view, actor and mind requests, player choice checks
and slot records all use runtime addresses. The occupied profile, including
its prior goal and disposition, is absent from the pack. There is no
automatic memory extraction from a profile. Private rules provide the
role's scoped evidence to judgment. The player can inspect the same
reviewed recollections with `/recall`, without a call, time step, mind
update or implied answer. It is an entry-time account, not a recap of
later events or a claim of current ownership. Read current receipts for
changes. Perception and return presentation remain separate work.

The serialized requests retain the ordinary wire contract. The pack
revision, which covers the binding, changes the material digest. On open,
check recorded slot addresses against the bound roster and session before
using them for scheduling. Existing unknown-outcome recovery remains in
force. Offline tests establish scoping, not semantic accuracy or how a
real person would respond.
