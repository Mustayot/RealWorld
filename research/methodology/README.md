# Methodology: evidence grading and citation

Evidence is graded by layer, not by the last report. Four layers exist:
contract, offline determinism, real model and verdict. Claims may be read
only at the layer that produced them. Each evidence row carries confidence
and publication eligibility; this document defines both and quotation rules.

## 1. Four evidence layers

Evidence strength must be read by **layer**, not by recency of reports:

| Layer | Contents | Establishes | Does not establish |
| --- | --- | --- | --- |
| Contract | Closure contract Rev2 (00–08), five-gate adjudication, case matrix, blockers | Requirements and criteria | Requirements satisfied |
| Offline determinism | Cargo tests, GOLD-MOVE demo, mock autonomy, three G3-C0 offline branches | Mechanism existence, consistent state machine, deterministic replay | Semantic quality or model behavior |
| Real model | Real provider calls (C5S / C4D / C1R2 / C1R3-004 / C1R4-005 / Pilot08 / live cache) | What happened under the batch conditions | Generalizability, model identity or semantic correctness |
| Verdict | Five gates + 60-case matrix + blockers | Current adjudication and remaining work | Parts of adjudication not supported by rerun evidence |

Cite historical PASS / ACCEPTED only within their original scope;
**do not promote them to Verified**.

## 2. Status and confidence

Research records use three confidence levels alongside, not in place of,
the five capability terms:

| Confidence | Meaning |
| --- | --- |
| `confirmed` | Closeout directly checked bytes, hashes or original wording |
| `provider-reported` | Reported by provider/model, not independently verified |
| `unverified` | Historical claim only, not rechecked during closeout |

Citation rules:

- **Directly quotable** (byte-level reviewable): SHA-256, byte counts, process
  exit codes, ledger slot states and Boolean declarations such as
  `credential_included=false`.
- **Label as provider-reported:** token usage, cache hit rate, model
  self-reported identity.
- **Historical claims only:** early work-package acceptance, partial passes
  and reviews, not rerun during closeout.
- **Not evidence of a conclusion:** survey judgments or the word PASS alone.

## 3. Five capability terms in research records

Research and code documentation share the same terms: Implemented, Verified,
Experimental, Unsupported, Unresolved. See
[terminology](../../docs/development/terminology.md).

Research-specific rules:

- **Verified** is limited to engineering and local determinism, with scope
  stated explicitly.
- Real-model findings are at most **Experimental**.
- A claim refuted by evidence is **Unsupported**; give the counterevidence
  ID. Insufficient evidence is **Unresolved**; state the resolution action.

## 4. Reproduction methods and limitations (state together)

| Verification target | Reproduction method | What cannot be claimed |
| --- | --- | --- |
| Engineering build and tests | `cargo check --all-targets` and `cargo test`, both feature configurations | Research passed |
| Offline product behavior | `realworld_demo init/play/replay`, compare transcript and trace | Real-model behavior |
| Managed transfer | Rerun black-box processes using E10 commands | Full WP5/WP6 pass |
| Live batch | **New authorization required** (no current A3/A4 grant) and rebuild provider schema contract | Historical batches cannot be replayed |
| Cache | Rerun deterministic request-set diagnostics (credentials read in memory only) | Hit-rate denominator varies with request count; no cross-round comparison |

## 5. Reproduction limitations

1. The active mainline came from an archived delivery without Git metadata;
   historical branch / HEAD / clean tree cannot be independently verified
   (E0123).
2. The 005 post-stop source and executable are not an independently verified
   executed build (E0129, original item 2).
3. Some original historical execution environments are incomplete. Copies
   corroborate one another but cannot establish live-file immutability
   (E0129, original item 5).
4. Model identity remains `LABEL_VARIANT_UNVERIFIED` (E0219).
5. Cache counts are provider-reported, with no upstream trace or
   time-to-first-token measurements (E0180).

## 6. Citation policy

- Attach `E####` to research conclusions, `CAP-###` to capabilities,
  `T####` to tests and `V##` to versions.
- Provide IDs and stable links, **not copies of large ledgers**.
- State confidence and publication eligibility when citing evidence
  (see [evidence](../evidence/README.md)).
- When citing a gate pass, include blockers so the scope is not mistaken
  for a full pass.
