# Research record

See the [development roadmap](roadmap.md) for current acceptance gates and
offline readiness.

This directory contains the research record accompanying the prototype: its
purpose, evidence grading, experiments and result scope, current verdict,
citation and publication rules, and historical version relationships.
The verdict is **CONDITIONAL / NOT_READY**. Nothing here is a GO.

Research facts are separate from code documentation. Conclusions from code
inspection (mechanisms exist, build and replay) cannot substitute for
research conclusions (whether semantics hold, personality is effective,
or the open-world claim is established).

The [debt and capability-gap inventory](../docs/limitations/debt-inventory.md)
links the frozen research record to current backlog ownership, gate obligations
and evidence-access limits. It does not change the adjudication or authorize
new research.

## 1. Structure

| Directory | Questions answered |
| --- | --- |
| [background/](background/README.md) | Why the project exists; research questions RQ1–RQ5; historical timeline |
| [methodology/](methodology/README.md) | How evidence is graded and cited; which numbers may be quoted directly |
| [experiments/](experiments/README.md) | Experiments run, scope of results and failures |
| [results/](results/README.md) | Current verdict, five gates, 60-case matrix and credibility grading |
| [evidence/](evidence/README.md) | Evidence IDs, publication eligibility (public_eligibility) and redaction rules |
| [history/](history/README.md) | Version lineage (185 deduplicated versions) and capability archaeology |

## 2. Identifier system

Research records cross-reference four stable identifier types. This directory
provides IDs and conclusions, **not copies of the ledgers**.

| Prefix | Meaning | Scale | Example |
| --- | --- | --- | --- |
| `E####` | Evidence item (file or directory package) | 247 historical items, `E0001`–`E0247`; later E0248 below | E0116 five-gate adjudication |
| `CAP-###` | Capability archaeology entry (implementation file family + verdict) | 33, `CAP-001`–`CAP-033` | CAP-010 provider authorization path |
| `T####` | Test ledger item | 290, `T0001`–`T0290` | T0138 product demo identity test |
| `V##` | Deduplicated version | 185 version rows | V17 product-line snapshot |

Additional IDs: `RX-EXP-nn` for experiments in the experiment ledger,
`OQ-nn` for open questions and `D-00n` for closeout decisions.

## 3. Verdict in one sentence

Within the evidence available during closeout, RealWorld R1 is
**CONDITIONAL / NOT_READY**: engineering and local deterministic layers have
reviewable passing records; the real-model product path has three subsequent
bounded runs (E0248, cited after the historical index; its original entry is
not in the public repository); research scenarios have only partial evidence.
Open semantics (SEM-01…05) and long-term personality (G4) have no real evidence
(E0114, E0115, E0116, E0119, E0124).

**Engineering closeout acceptance is not R1 research GO.** These conclusions
have repeatedly been conflated and must be separated:

| Dimension | Established facts | What does not follow |
| --- | --- | --- |
| Engineering (build/test/demo) | Both historical full baseline configurations at `df7b9e4` had zero failures (597 / 719 passed; see [build and test](../docs/development/build-and-test.md)); offline product, authorized live product and zero-model-call replay were exercised | G1–G4 passed or open semantics hold |
| Research (G1–G4 / SEM) | G1 had one exploratory batch with 10/10 real POSTs; G2 had four cells and a C4D comparison; both G3 live batches stopped on failure; G4 had no real batch | R1 GO; G3 H3 is explicitly UNPROVEN |
| Authorization | Historical research gate records are NOT_AUTHORIZED; closeout product verification used separate A4 authorization | Any next live batch requires new authorization; historical approvals do not renew |

## 4. Boundary between research records and code documentation

- **Code documentation** (`docs/`) describes what the system does, how and
  where its limits are. Its conclusion ceiling is that mechanisms hold.
- **Research records** (this directory) describe the extent to which
  evidence supports those mechanisms. Their conclusion ceiling is the
  specific extent to which a batch supports a research proposition.
- The ceilings are not interchangeable. Treating green `cargo test` as
  established open semantics is a common error in this project.

## 5. Publication eligibility

Not all evidence is publishable. In the 247-item historical index,
`public_eligibility` is distributed as `public` (205), `pending-license` (24),
`restricted` (18) and `unknown` (0). See
[evidence/README.md](evidence/README.md) for rules.

This repository **does not contain** original provider request/response
bodies, third-party code copies or credential clues. For review, locate the
archived originals using evidence IDs.
