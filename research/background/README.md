# Background: why this prototype exists

The project tests one architectural claim: an open-world role-play world can
let a language model judge semantics while the program keeps trusted history.
Five research questions operationalize that claim. This document states the
questions, product constraints fixed before research and phase timeline.

## 1. Claim to be tested

**The LLM judges world semantics; the program maintains trusted history**
(ADR-0001, decision ID OPEN-2026-10-26, E0002, E0036).

The claim is not merely to build an RP product. It is that this division is
engineering-feasible and semantically valid. The five research questions
below make it falsifiable.

## 2. Research questions

| ID | Proposition | Falsification condition (summary) | Experiment group |
| --- | --- | --- | --- |
| RQ1 Sustainability and pause | An autonomous chain with fixed 5 NPCs / 3 locations / 1 authoritative world can run continuously, reopen after pause and retain one valid writer | Two writers, inexplicable reopened state or inability to continue the autonomous chain | G1 |
| RQ2 Cognition isolation and propagation | Private NPC cognition is isolated; legitimate propagation and correction are traceable; unreachable counterfactuals have an outlet | Private cognition leaks into another view, propagation is untraceable or counterfactuals cannot be expressed | G2 |
| RQ3 Free intervention and causality | Player/admin interventions generate attributable world causality through real models rather than being absorbed by a fixed action table | Input reduced to existing actions, causality unattributable or batch cannot complete | G3 |
| RQ4 Long-term personality | Personality has inertia, can evolve and changes influence subsequent decisions | Drift unmeasurable, changes do not affect decisions, or no second model/blind assessment | G4 |
| RQ5 Open-world semantics | The LLM genuinely judges world semantics; the program maintains trusted history | Only fixed actions or hardcoded outcomes, branches do not change outcomes, or unspecified details cannot become precedents | SEM-01…05 |

Original questions: E0001, E0002, E0026, E0036. Original SEM criteria: E0105.

**Note:** RQ1–RQ4 ask whether this route works in engineering and behavior;
RQ5 is the core of the open-world claim. All five RQ5 criteria are BLOCKED;
the claim is currently **unproven** (E0119).

## 3. Product constraints fixed before research

R0 established six product confirmations (M1-C / Q17-A / EDITING-B /
OBSERVATION-B / PERSONALITY-B / R1-B), technical preferences and D01–D10
(E0001, E0010). These address requirements, not RQ1–RQ5:

- Separate storage of facts, cognition and narration.
- Windows first.
- Fixed scale: 5 NPCs / 3 locations / 1 authoritative world.
- Three editing levels: bounded rejudgment before display, explicit editing
  after display, and no silent changes to history.
- The technical stack is a preferred direction, not a frozen stack; final
  adoption depends on R1 verification.

Meeting product requirements does not establish research propositions.

## 4. Timeline (only dates supported by originals)

| Date | Event | Evidence |
| --- | --- | --- |
| 2026-10-24 | R0 close: six product confirmations + D01–D10; revised R1 technical validation specification; WP0 parameters/contract/gates | E0001, E0010, E0026, E0027 |
| 2026-10-25 | WP1 scoped sign-off; WP2-A independent review; WP3-A1 scoped acceptance | E0041, E0044, E0047 |
| 2026-10-26 | OPEN-2026-10-26 + ADR-0001 accepted (architectural direction established) | E0002, E0036 |
| 2026-10-29 | WP4 architecture gate → `WP4_R1_PROTOTYPE_ACCEPTED_LOCAL` | E0051, E0052 |
| 2026-10-29…11-10 | WP4a repeated reviews (V9→V15_5 accepted, explicitly not claiming all G1–G4 passed) | E0053–E0057 |
| 2026-11-11…11-18 | WP5 (bundle/authority/managed transfer) + WP5C; license review | E0173–E0177, E0133, E0134, E0169 |
| 2026-11-26…11-27 | G3-C0 offline gate → C1/C1R2/C1R3(004)/C1R4(005) live batches; 005 stopped on invalid schema | E0090–E0097, E0061–E0063, E0129, E0130 |
| 2026-11-27 | Closure contract Rev2 (added SEM-01…05); delivery verdict `NOT_READY` | E0103–E0116 |
| 2026-11-28 | Multiple delivery rounds (including review; package content bytes unchanged) | E0239–E0244 |
| 2026-11-29 | G1 multi-NPC Pilot08: completed 10/10 real POSTs | E0206–E0208, E0212 |
| 2026-11-30 | Three cache-specific rounds + product delivery staging | E0180–E0201 |
| 2026-12-01 | Engineering closeout: capability archaeology, integration, validation and documentation (this repository) | — |

## 5. Further reading

- [Methodology](../methodology/README.md): evidence grading and quotable numbers.
- [Experiments](../experiments/README.md): experiments and result scope.
- [Results](../results/README.md): verdict and credibility.
- [History](../history/README.md): version lineage and why two capability
  chains never coexisted.
