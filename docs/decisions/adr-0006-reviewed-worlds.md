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
