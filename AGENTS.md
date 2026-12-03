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

Read first:

1. [docs/development/build-and-test.md](docs/development/build-and-test.md) — the real commands and the feature matrix.
2. [docs/architecture/module-map.md](docs/architecture/module-map.md) — where code lives.
3. [docs/limitations/known-limitations.md](docs/limitations/known-limitations.md) — what is not proven and what is broken.
4. [docs/decisions/adr-0001-llm-world-semantics.md](docs/decisions/adr-0001-llm-world-semantics.md) — the architectural decision everything else follows from.

## Invariants

Changing any of these is an architecture change and needs a decision record, not
a patch.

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
7. **No silent test shrinkage.** Tests are not deleted, assertions are not
   loosened, and `#[ignore]` is used only with an inline reason string that
   describes the operator material or authorization the test needs.

## Repository language

English is the canonical language for active engineering and research
documentation, agent instructions, work plans, task specifications, handoffs,
review and validation reports, code comments, commit messages and PR
descriptions. Use English for inter-agent engineering communication. Direct
communication with the maintainer may use their preferred language.

Preserve the bilingual root declarations and public technical overviews.
Do not translate or rewrite immutable evidence, fixtures, original quotations,
historical records or legally constrained material merely to comply with this
policy. Follow the [documentation policy](docs/development/documentation-style.md)
for scope and exceptions.

## Maintenance rules

- Follow [the coding style guide](docs/development/coding-style.md) for new
  and modified code. Review the combined diff against it before acceptance.
- Keep the public surface curated in `src/lib.rs`; do not widen exports merely
  to simplify tests. Stable error codes are contractual; never repurpose them.
- Trace downstream readers before changing provider wire shapes. Add tests
  that fail without the change; network tests require explicit operator
  authorization and must not run in the ordinary suite.
- Follow [CONTRIBUTING.md](CONTRIBUTING.md) for commits, PRs, integration and
  release mechanics, and [the build matrix](docs/development/build-and-test.md)
  for change-specific validation. Never use `--all-features`.
- Establish the starting HEAD, tracked tree and worktree status. Preserve
  unrelated changes. Investigate and fix in-scope problems rather than handing
  them off; report commands, exits, evidence and unresolved blockers honestly.
- In parallel work, assign disjoint file ownership before editing; coordinate
  shared files with the integrator. The integrating agent independently
  reviews the combined diff and reruns applicable validation. A worker report
  is not acceptance evidence.
- Use [the documentation policy](docs/development/documentation-style.md).
  Preserve the root READMEs as project declarations; technical claims belong
  in the overview. Update linked canonical facts and paired translations.
- Preserve fixture bytes, frozen evidence, historical records and authorization
  boundaries. Do not normalize the whole repository. Do not commit generated
  runtime databases, logs, credentials or operator material. See
  [the evidence boundary](docs/evidence/README.md).
- Regenerate `SOURCE_LINEAGE.md` with
  `pwsh -File scripts/gen_source_lineage.ps1` when source bytes change.
  The runtime fingerprint is computed by `build.rs`, not read from Markdown.

## Claims that must not appear

- That the research verdict is GO, or that the project passed research review.
  The verdict is CONDITIONAL / NOT_READY.
- That model identity is verified: it is `LABEL_VARIANT_UNVERIFIED`.
- That this research prototype is production ready or generally available.
- That historical measurements are fresh test results, or that unrun checks
  passed.

Engineering closeout and R1 research adjudication are separate. Preserve
scope, evidence identifiers, failures and NOT_RUN distinctions. A change to
research authorization, immutable history or another invariant requires a
separate explicit decision, not a maintenance workaround.
