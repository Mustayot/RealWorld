# ADR-0007: Compile a reviewed starting point, not the next chapter

- Status: Proposed for implementation in #131
- Scope: New source reviews and reviewed origins only. Builds on
  [ADR-0006](adr-0006-reviewed-worlds.md), [ADR-0003](adr-0003-scoped-semantic-material.md)
  and [ordinary admission](adr-0004-product-consequences.md).

## Decision

Separate the private author workspace from the owned save. Review a
versioned interpretation against numbered passages from a selected text.
An entry selects a starting instant, roster, topology and initial inventory.
Treat the source disclosure date, truth interval and first-hand or reported
knowledge as different evidence. An editor resolves incompatible assertions
before compilation. Future developments stay in the workspace. A later
passage can establish a prior cause; its position in a book cannot schedule
a change, grant knowledge or overrule a committed event.

Bind explicit acceptance to the input and selected entry. Compile to an
independent reviewed document, not a running session. Only ordinary
initialization can publish a new origin. Never read the raw work, rejected
alternatives or comparison outcomes on resume. Source and review digests
identify material; they do not authenticate a reviewer, establish rights
to a work or prove interpretation quality.

## Compatibility and authority

Use reviewed-world/2 for indexed evidence and individually identified
units. Retain version 1 and its original canonical bytes. Reject a version
downgrade carrying new fields. Preserve the product pack, seed ownership,
reducer, clock and historical event versions; no migration. Older binaries
must reject new documents. Reinterpretation creates a different origin,
never a correction to an existing life.

Check named units against witnessed custody at the append prefix. Permit
an optional source-backed, inclusive handoff deadline for a particular
unit. Check it at the transfer instant on the simulation clock, including
preceding waits in the same intent. This is an explicit reviewed precision
constraint, not a general ban, a trigger or a semantic dispatch key.
Only an applicable law can ground it. When an actor waits, only the
typed wait path carries its duration into the simulation clock. Refuse
raw wait operations in ordinary NPC drafts as for the player. Historical
replay and study protocols are unchanged. Reports, private beliefs and
attempts to legislate in dialogue have no governing authority. The same
custody checks apply to the player and NPCs. Count named units, not mentions
or lookalike objects. Unmodeled laws remain text for interpretation.

Do not put a privileged omniscient prompt on an actor path. Keep private
knowledge scoped and let later discovery travel by normal receipts. Test
the engineering boundary with original synthetic inputs and an external
comparison, not a scripted future in the runtime. Actual model behavior,
source fidelity and the player's experience remain separate questions.

## Input and limits

