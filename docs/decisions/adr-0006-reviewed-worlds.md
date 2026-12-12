# ADR-0006: Bind an owned reviewed origin to an ordinary product save

- Status: Proposed for product implementation (#129)
- Scope: New reviewed origins only. See [ADR-0001](adr-0001-llm-world-semantics.md),
  [scoped material](adr-0003-scoped-semantic-material.md) and the
  [offline alternative](adr-0005-offline-alternatives.md#reviewed-source-115).

## Decision

Accept a strict, owned `realworld.reviewed-world/1` JSON document at
initialization. A reviewed world ID has the reserved `reviewed-` prefix.
Canonicalize the typed input, including actor order, aliases, private
profiles, attribution and source hashes. Bind its SHA-256 in the existing
pack revision. Store the document inside the save, not a path to mutable
authoring input. Recompile and verify the world and pack on open, replay
and fork. Publish session metadata last. A child gets its own complete
copy. Neither a registered fixture nor a display name is a fallback.

Use `realworld.product-pack/1` for reviewed product roster metadata in
the shared ledger. Bind ordered actor and place IDs to pack rules.
Keep the existing research protocol and its five-NPC, three-place
validator for research work. Do not infer a protocol from cardinality.
The product scheduler visits actual NPCs, not padded research slots.
Reject sizes outside seed and context bounds as technical limits.

Positions and topology use logical IDs. Initial entities use the usual
ordered seed and host-assigned references. Preserve exact seed-prefix
checks and the existing event, projection, writer and provider contracts.
A rule or attributed report is scoped pack material, not an executable
restriction or a new authority to write history. Interpretation and
author review belong to separate work (#131); importing a document does
not verify its external source or prove semantic confidentiality.

## Compatibility

Retain the built-in registry, ordinary session metadata and old pack
and event bytes. Earlier binaries cannot resolve new origins. No save
migration or research fixture change. Substituting content, including
a new alias, requires a new origin rather than an in-place history edit.
Neither the static test decoder nor a process-global registry provides
the ownership and independent cold resolution these saves need.

## Data and admission

See the complete [harbor](../examples/reflection.json) and
[icehouse](../examples/messenger.json) inputs and the
[disposable Demo commands](../getting-started/quickstart.md#reviewed-origins).
The document is strict UTF-8 JSON. Unknown or duplicate fields fail.
The following are technical bounds, not laws of a fictional world.

- Supply a world ID, unsigned origin time in milliseconds, and the
  lowercase SHA-256 hex string for one reviewed source. In both examples
  the source is the exact UTF-8 law sentence without a newline. This is
  declared provenance visible to all actors. The importer does not
  download, retain or certify external works. The separate host-computed
  revision covers the entire canonical typed document, including private
  fields, null defaults and ordered arrays.
- Use unique stable IDs for locations, actors and statements: a lowercase
  ASCII letter followed by lowercase letters, digits or hyphens, at most
  48 bytes in total. Reserve `player` for the one player actor. Do not use
  `author`, `verifier`, `system`, `product-seed`, `entity-*` or `player-*`.
  Location ID, name and aliases must be distinct, nonempty terms after
  stripping trailing sentence punctuation (U+3002, U+FF01 or `!`). Aliases
  are provisional input hints, not permissions. Routes are distinct
  directed pairs of different locations. Supply both pairs for a return trip.
- Each actor starts at one existing location. Every NPC has a private
  profile with goal, knowledge, disposition and optional secret. The
  player has no NPC profile. Each statement has an ID, text, scope
  (`public` or `private:<actor-id>`), kind and unsigned effective time no
  later than origin. Use `attributed_to` with a known speaker only for a
  `rumor`, never for a `law`, `fact` or `unknown`. These types describe
  evidence, not permissible actions. Text reaches the scoped pack rule
  unchanged; its reference preserves kind, ID, time and rumor attribution.
  Private statements and explicit secrets are checked for literal
  disclosure. Authors must review indirect disclosures themselves.
- Maximum 65,536 bytes before and after canonicalization; nonblank text
  fields up to 1,024 UTF-8 bytes without surrounding whitespace or control
  characters. At most 32 statements and 64 routes. At least one NPC and
  one place. The first seed batch creates every place and both creates
  and activates every actor, so `places + 2 * (NPCs + 1) <= 32`.
  These limits do not guarantee a provider context will fit.
- This version seeds people and places, with other initial statements
  retained as scoped evidence. It does not author initial object inventories,
  transactions, a timeline of future outcomes or an executable law engine.
  The runtime can resume an exact committed seed prefix; the CLI still
  requires an empty directory for initialization. An interrupted, unpublished
  directory is not a playable session or an invitation to overwrite it.

## Reader impact

Product rounds use the ordered roster; player and NPC slot identities use
the actual roster length, session, branch and durable step. The research
scheduler's bounded frontier is not the product round loop. A child
inherits the step index but has a new slot ledger, not the parent's
permissions or partial round. Replay reads committed Open history, not a
model or the public `world.json` summary. The full save and internal
evidence are private, not an authorized player view.

The Rust fixture accessors `npc_ids`, `location_ids` and `routes` now
return vectors of references borrowed from the fixture rather than
slices of process-lifetime references. Callers retaining results must
keep the fixture alive. The built-in registry, pack digests and wire
layout are unchanged. The new product ledger version is not admissible
to the frozen research validator.
