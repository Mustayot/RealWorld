# ADR-0003: Author governing material separately from deciding what it means

- Status: Proposed for this implementation
- Scope: Product branch setup, actor-scoped precedent retrieval and Open history compatibility
- Related: [ADR-0001](adr-0001-llm-world-semantics.md), [versioned replay](adr-0002-open-reducer-subject-identity.md), [prospective experiments](../../research/experiments/open-world-semantics.md)

A different immutable pack is a different origin, not an alternative future from one checkpoint. A speaker can report a rule, but a report does not give the speaker authority to enact it. Conversely, making the host decide that a notch reserves a rack would encode the experiment's answer in gameplay.

## Decision

Keep the pack and the fork check unchanged. A separate host setup command may enact a public rule at a registered location in a fresh **offline** child. The public pack source identifies the location; the new host-authored event is the authority for the rule text. It does not claim that the pack contained, endorsed or entailed that text. The command binds its identity to the world, branch, checkpoint head, source, scope and exact text. An identical unplayed setup is idempotent. A different second setup, an unrelated source, an already played child, a live binding or inherited live approval cannot edit the treatment. A nested child can inherit the material unchanged. There is no player chat command, model role grant or extra network entry point.

The runtime accepts the setup-only change only through its private branch setup admission path and commits it through the normal fenced transaction. A player or NPC deciding what to do sees the applicable rule and its host ID in the current role view. It may cite that ID on a proposal. Each effect must still pass ordinary admission; the program does not infer a disposition from the text. For general world creation this mechanism is deliberately limited to one authored treatment per fresh child, not a dynamic world-authoring API.

A precedent is different. An actor may propose a scoped judgment under authorized sources. The record retains its conditions, result, exclusions, sources and evidentiary references. The product matches the actor's receipt-supported location (its logical location ID or canonical seeded entity ID) and filters **both** provenance sets. Eligibility exposes a ruling for consideration, not an instruction to apply it. An unlisted object can be referenced by its host-assigned ID after authorized communication; a listener's receipt proves only that they heard those words.

A product open proposal receives a durable citation manifest from the verified, persisted request. Only a visible pack ref, a matching retrieval receipt of the same actor, or an applicable governing rule present in that request may ground it. The actor cannot convert a quoted claim into a prior canonical fact by citing the quotation. Refusals, failed citation validation and requests for rejudgment do not commit world effects. One response cannot authorize an extra send. A known pure admission rejection is settled as a negative result; uncertain storage, epoch or ownership failures are not reclassified as semantic failures.

## Compatibility and display

Ordinary histories remain on reducer v2. The first scoped governing event or new precedent with operation-level provenance starts v3, including later writes and child anchors derived from that projection. Readers refuse a downgrade. Earlier v1 and v2 records keep their original bytes, replay outcomes and digests. A legacy precedent without its operation-level source proof remains in history but is not promoted into a newly assembled scoped context. Older readers do not support v3 worlds.

The console displays accepted assertion and retirement notices only when the player's literal permitted claims match the committed operation. Corrections link the retracted and originally displayed fact by canonical ID; the following assertion is a separate fact. A narration fallback, a rejected proposal or a player's belief does not correct world history. Operator traces and the structured session transcript are diagnostic evidence, not the player's rendered view.
