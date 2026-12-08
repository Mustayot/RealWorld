# ADR-0001: The LLM judges world semantics; the program maintains trusted history

- Status: Accepted
- Date: 2026-10-26
- Decision ID: OPEN-2026-10-26
- Evidence: E0002 (original direction), E0036 (ADR accepted), E0105 (SEM clauses)
- Scope: the architectural direction of the entire codebase

## Context

A role-play world needs two conflicting properties:

1. **Open semantics.** Player input is natural language. The world must accept
   actions, objects and relationships not enumerated in advance. A fixed action
   table cannot do this: unlisted input is either reduced to a finite action or
   rejected.
2. **Trusted history.** Each event must have exactly one record that can be
   reviewed, traced and replayed afterward. Granting state-write access to a
   component capable of fabricating content makes history untrustworthy.

Historically, both requirements were implemented using the same set of fixed
effect primitives (the WP1–WP3 `src/legacy/runtime/mod.rs` / `src/legacy/action.rs` path).
It ensured trustworthiness but confined openness to effects anticipated by the
developer.

## Decision

Separate semantic judgment from history maintenance so each component does
only what it can do correctly:

- **The LLM judges semantics:** what an utterance means, what an action is, how a
  conflict is adjudicated, how an unspecified setting is filled in, and what an
  NPC believes.
- **The program maintains trusted history:** identity, numbering, time, ordering,
  idempotency, write authority, event chains, projections and atomic commits.

Specific constraints:

1. Model output can only be a **proposal** (`OpenProposal`, schema
   `r1.open/1.0`), never history.
2. Proposals must pass admission validation (`OpenValidator::validate`) before
   entering reduction.
3. Reduction must be deterministic: the same event chain yields the same
   projection, independently of the clock, environment or model.
4. The program accepts no model-writable state interface and no SQL submitted
   by callers.
5. Private cognition and public facts are stored, authorized and projected
   separately; leak tests protect this boundary.

## Consequences

### Positive

- Openness is no longer bounded by what the developer anticipates; adding
  semantics does not require adding enum variants.
- History remains mechanically verifiable: hash chains, idempotency keys,
  atomic commits and deterministic replay remain unchanged.
- Failures are attributable: invalid model semantics are rejected at admission
  with stable error codes and history remains clean.

### Negative and costs

- **Semantic quality becomes a research question, not an implementation
  question.** Correct mechanisms do not imply a plausible world; RQ5 /
  SEM-01…05 are intended to test this and are currently all BLOCKED.
- An uncontrollable external dependency (the model) requires authorization,
  admission, ledgers and model identity handling.
- Performance and cost are no longer local: one `/wait` means five calls.
- Coexistence of the legacy `Runtime` path and the open semantics layer expands
  the maintenance surface. The legacy path cannot be removed; it carries early
  crash recovery, branching and compatibility evidence.

### Neutral but essential

- The program judges proposal validity, not plausibility. It can reject invalid
  proposals but not absurd ones that satisfy the contract.
- The project can therefore claim only that program-side contracts hold, not
  that world semantics hold.

## Rejected alternatives

| Alternative | Reason for rejection |
| --- | --- |
| Fixed effect primitives only | Cannot accept unlisted inputs; the open-world claim fails |
| Model writes state directly | History is untrustworthy: cannot be reviewed, replayed or attributed |
| Model writes state plus retrospective audit | Audit detects but cannot prevent; silently changing history after display violates invariants |
| Fixed primitives plus model-selected parameters | Still a finite action set with outsourced selection; semantic openness does not increase |

## What this ADR does not decide

- Which model to use or how to verify model identity (see
  `LABEL_VARIANT_UNVERIFIED`).
- Whether the research succeeds. An ADR is a design decision; SEM is an
  experimental question. Neither substitutes for the other.
- Concurrent multi-device writes, production deployment or compatibility
  guarantees.

## Implementation locations

| Constraint | Implementation |
| --- | --- |
| Proposal format | `src/open/wire.rs` |
| Admission criteria | `src/open/semantics.rs` |
| Deterministic reduction | `src/open/reducer.rs` |
| Atomic commit | `src/open/storage/mod.rs` |
| Sole outbound network authorization path | `src/model/permit.rs`, `src/model/http.rs` |
| Private cognition isolation | `src/product/view.rs`, `src/open/observation.rs` |

See [open semantics](../mechanisms/open-semantics.md) for mechanism details.
