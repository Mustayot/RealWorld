# Open semantics: the model judges semantics; the program maintains trusted history

The model may only propose semantics. `OpenProposal` (`r1.open/1.0`) carries a
disposition and typed changes (`EntityCreate`, `FactAssert`, `FactRetire`,
`UtteranceRecord`, `PrecedentAdd`, `ActorActivate`, `ActionWait`).
`OpenValidator` decides whether a proposal may become history; a deterministic
reducer computes the projection from the accepted event chain. Identity,
ordering, time, source scope and write ownership never come from model output.

## 1. The decision

ADR-0001 (decision ID OPEN-2026-10-26) establishes this division of responsibility:

| Component | Responsibility |
| --- | --- |
| Model | What an utterance means, what an action is, how a conflict is judged, what an NPC believes and how an unspecified setting is filled in |
| Program | Actor identity, world/branch identity, numbering, time, ordering, idempotency, write authority, event chains, projections and atomicity |

Semantics are open and cannot be enumerated in a fixed action table. History
must be trustworthy and cannot be delegated to a component that fabricates
content. The model therefore produces only proposals, which must pass an
explicit gate before taking effect.

The historical WP1–WP3 path used fixed effect primitives: action → predefined
effect → state change. It remains in the code (`src/legacy/action.rs`, `src/legacy/runtime/mod.rs`),
but the product line no longer uses it. The open semantics layer begins in
`src/open/`.

## 2. Proposal shape

Model output is parsed into `OpenProposal` (`src/open/wire.rs`, schema
`r1.open/1.0`):

- `disposition`: `propose` / `clarify` / `reject`.
- `changes`: changes with `op_key` and `source_refs`. Supported operations are
  `entity_create`, `fact_assert`, `fact_retire`, `utterance_record`,
  `precedent_add`, `actor_activate`, `action_wait`.
- `evidence_refs`, `unknowns`: sources cited and uncertainties acknowledged
  by the model.

`source_refs` is not decorative: each change must identify its authoritative
sources, and validation checks each source against the set authorized for the
current call.

A host-authored `local_rule_enact` is a separate administrative input on a fresh
offline child, not an operation the model can propose. Product proposals may
cite the actual actor's sealed retrieval receipt or a visible governing rule ID
in addition to pack refs. A versioned precedent retains its operation sources
as well as its evidence refs. See [scoped semantic material](../decisions/adr-0003-scoped-semantic-material.md).

A `reject` disposition is valid output. The model may refuse execution; the
program must not interpret refusal as executing an empty action.

## 3. Admission: `OpenValidator`

`OpenValidator` (`src/open/semantics.rs`) holds a world-pack snapshot,
`run_epoch`, `writer_generation`, current head and read-set digest, optionally
with a projection. `validate` returns `AdmissionDecision`:

| Decision | Meaning | Next step |
| --- | --- | --- |
| `Ready(ValidatedOpenChanges)` | Valid changes and verified sources | Reduce and commit |
| `NeedsClarification { question }` | Ambiguous semantics require a question | Ask the player/actor; no history write |
| `Rejudge { reason }` | Bounded rejudgment before display | One rejudgment, not an unbounded loop |
| `Rejected { code, reason }` | Invalid | Stable error code; no history write |
| `Paused { code }` | World paused | Caller fails closed with a code such as `WRITER_NOT_ACTIVE` |

Core admission criteria:

1. **Binding:** job / attempt / world / branch / pack digest must match the
   current authorization, or the proposal is rejected.
2. **Baseline:** declared `base_head` must match the head at validation;
   world epoch and writer generation must match, or errors such as
   `STALE_EPOCH` / `WRITER_NOT_ACTIVE` result.
3. **Sources:** each change's `source_refs` must be within the authorized
   source set; private material must not be promoted into public facts.
4. **Structure:** unique `op_key`, references to objects existing in the
   current batch, and bounded text fields.
5. **Visibility:** the program, not the model, decides whose view receives a fact.

## 4. Reduction and commit

Admission is not a write. The sequence is:

```text
ValidatedOpenChanges
   │  src/open/reducer.rs  DeterministicOpenReplay
   ▼
New projection (same input yields the same seq and head_digest)
   │  src/open/storage/mod.rs  OpenCommitter::commit
   ▼
One SQLite transaction: events + projection + receipts + jobs + idempotency keys + outbox
```

- **Reduction is pure:** reads the event chain and projection, not the clock or
  environment, and never calls the model. The same chain must yield the same
  projection digest; this is a prerequisite for trusted replay.
- **Commit is all or nothing:** `OpenFaultPoint` enumerates transaction
  injection points (after events, projection, receipts, jobs, idempotency,
  outbox and at branching stages). Tests force crashes there and verify that
  reopening yields the old or new state, never partial history.
- **Idempotency:** `open_v1_jobs` uses `idempotency_key` and `request_digest`
  to prevent duplicate commits. A repeated request returns an existing-result
  response instead of a second event.

## 5. Private cognition and narration

- **View filtering:** actors see only their authorized views
  (`src/product/view.rs`, `src/legacy/view.rs`). Mind state is stored in
  `open_v1_mind_state` / `open_v1_mind_updates` and partitioned by actor on read.
- **Communication reachability:** before speech,
  `validate_product_communication` checks whether recipients and speakers
  share a reachable location. Unreachable recipients are not added to events.
- **Narration gate:** `SafeNarrationGate` (`src/open/narration.rs`) filters
  before display. Errors after display may be corrected only by new events,
  not by silently rewriting history.
- **Observation barrier:** authorized observations and `ObservationPointKind`
  in `src/open/observation.rs` determine whose perspective can see an event.

## 6. What this mechanism does not prove

These boundaries are essential to interpreting the code:

- SEM-01…05 are all BLOCKED in the authoritative case matrix (E0105, E0119).
  Mechanisms are implemented, but there is no evidence that real models
  satisfy open semantics.
- Both real G3 batches stopped on failure: one HTTP 200 with empty content,
  another HTTP 200 with invalid provider schema (E0062, E0063, E0129, E0130).
  Neither batch establishes the G3 causal or SEM acceptance claims.
- Offline demonstrations and tests use fixtures or mocks. Subsequent scoped
  product A3 observations include two accepted ActorIntent events, but do not
  establish novel semantic operations, general reliability or research
  qualification. See the [provider qualification](../development/provider-qualification.md)
  and [debt inventory](../limitations/debt-inventory.md).
- The product world explicitly advertises blocked cabinet registration and
  archive access, unsupported authority-level location checks for unlock and
  communication, and unsupported recipient inventory observation for typed
  transfers. GAP-014 tracks these separately from general SEM qualification.

This document describes **program-side contracts**, not research conclusions.

## 7. Where to make changes

| Change | Location |
| --- | --- |
| Operations expressible by proposals | `OpenChange` in `src/open/wire.rs` |
| Admission criteria | `OpenValidator::validate` in `src/open/semantics.rs` |
| Projection fields | `OpenProjection` in `src/open/domain.rs` |
| Reduction semantics | `DeterministicOpenReplay` in `src/open/reducer.rs` |
| Commit order and fault points | `OpenCommitter::commit`, `OpenFaultPoint` in `src/open/storage/mod.rs` |
| Visibility | `src/open/observation.rs`, `src/product/view.rs` |
| Pre-display filtering | `SafeNarrationGate` in `src/open/narration.rs` |

Changes here can alter the history format. Any history-format change requires
updating replay assertions and the decision record together (see
[ADR-0001](../decisions/adr-0001-llm-world-semantics.md)).