See the [synthetic dossier](../examples/source-review.json) and
[Demo commands](../getting-started/quickstart.md#reviewing-source-evidence).
The dossier is UTF-8 JSON, at most 1 MiB. It contains the chosen text in
`source`, named `entries` and interpreted `assertions`. Each entry uses the
same locations, aliases, actors, profiles and route contracts as version 1,
but can choose different values. Its actor and place descriptions are
reviewed snapshots, not extracted or checked for semantic accuracy.
All source times are unsigned milliseconds on one author-selected axis.

- Pair a statement ID with the same assertion ID in its evidence. Cite
  a nonblank one-based line in the text. Record `effective_ms` (inclusive),
  optional `until_ms` (exclusive) and `revealed_ms` (source disclosure).
  Intervals select the origin only. There is no later timer or chapter
  lookup. A `development` stays comparison-only regardless of its dates.
- Give mutually exclusive readings the same `slot`. Resolve each active
  `pending` claim and conflicting slot by editing decisions to `keep` or
  `exclude` and reviewing again. Two attributed rumors can coexist in
  separate slots; neither becomes the truth. Conflict discovery by meaning,
  the selection of slots and checking the source are editorial work.
- Keep the version 1 kinds and add `relationship`, `plan` and `belief`.
  Each row has one audience: public, private to a named actor, or hidden.
  Index how (`via`) and when (`learned_ms`) its audience learned it.
  Hidden rows have neither. Knowledge acquired after entry is omitted:
  the underlying assertion becomes hidden, not a future delivery.
  Private explanations travel separately from statements under the same
  scope. Neither disclosure chronology nor raw passages enter requests.
  This is not a general multi-witness knowledge graph. Review indirect
  leaks and player-visible wording before accepting.
- A unit requires a unique ID, description, existing owner and a distinct
  applicable custody fact visible to that owner. If a deadline is present,
  cite the active law ID and its exact last permissible source instant
  (`through_ms`). The editor checks that the text really entails this
  constraint. The pack translates it to simulation time using one seed
  millisecond for the world and one for each actor. Expired windows stay
  closed. The host checks the limit without exposing hidden law text.
  There is no automatic inventory extraction, fungible balance or general
  interpreter for secret laws. The first seed batch now requires
  `locations + 2 * actors + units <= 32`. Other version 1 bounds still apply.

The review token binds exact dossier bytes and entry ID. The compiled
document retains a digest of the decoded source text and the review token.
Both are provenance, not a signature. Direct initialization still trusts
the creator to supply reviewed data. The save binds its own canonical bytes.
Do not treat access to the private inspection output or save as player access.

## Guided snapshot

The [offline creator](../getting-started/quickstart.md#creating-from-text)
is a prototype for #139. By default it prepares one version 2 entry named `start`
for the same review, acceptance and role validation as a supplied dossier.
It neither approves integrated publication under #131 nor changes old saves.

- Read one to eight nonempty UTF-8 text files, up to 128 KiB combined.
  For each in order append `source <ordinal> <byte-count> <sha256>`, LF,
  the exact input and LF to the private source. Use byte lengths, not
  markers inside the text, to locate revisions. Paths are not stored.
  The private review cites one-based lines of this combined text.
- Number nonblank passages. The creator names people and places from the
  text, describes them and chooses routes, roles and readings. Only a
  contiguous quotation of a selected line can become a statement.
  Classification, audience, attribution, conflicts and explanations are
  editorial judgments, not inferred facts. Missing goals, knowledge and
  dispositions are unspecified. Mark incompatible alternatives explicitly:
  only one in that group survives. A forecast is comparison material only.
- The default snapshot records selected assertions as effective and revealed at
  entry and, where known, learned then. It does not reconstruct chronology.
  At most 64 readings and 32 active statements are supported. The normal
  reviewed-world size and seed limits still apply. No model is called.
- Inspect the actual review before accepting its exact bytes. Numbered
  alternatives in a resolved conflict can be selected again in memory,
  without changing their source, scope or provenance. Recompute the
  dossier and discard all previous entry approvals before a fresh review.
  A changed decision creates a different origin. Write only into a new
  private directory; an interrupted write may leave incomplete files.
  Write and sync the versioned, count-only `edition.json` before any
  origin. A marked directory is not ready for the player picker until
  all declared origins validate. This is not an atomic directory write
  or authentication. Markerless legacy editions and direct origins keep
  their existing behavior. Restore a complete copy or retry in a fresh
  directory, never treat partial output as a save.

## Guided initial inventory

The private creator can replace one entry's named holdings. The item label
quotes a selected active fact, and the creator chooses its existing holder.
The reviewed-world compiler still checks custody scope, distinct cited
facts and the seed capacity. A fact only unknown at entry is not custody
evidence for that holder. The console enters no deadline.

Updating the list or its underlying readings invalidates confirmations
for the entire dossier. If a changed reading leaves a holding invalid, the
editor shows the old citation without an approval token. Its author can
replace or remove the holding, restore the reading or cancel creation.
The generated origins use existing save, initialization and replay paths.

## Dated entries from the same readings

In [timeline mode](../getting-started/quickstart.md#comparing-starting-times),
the creator supplies one or more strictly increasing starts. Each uses the
same initial setting, cast, profiles, positions and offered roles. During
private review, an author may adjust the offered roles and starting
positions independently for each start. Any existing cast member can
start at a different existing place without becoming playable. Position
changes use the existing seed and require reapproval of the entire edition.
Select only shared readings. Use dated assertions for changing knowledge
or plans. Choose between competing readings once for the whole source.
Treat successive states as independent readings with disjoint intervals.

Record an inclusive start, optional exclusive end and source disclosure
for each reading except a comparison-only prediction. For a known audience,
also require a learning instant inside the interval and its basis, even
when selecting only earlier starts. For a later account of a past event,
date the account separately. Hidden readings have no learning instant.
These are editorial choices, not inferred dates or scheduled deliveries.

The creator submits one version 2 dossier to the existing compiler. Use
`start`, `start-2`, etc. with separate world IDs, review tokens and unbound
origins. The private preview's `entry_scope` is null for omitted rows and
shows the compiled audience for active rows. Require independent confirmation
before writing any files. The player can recall the effective and learned
times of a private reading when different, not the source disclosure date.
No change to save, request, replay or digest formats.

## Comparing reviewed starts

The author-only comparison reads one bounded dossier and uses the same
compiler preview for both entry numbers. It compares each original indexed
assertion, in source order. A changed row labels the interpreted claim as
`statement_text` and the cited original line as `source_passage`, with
its one-based `source_line`. The claim need not be a verbatim quotation.
It does not infer that two claims mean the same thing, count a forecast as
an accomplished event, or treat a promised disclosure as someone's learning.
Unresolved slots and pending assertions remain visible; no row can confer
approval.

The report keeps disclosure and the recorded learning date distinct from
the compiler's applicability and candidate audience. An omitted or
unresolved claim does not establish that a person knows nothing. An absent
learning date, an inactive assertion or an unresolved entry has no settled
learning status in the report. Compare the starting setup separately from
the readings; different entry and world IDs alone are not a setup change.
This path reads only that local file, returns no acceptance token and writes
no origin or save.
