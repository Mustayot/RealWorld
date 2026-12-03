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

- For the recorded R1 evidence, **Verified** is limited to engineering and
  local determinism, with scope stated explicitly.
- The existing R1 real-model findings are at most **Experimental**. Stronger
  future claims require new evidence and review as specified below.
- A claim refuted by evidence is **Unsupported**; give the counterevidence
  ID. Insufficient evidence is **Unresolved**; state the resolution action.

### Updating research conclusions

The recorded R1 adjudication remains CONDITIONAL / NOT_READY. The following
requirements apply to a new research verdict or a stronger conclusion about
real-model behavior, semantic quality or model identity:

- A defined research scope and applicable acceptance criteria, with changes to
  the governing criteria explicitly recorded and approved before evaluation.
- New traceable evidence satisfying those criteria, including independent
  evaluation, model identity, negative results and limitations where relevant.
- Review independent of the execution owner and explicit maintainer approval
  of the new adjudication. A green CI run or a worker report is not sufficient.
- A separately identified, dated decision with evidence references, scope and
  unresolved blockers. Preserve the original R1 records, verdict and evidence
  identifiers; update current summaries and paired translations consistently.

Existing authorization requirements remain in force. A new research plan or
adjudication does not itself authorize live model calls or replay of failed
batches. See the [R1 results](../results/README.md) for the existing verdict
and resolution conditions.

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
