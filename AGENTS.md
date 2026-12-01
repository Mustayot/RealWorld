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

## House rules for code changes

- Keep the public surface small. `src/lib.rs` re-exports a curated set; internal
  modules stay private. Do not widen an export to make a test easier to write.
- Error codes are part of the contract. They are stable `&'static str` values;
  never make them dynamic and never reuse one for a different condition.
- A change that touches the provider wire layout has downstream readers. Search
  for readers of the envelope before changing a message shape, and update the
  contract tests deliberately.
- New behavior needs a test that would fail without it. Offline only by default;
  anything that reaches the network must be `#[ignore]`d with a reason string.
- Run `cargo fmt --check`, `cargo check --all-targets` and both test feature
  combinations before proposing a change.

## House rules for documentation

The full conventions are in
[docs/development/documentation-style.md](docs/development/documentation-style.md).
The short version:

- English is the primary language of `README.md`; `README.zh-CN.md` is the
  Chinese counterpart and must stay in sync. Deeper documents may be written in
  Chinese with an English abstract.
- Minimal technical research style: state what is measured, how, and its range.
  No promotional language, no decorative emoji, no unverified claims.
- Use the five capability words with their fixed meanings
  (Implemented / Verified / Experimental / Unsupported / Unresolved and
  已实现 / 已验证 / 实验性 / 不支持 / 未解决). Never write "supported" without
  saying which of the five is meant.
- Dates are `YYYY-MM-DD`. Version is `v0.1.0-research` in prose.
- All links are relative and must resolve inside this repository.
- Cite evidence by identifier, do not copy long ledgers into new documents.

## Claims that must not appear

- That the research verdict is GO, or that the project "passed" research review.
  The verdict is CONDITIONAL / NOT_READY.
- That model identity is verified. It is `LABEL_VARIANT_UNVERIFIED`.
- That the system is production ready, generally available, or a product.
- Any performance, coverage, download or CI number that is not reproducible from
  a recorded measurement in this repository.

Engineering closeout passing and the R1 research verdict are separate. Keep them
separate in every document.

## Release mechanics

- Version lives in `Cargo.toml`; the release tag is `v0.1.0-research`.
- `SOURCE_LINEAGE.md` is documentation only and is regenerated with
  `pwsh -File scripts/gen_source_lineage.ps1`. The fingerprint that code checks
  is computed by `build.rs`; the document is never read by code.
- Runtime output (`*.sqlite`, transcripts, logs under `local-run/`) is never
  committed.
- Credentials, approval material and operator evidence directories are never
  committed. `.gitignore` already excludes the usual patterns.
