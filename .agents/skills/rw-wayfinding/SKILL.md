---
name: rw-wayfinding
description: Resolve consequential unknowns and dependent decisions in open-ended RealWorld research or design. Use when the next implementation step depends on unresolved evidence, not merely because work is large.
---

# Research wayfinding

- Establish the destination, existing constraints and the decision that actually blocks progress. Read relevant issue history, [domain docs](../../../docs/agents/domain.md) and evidence; do not reconstruct the whole project.
- Keep a compact map in the existing issue or PR: resolved decisions (links), actionable questions and dependencies, unresolved areas not yet precise enough to plan, and exclusions. No separate map is needed for a small investigation.
- Pick the most informative unblocked question. State what observation would distinguish plausible answers and when to stop. Inspect source and prior evidence first; use primary references, an isolated offline probe or prototype only when it will change the decision. Distinguish observation, inference, uncertainty and NOT_RUN.
- Resolve evidence-backed and delegated choices autonomously, including reversible design choices. For reserved intent, protected contracts, missing authority or research adjudication, record the question, recommendation, evidence and next safe action; stop only the dependent work. Never invent an answer or repeatedly solicit confirmation.
- Record a material decision once in its issue or ADR and link it; expose newly actionable questions as evidence arrives. Create child issues only for useful durable coordination, following [tracker conventions](../../../docs/agents/issue-tracker.md). Implement resolved, authorized slices immediately when useful; no fixed session, ticket or agent count.
- Keep exploratory artifacts isolated from authoritative history and release inputs. Synthetic/offline results do not certify real-model behavior. Follow the [research methodology](../../../research/methodology/README.md) for stronger research claims; no live sends without separate authorization.

Checkpoint the remaining uncertainty and next evidence-producing action only when needed for handoff. Skip this workflow once the route is clear.
