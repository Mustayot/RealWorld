---
name: rw-interface-design
description: Design or materially revise a RealWorld Rust module interface, dependency seam, ownership or test surface. Use when callers or invariants change, not for ordinary internal edits.
---

# Interface design

- Read the real callers, current contract, relevant ADRs and tests. Identify cohesive responsibility, required variation and the knowledge callers need: input types, authorization, identity, ordering, lifecycle, errors, durability and concurrency.
- Prefer a substantial cohesive implementation behind a small understandable interface. Hide representation and incidental sequencing, not contractual guarantees. Keep changes local, dependencies directed and unrelated responsibilities separate. Prefer explicit Rust ownership, typed results, concrete implementations and narrow visibility.
- For consequential or uncertain choices compare the existing design and materially different alternatives using short caller examples. Consider misuse resistance, locality, coupling, migration and behavioral test cost. Choose within delegated authority; do not require parallel designers or a fixed number of alternatives.
- Keep in-process computation concrete. Reuse existing SQLite/loopback fixtures for local integration. Introduce an internal seam or injected dependency when actual variation, fault isolation or a required contract justifies it; avoid speculative traits and pass-through layers. Keep the public surface curated and preserve the sole provider admission path.
- Verify observable behavior through the narrowest appropriate interface, including negative, lifecycle and fault cases. Use internal tests where needed for invariant or failure coverage without exposing internals. Retire redundant tests only with justified equivalent coverage; never weaken research, authorization, privacy, replay, ownership or source-lineage guards.
- Implement and validate the selected design when authorized. Document a durable contract decision in the existing ADR structure when warranted; do not manufacture documents or change protected contracts by implication. Follow [repository invariants](../../../AGENTS.md) and [build matrix](../../../docs/development/build-and-test.md).
