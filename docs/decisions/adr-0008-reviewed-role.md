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
