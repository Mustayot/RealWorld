# AGENTS.md

Maintenance guide for anyone, human or automated, working in this repository.
It states the invariants that must not be broken and the house rules for
documentation. It contains no operational secrets, no machine-specific paths and
no private data.

## What this repository is

An LLM-driven open-world role-play research prototype in Rust. The model judges
world semantics; the program maintains trusted history. The authoritative record
is a hash-chained event log. See [README.md](README.md) and
[docs/architecture/overview.md](docs/architecture/overview.md).

Use the references relevant to your change:

1. [docs/development/build-and-test.md](docs/development/build-and-test.md) — the real commands and the feature matrix.
2. [docs/architecture/module-map.md](docs/architecture/module-map.md) — where code lives.
3. [docs/limitations/debt-inventory.md](docs/limitations/debt-inventory.md) — current debt, capability gaps, priority, evidence and ownership; [known limitations](docs/limitations/known-limitations.md) retain technical and historical detail.
4. [docs/decisions/adr-0001-llm-world-semantics.md](docs/decisions/adr-0001-llm-world-semantics.md) — the architectural decision everything else follows from.

## Agent skills

- Start from the issue, existing PR and actual checkout. See
  [agent workflow](docs/development/agent-workflow.md) for readiness,
  bounded delegation, targeted checks and blocked-work recovery.
- **Issue tracker:** [GitHub Issues](docs/agents/issue-tracker.md).
- **Domain docs:** [canonical vocabulary and ADRs](docs/agents/domain.md).
- **Skills:** use the [automatic selection guide](docs/agents/skills.md)
  to load only the matching project skill without a user command.
  Skip skills for routine bounded work. Repository invariants and authorized
  scope take precedence.
- Model, provider, reasoning effort and budget are maintainer choices.
  Do not select or change them on the maintainer's behalf.
- Unanswered human decisions or missing authorization block dependent work.

## Invariants

Record the architectural decision when changing any of the following contracts.

1. **Fail closed.** An unknown, unbound, expired or ambiguous condition stops the
   operation with a stable error code. There is no implicit retry and no
   best-effort fallback in the provider or admission path.
2. **One authorization path to the network.** Every model send goes through
   `ProviderPermit` and, in the research path, the G2 admission ledger. Do not add
   a second transport entry point, a debug bypass, or an adapter that constructs
   an apparently valid permit.
3. **History is immutable once committed.** Corrections are new events. Replay
   must reproduce the same projection from the same committed log, with no model
   call.
4. **Write ownership is fenced.** A world has one active writer epoch at a time.
   Managed transfer seals the source before a destination may activate; managed
   stores refuse legacy immediate writes.
5. **Identity is host-side.** Actor identity, world identity, branch identity,
   job identity and request digests are computed by the trusted host, never read
   out of model output.
6. **Private cognition stays private.** Role views are scoped; an actor sees its
   own mind, its location, and its receipts. Leak tests exist and are not to be
   relaxed.

## Test coverage

**No concealed regression or coverage loss.** Do not delete tests, weaken
assertions or reduce required validation to obtain a pass. Tests may be
replaced, consolidated or retired for justified reasons, such as redundant
coverage or approved changes to supported behavior. Preserve applicable
regression coverage and record the rationale and evidence in review.
Preserve frozen research evidence. Use `#[ignore]` only with an inline reason
identifying required operator material or authorization.

## Repository language

Write active engineering work and inter-agent handoffs in English. Direct
communication may use the maintainer's preferred language. The
[documentation policy](docs/development/documentation-style.md) defines the
scope, bilingual surfaces and evidence exceptions.

## Maintenance rules

- Prefer the smallest sufficient change, not the smallest diff. Resolve root
  causes completely; do not sacrifice correctness, safety, task completeness,
  architectural integrity or maintainability to reduce the change size.
  Include necessary refactoring and justify its scope in review.
- Follow [the coding style guide](docs/development/coding-style.md) for new
  and modified code. Review the combined diff against it before acceptance.
