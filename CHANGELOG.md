# Changelog

All notable changes to this project are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
a semantic package version plus a separate research snapshot name.

## [Unreleased]

### Added

- Distinguish explicit `/silent`, `/step` and `/wait` requests in quiet
  [ordinary play](docs/decisions/adr-0009-interactive-pacing.md) without
  displaying an internal world clock.

- Reconsider an existing conflict at [creator review](docs/getting-started/quickstart.md#creating-from-text)
  without re-entering the source. A change requires reapproval of every
  starting point before any files are written.

- [Compare reviewed starts](docs/decisions/adr-0007-source-interpretation.md#comparing-reviewed-starts)
  from the same local dossier without writing an origin. See what changes
  in source evidence and starting setup before approving an entry.

- Choose [source-backed starting possessions](docs/getting-started/quickstart.md#adding-starting-possessions)
  in the private creator review without editing a world file. Each start
  has its own list and any edit requires fresh confirmation.

- [Compare starting times](docs/getting-started/quickstart.md#comparing-starting-times)
  in one private source review. Distinguish when a fact held, when the
  source disclosed it and when the selected character learned it.

- [Build a private starting point](docs/getting-started/quickstart.md#creating-from-text)
  from local text, choose between competing readings and enter through
  the offline role picker without writing world data by hand.

- Choose a compiled [starting point inside a creator edition](docs/getting-started/quickstart.md#choosing-a-role)
  in `visit` without having to find individual files. The menu uses
  authored times, not a saved world's clock or the private source review.

- Retrieve older [witnessed places](docs/decisions/adr-0011-receipt-recall.md#ordinary-player-place-cues)
  by name during ordinary player interpretation without making them routes.

- Distinguish ordinary NPCs' starting perspective from later plans,
  beliefs, associations and disclosure choices. Check citations for
  [private changes](docs/decisions/adr-0012-personal-continuity.md).

- Recover [linked older testimony](docs/decisions/adr-0011-receipt-recall.md)
  in ordinary NPC decisions and interpretations within the existing bounds.

- Start a reviewed life or continue a save or branch through the guided
  Chinese console with `realworld_demo visit`. Use the same menu with an
  [authorized operator configuration](docs/getting-started/quickstart.md#4-authorize-a-real-model)
  without switching to a separate player entry point.

- [Choose a reviewed character](docs/getting-started/quickstart.md#choosing-a-role)
  at entry, recall their past on demand and keep the binding across
  reopen and fork. Existing player identities and histories are unchanged.

- Review indexed [source evidence](docs/getting-started/quickstart.md#reviewing-source-evidence)
  before compiling a selected starting point. Version 2 reviewed worlds
  support individually held units and source-backed handoff deadlines.
  Version 1 worlds remain readable.

- Initialize, reopen, fork and replay owned [reviewed worlds](docs/getting-started/quickstart.md#reviewed-origins)
  with varying rosters and maps. [ADR-0006](docs/decisions/adr-0006-reviewed-worlds.md)
  records the new data format and the Rust fixture accessor lifetime change.

- Send ordinary player attempts intact for scoped interpretation. Bind
  operative changes of position, possession and keyed locks to witnessed
  prior facts rather than a list of allowed causes. See [ADR-0004](docs/decisions/adr-0004-product-consequences.md).

- Support one-decision play and recipient-only handoff notices. The first
  new product transfer upgrades that event and subsequent events to reducer
  v4; older builds cannot continue those histories. See [ADR-0004](docs/decisions/adr-0004-product-consequences.md).
- Bound decision observations independently of full authorized history.
  Ordinary play and command streams now require an explicit
  `--mind-repair once` to initiate a counted follow-up. The registered
  matched and player-silent study policies remain separate.

- Test open semantics through configured, credential-free product sessions. Fresh
  offline forks support explicit local rule enactment; product proposals can cite
  witnessed receipts and governing material. See [history compatibility](docs/decisions/adr-0003-scoped-semantic-material.md)
  and the [preflight and claim limits](research/experiments/open-world-semantics.md).

### Fixed

- Esc discards the parked draft after terminal focus loss. Rejecting a
  multiline paste with no existing draft no longer holds quiet play.

- Keep a speaker's [last scheduled question](docs/decisions/adr-0011-receipt-recall.md#pending-speech-at-a-checkpoint)
  available after a fork. The next decision can see both the original
  words and a reply without treating silence as an answer.

- Keep the giver's [handoff evidence](docs/decisions/adr-0011-receipt-recall.md#outgoing-custody-at-a-checkpoint)
  in ordinary decisions and the player's account after a fork. A report
  remains testimony; a later private transfer stays private.

- Show the player's own receipt-backed speech across forks in the
  [scene account](docs/getting-started/quickstart.md), without changing
  who heard it or treating it as an answer to a pending question.

- Keep the interactive console's response window open after a manual step
  displays an addressed message or delivery, as after a timer step. Read-only
  inspection no longer releases the window. A clarification or incomplete
  interpretation also waits for a player response.

- Keep the offline Demo's synthetic mind updates scoped to the selected actor's
  authorized goal and state instead of assigning the same archive story to
  both worlds. Existing committed history is not rewritten.
- Restore managed activation retries after a pre-commit crash leaves a cold SQLite
  rollback journal on Unix and Windows, without releasing either authority
  reservation. Preflight and fresh diagnostic reads also preserve SQLite's
  process-wide Unix locks.
- Preserve old event bytes and strict v1 replay while using canonical position
  identities for new v2 events. Older builds cannot reopen a stream after its
  first v2 write; see [the reducer decision](docs/decisions/adr-0002-open-reducer-subject-identity.md).
- Recover interrupted Open initialization and eligible seed work, settle
  expired mock calls atomically, keep rejected scheduler changes side-effect
  free, and return a migration anchor consistent with stored replay.
- Preserve clear command outcomes, intentional repeats, exact wait durations,
  authorized fork observations, and decision provenance in the offline Demo.
- Correct offline provider limits, usage reporting, transfer diagnostics,
  statistical bounds and case-specific evidence and smoke verification.

### Changed

- Add a three-arm matched product driver with frozen free-form inputs, per-role
  and aggregate reservation bounds, explicit cold-start phases, and read-only
  accounting for completed, stopped and interrupted opportunities. This is an
  engineering preflight, not a live research finding.

- Add an opt-in command stream for bounded product preflights. Unlike
  interactive play it has no background rounds and stops on operational
  failures without discarding already committed observations.

- Enforce PR title and description structure with an independent lightweight
  check and refresh publication guidance for agents. Do not restart full CI
  for metadata edits or draft-status transitions; retain required engineering
  checks and document the new metadata ruleset context rollout.

- Organize Rust sources into subsystem directories while preserving the single
  package, existing public imports, test identities and executable selectors.
  See the [module map](docs/architecture/module-map.md).
- Group product fixture content by world and keep offline seed publication in
  `src/product/world/seed.rs`. Existing fixture and seed APIs retain their paths.
- Complete the Issue #47 semantic naming migration for active Cargo binary and
  integration-test selectors, CLI help, `CARGO_BIN_EXE_*` callers, current
  workflow commands and Rust module imports. Retain registered evidence IDs,
  protocol/schema identifiers, frozen fixture paths and pinned historical
  workflow selectors; refresh source-lineage and implementation identities.
- Keep player input routing, bounded plans and requested-step reporting in a
  private product module. Model-interpreted input carries the selected plan
  from command dispatch through execution reporting.
- Add native GitHub issue forms, scoped agent navigation and handoffs, and
  shared locked Cargo aliases for targeted development and existing CI.
  Research decisions and authorization remain separate from implementation.
- Add three first-party, on-demand project skills for exploratory decisions,
  architecture review and interface design; avoid external skill dependencies
  and preserve bounded cross-model handoffs and retry/blocker dispositions.

- Added an explicit read-only model catalog command with bounded same-origin metadata queries and pagination across supported protocols.
- Added profile-bound authentication choices, credential-free loopback configuration, and explicit modern Chat Completions parameter selection.
- Added an opt-in native Gemini GenerateContent product wire with model-bound URLs, native authentication, strict candidate validation and separate reasoning-token accounting.
- Added an opt-in native Anthropic Messages product wire with profile-bound protocol selection, native authentication, strict text responses and conservative cache accounting.
- Added an opt-in native OpenAI Responses wire for the product provider path.
- Added a profile-bound user-message layout for configured compatible gateways and shared Chat Completions response interpretation across transports.
- Name active Rust source and regression files by responsibility while retaining
  existing executable and test selectors, public API and research provenance.
  Source-path changes produce new implementation and source-lineage fingerprints;
  historical approvals remain bound to their original implementations.
  G2/G3 source paths also use responsibility names; historical selectors and
  registered library case identities remain usable. Internal scheduler,
  admission, administration and schema helpers use domain names.
- Run Windows offline regressions with per-test timeouts and JUnit reports.
  The required release build and offline Demo smoke run in parallel.
- Schedule the 39 registry stage-binding mutation cases independently.
- Made the product host and model configurable through the approved provider profile. The session remembers the profile digest across restarts.
- Made source-lineage checks accept LF and CRLF in the generated Markdown without changing source-byte hashes.
- Added hash-verified local archive restoration for standalone assets and packaged members.
- Defined repository contribution, documentation and maintenance rules.
- Added repository documentation and new-commit checks, an offline Demo smoke test and a change-sensitive quality workflow.

### Fixed

- Limit player-facing round narration to receipt-backed messages visible to
  that player. Keep raw NPC decisions and authority details in research
  artifacts, including when the round runs in the background.

- Enforce the approved completion-token ceiling for explicitly bounded default
  Chat Completions requests, consistent with the other configured protocols.
- Stop local inference I/O on cancellation, reject ambiguous response
  framing, and distinguish historical pilot role rejection from a valid
  role result with no world effect.

- Reject committed offline seed batches whose proposal differs from the expected
  world fixture, even when the operation keys match.

- Resolve direct player commands and console labels using the selected product
  world. Unknown destinations prompt with that world's public locations.

- Make product replay read an existing, verified history in one SQLite snapshot
  without writer recovery. Product play rejects missing or uninitialized open
  histories rather than creating replacements. Explicit init and fork retain
  their creation semantics.

- Refresh the embedded source-lineage fingerprint when a warm build discovers
  a new Rust source file under `src/`.

- Bound G3 loopback test socket operations and cancel workers on early failure.
  The fault matrix retains its wire and ledger assertions.
- Terminate Windows fixture process trees on timeout and when a direct child
  has exited with descendants still running.
- Preserve Unix SQLite authority locks during activation admission and publication.
- Restored the ordered-wire offline vertical slice and tightened the derived receipt checks.
- Restored offline NPC mind persistence by reading the current-task section of the product wire.
- Added a durable count of captured HTTP responses that includes malformed replies. The legacy slot summary retains its successful-outcome count.
- Reconciled the historical prompt-cache numbers with the Phase 1.1 transport evidence and kept the existing R1 research verdict.
- Fixed BOM-prefixed CLI command parsing and added targeted pause/reopen regression coverage (L-07); this does not certify every writer-epoch scenario.

## [0.1.0-research] - 2026-12-01

Source paths and measurements in this entry refer to the tagged snapshot.

First public research snapshot, tagged `v0.1.0-research` at `5cdc19e`.
The Cargo package version is `0.1.0`; the annotated tag exists, but no GitHub
Release was listed when checked on 2026-12-02. This is not a product release or
research GO. Research verdict remains CONDITIONAL / NOT_READY.

### Added

- Single integrated source tree combining the product layer (`src/product_*.rs`,
  `src/bin/realworld_demo.rs`) with the open-world semantic layer
  (`src/open_*.rs`), the provider transport and admission boundary
  (`src/provider*.rs`, `src/g2_*.rs`), and the research host
  (`src/research_*.rs`).
- Managed transfer capability merged back into the main line: authority fence
  (`src/authority_fence.rs`), authority registry (`src/authority_registry.rs`),
  bundle export (`src/bundle.rs`), strict bundle import and staged destination
  import (`src/bundle_import.rs`), the four corresponding CLIs, 18 managed
  transfer integration tests, and 277 frozen bundle-guard fixtures.
- Compile-time source-lineage fingerprint: `build.rs` hashes every `src/**/*.rs`
  byte in ordinal path order under the domain prefix
  `realworld-source-lineage/1` and exports it through
  `implementation_manifest::source_lineage_digest()`.
- `scripts/gen_source_lineage.ps1` and `SOURCE_LINEAGE.md`, so a reviewer can
  see which files the fingerprint covers without reading the build script.
- Operator runbook (`docs/development/operator-runbook.md`) registering every `#[ignore]`
  test with an inline reason string.

### Changed

- Project renamed from AfunWorld to RealWorld across the crate name, binaries,
  environment prefixes, temporary-directory prefixes and CLI text.
- Default feature set made buildable again. The live HTTP transport constructors
  are now gated on `live-model` rather than `research-pilot`, so
  `cargo check --all-targets` succeeds without features.
- G2 admission and source-oracle readers migrated from the pre-product
  single-envelope provider wire to the ordered `model-context/2` layout.
- Two report fixtures that carried pre-computed derived digests replaced with
  templates; the digests are now materialized at run time from the candidate,
  which keeps the byte-for-byte identity checks intact.

### Fixed

- Reject committed offline seed batches whose proposal differs from the expected
  world fixture, even when the operation keys match.

- Library and integration tests that read the research envelope out of a
  provider wire user message, a message shape that no longer exists.
- `study_runner` fixtures that previously failed with
  `INVALID_PROVIDER_RESPONSE`; they pass in the recorded measurements above.

### Known issues at the tagged snapshot (historical)

- `/resume` on a reopened product session reports `WRITER_NOT_ACTIVE`. Inherited
  from the pre-closeout binary, reproduced there, open at the tagged snapshot; the later BOM parsing fix is recorded under Unreleased.
- Model identity is `LABEL_VARIANT_UNVERIFIED`.
- 17 tests are `#[ignore]`d behind an operator runbook; none hides a failure.
- `tests/wp5b2a_export.rs` requires `.git` because it reads `git rev-parse HEAD`.
- Residual pre-product wire readers remain in three CLI runbook paths; they are
  listed in [docs/limitations/known-limitations.md](docs/limitations/known-limitations.md).

### Historical verification at the tagged snapshot

Measurements recorded for this version, with the toolchain rustc/cargo 1.99.1,
rustfmt 1.10.0 and MSVC 17.14 on Windows:

| Check | Result |
| --- | --- |
| `cargo check --all-targets` (no features) | 0 errors |
| `cargo test` (no features) | 574 passed, 0 failed, 4 ignored |
| `cargo test --features research-pilot,offline-admission` | 697 passed, 0 failed, 17 ignored |
| `cargo fmt --check` | passes |
| `cargo clippy --all-targets --features research-pilot,offline-admission` | 0 errors, ~419 pre-existing style warnings |
| `cargo build --release --features research-pilot,offline-admission` | 15 executables; `realworld_demo.exe` 11,014,656 bytes |

See [docs/development/build-and-test.md](docs/development/build-and-test.md) for
the commands and the feature matrix behind these numbers.
