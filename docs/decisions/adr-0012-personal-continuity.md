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