- Keep the public surface curated in `src/lib.rs`; do not widen exports merely
  to simplify tests. Stable error codes are contractual; never repurpose them.
- Place new implementation modules under their owning subsystem, not at the
  crate root. Follow the [module ownership rules](docs/development/coding-style.md#module-organization)
  for existing compatibility declarations, visibility and test identities.
- Trace downstream readers before changing provider wire shapes. Add tests
  that fail without the change. Ordinary tests may use a self-contained
  loopback fake. Calls to real providers require explicit operator
  authorization and run outside the ordinary suite.
- Follow [CONTRIBUTING.md](CONTRIBUTING.md) for commits, PRs, integration and
  release mechanics, and [the build matrix](docs/development/build-and-test.md)
  for change-specific validation. Never use `--all-features`.
- Commit and push each coherent phase of authorized work to your own topic
  branch before waiting for full validation or independent review. Follow
  [the durable checkpoint rules](CONTRIBUTING.md#durable-topic-checkpoints)
  for long-running work, exact-SHA review and recovery from interruptions.
- Establish the starting HEAD, tracked tree and worktree status. Preserve
  unrelated changes. Investigate and fix in-scope problems rather than handing
  them off; report commands, exits, evidence and unresolved blockers honestly.
- Use [the documentation policy](docs/development/documentation-style.md).
  Preserve the root READMEs as project declarations; technical claims belong
  in the overview. Update linked canonical facts and paired translations.
- Preserve fixture bytes, frozen evidence, historical records and authorization
  boundaries. Do not normalize the whole repository. Do not commit generated
  runtime databases, logs, credentials or operator material. See
  [the evidence boundary](docs/evidence/README.md).
- Regenerate `SOURCE_LINEAGE.md` with
  `pwsh -File scripts/gen_source_lineage.ps1` when source paths or bytes change.
  The runtime fingerprint is computed by `build.rs`, not read from Markdown.

## Confidentiality

- Keep the identity of development and review models, internal agent names,
  reasoning-effort levels, and execution budgets in private maintainer
  communications. Do not publish these details in issue or PR titles, bodies,
  comments, reviews, commit messages, or repository documentation unless the
  maintainer explicitly authorizes disclosure for that specific purpose.
  Describe work by role and evidence instead (for example, independent
  reviewer, reproduction, validation command, and result). This restriction
  does not remove required product protocol attribution, authorized research
  evidence, or factual toolchain information.
- Before publishing or updating engineering metadata, inspect the actual text
  for incidental development-model disclosure, including quoted handoffs and
  generated summaries. Preserve technical evidence and truthful attribution;
  never invent a reviewer or verification result.
- Keep operational provider profiles, model IDs, endpoints, credentials and
  raw qualification evidence outside the checkout. Preserve frozen research
  records and required protocol attribution.
- Before publishing provider or evidence changes, follow the
  [publication check](docs/development/provider-qualification.md#publication-check).
  Run the public scan and review outgoing commits, PR text and attachments.
  Check configured operator-private inputs when available; if none are
  configured, report NOT_CONFIGURED without requiring a waiver. Share scoped
  findings and limitations.

## Evidence and claim boundaries

- Preserve the recorded R1 verdict, CONDITIONAL / NOT_READY; do not present
  that adjudication as GO or as a passed research review.
- Do not claim verified model identity for records marked
  `LABEL_VARIANT_UNVERIFIED`, or production readiness without supporting
  evidence and an authorized release decision.
- Do not present historical measurements as fresh results or unrun checks as
  passes.
- Support engineering claims with scoped, reproducible evidence in normal PR
  review. Follow the [research methodology](research/methodology/README.md)
  for a new research verdict or a stronger claim about real-model behavior,
  semantic quality or model identity.

Engineering closeout and R1 research adjudication are separate. Preserve
scope, evidence identifiers, failures and NOT_RUN distinctions. A change to
research authorization, immutable history or another invariant requires a
separate explicit decision, not a maintenance workaround.
