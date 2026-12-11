# Build and test

For current engineering acceptance dispositions, remaining verification
obligations and dependencies, use the [debt inventory](../limitations/debt-inventory.md).
Measurements and historical test inventories below apply to their recorded
source revisions; they are not fresh execution results or research gate passes.

Historical measurements cover two feature configurations: empty (default)
and `research-pilot,offline-admission`. Fourteen integration test files
compile only under `offline-admission`, two only under `live-model`, and
two gated individual cases on `fault-injection` in that historical inventory. A compile-time guard makes
`test-authority` and `live-model` mutually exclusive. This document records
commands, measured results and ways to run individual test groups.

## 1. Toolchain and environment

Current CI and local rustup use the pin in `rust-toolchain.toml`.
The following local measurements used the earlier toolchain.

| Item | Measured value |
| --- | --- |
| rustc / cargo | 1.99.1 |
| rustfmt | 1.10.0 |
| MSVC build tools | 17.14 |
| Platform | Windows |
| Offline build | Feasible with local registry cache |

With a local cache, Cargo commands can add `--locked --offline`, fixing the
dependency set to `Cargo.lock`. The validation commands below use `--locked`;
add `--offline` when the cache is complete. A clean checkout without a cache
may download locked dependencies first; downloading dependencies does not
authorize model network calls.

## 2. Feature sets

From `Cargo.toml`: **there is no `default = [...]`; the default set is empty**.

```toml
[features]
fault-injection = []
live-model = ["dep:reqwest"]
test-authority = []
research-pilot = ["live-model"]
offline-admission = []
```

Dependencies:

- `research-pilot` → `live-model` → optional `reqwest` (`blocking` + `rustls`)
- `offline-admission` is independent.
- `fault-injection` and `test-authority` are independent empty features.

**Mutual exclusion (compile-time enforced):** `test-authority` and
`live-model` cannot be enabled together. The guard at the top of
`src/lib.rs` is:

```rust
#[cfg(all(feature = "test-authority", feature = "live-model"))]
compile_error!("test-authority cannot be combined with live-model");
```

Therefore `research-pilot,test-authority` is also invalid, because
`research-pilot` enables `live-model`.

## 3. Historical measured matrix

The table records historical full-test baseline `df7b9e4` (Windows,
toolchain in section 1), not fresh measurements from the maintenance branch.
The earlier tag `v0.1.0-research` points to `5cdc19e`, whose default baseline
was 574 passed / 0 failed / 4 ignored and research baseline 697 passed /
0 failed / 17 ignored. The later `df7b9e4` results follow.
Documentation at `8de015c` separately records both all-target builds,
38 affected product/transport regressions and a Windows static build;
this is not a rerun of all 597/719 tests. Original logs are not published.

| # | `--features` | `cargo check --all-targets` | `cargo test` result |
| --- | --- | --- | --- |
| 1 | Empty (default) | 0 errors | 597 passed / 0 failed / 4 ignored |
| 2 | `research-pilot,offline-admission` | 0 errors | 719 passed / 0 failed / 17 ignored |

Interpretation:

- **Default features compile and run tests.** This is a requirement: the
  most common usage must not be broken.
- **Full research capability requires `research-pilot,offline-admission`.**
  Closeout measured only the empty set and this two-feature combination.
  **`research-pilot` alone was not retested** (historical measurements
  indicate it is insufficient for `--all-targets`: some G2 paths depend
  on `AdmissionLedger::freeze_approval` gated by `offline-admission`).
  Use both features for research capability.
- Later baseline pass-count difference: 122 (719 − 597). Earlier tag
  difference: 123 (697 − 574). Do not mix them.

Historical Windows release builds each report 15 executables, but binary
sizes vary with snapshot/build conditions:

| Recorded commit | `realworld_demo.exe` bytes | Record type |
| --- | --- | --- |
| `5cdc19e` | 11,014,656 | Tag snapshot |
| `df7b9e4` | 11,262,464 | Later build |
| `8de015c` | 11,278,848 | Windows static build |

These are historical reports at their respective commits. Original
artifacts and complete linker parameters were not obtained; these are not
new-build size promises.

Both test sets run directly in the formal repository. The G2 B03J automated
rejection scenario uses a test temporary directory. The historical B03J
live research entry point retains its fixed state directory two levels above
the compile-time source directory and the original ledger binding. Demo
session data uses the path specified by --session.

## 4. Per-target compilation gates

### 4.1 Feature-gated compilation

| Scope | Gate | Affected targets |
| --- | --- | --- |
| 14 integration test files | File-level `#![cfg(feature = "offline-admission")]` | `admission_identity_and_reuse`, `admission_ledger_atomicity`, `admission_transport_binding`, `admission_commit_witness`, `admission_runtime_entry`, `admission_same_entry_faults`, `admission_prepare_and_freeze`, `admission_transport_faults`, `admission_prior_commit_binding`, `admission_canary_candidate`, `admission_reopen_recovery`, `admission_external_approval_dry_run`, `admission_live_entry_preflight`, `admission_stable_ledger_entry` |
| 2 integration test files | File-level `#![cfg(feature = "live-model")]` | `product_configured_provider`, `research_live_provider` |
| 2 integration test files | Item-level `#[cfg(feature = "fault-injection")]` | `managed_runtime_authority` (13), `managed_seal_pause` (15); files always compile, gated cases do not compile without the feature |
| `src/bin/open_execution_crash_probe.rs` | `#[cfg(feature = "fault-injection")]` | Without feature, only a message and `exit(2)` in `main` |
| `src/bin/offline_admission_runner.rs` | `#[cfg(feature = "offline-admission")]` | Without feature, prints `G2_ADMISSION_STOP_NO_POST_FEATURE_REQUIRED` and `exit(2)` |
| `src/bin/research_experiment_cli.rs` | Numerous item-level gates | `research-pilot`, `offline-admission`, `test-authority` gate different functions |
| Live branch in `src/product/session/mod.rs` | `#[cfg(feature = "live-model")]` and `#[cfg(not(...))]` arms | Without `live-model`, live sessions return `LIVE_MODEL_UNAVAILABLE` |

### 4.2 Targets requiring external materials or authorization

These targets compile when their feature gates are satisfied; some cases
require operator directories or authorization to execute. Otherwise they
are `#[ignore]`d, return early or (for `bundle_export`) fail directly.

| Target | Requirements |
| --- | --- |
| `admission_canary_preparation` | `G2_ADMISSION_OUTPUT_ROOT` (must not exist), `G2_ADMISSION_NONCE` (32 hexadecimal digits), `G1_STATE_ROOT` |
| `authorized_context_semantic_bridge` | `G2_OUTPUT_ROOT` / `G2_HARDENING_OUTPUT_ROOT`; location audit also requires `G1_EXP04_OPEN_DB` |
| `research-experiment` (`research_pilot_tests`) | Defaults to bundled `fixtures/FROZEN_MATERIALS`; operator can point `G123_FROZEN_MATERIAL_ROOT` to external review copy |
| `managed_runtime_authority` / `managed_seal_pause` | Optional `WP5B4B_EVIDENCE_FIXTURES` / `WP5B4C1_EVIDENCE_FIXTURES`: copy evidence to that directory when set; silently skip copying if unset, without affecting pass |
| `bundle_export` | Requires `.git`: `current_build_head()` executes `git rev-parse HEAD` and asserts success |

Dependency injection variables (`WP5B3B_CHILD_MODE`,
`WP5B4C2C*_FAULT_GATE`, etc.) are set by tests for child processes; operators
need not prepare them manually.

## 5. Validation matrix and common commands

| Change | Minimum validation |
| --- | --- |
| Documentation only | Documentation formatting, links, anchors, language and semantic review; source lineage check |
| Rust source, tests, Cargo/build inputs, CI or checker scripts | Above checks, Rust formatting, all-targets check and test for both formal feature configurations |
| Source lineage | Generator check and script regression; regenerate first if source changed |
| Authorization/fault-injection paths | Offline positive/negative cases with appropriate legal features; no automatic ignored or real-model experiments |

`--all-features` is invalid. Extra `fault-injection` and `test-authority`
checks follow actual gates and affected tests; unverified combinations
cannot replace the two formal configurations. Record passed, failed,
ignored and filtered-out separately, plus platform, toolchain, commit,
command and exit code. Historical Clippy warnings are not automatically
promoted to errors.

```powershell
# Format
cargo fmt --all --check

# Default configuration
cargo check --locked --all-targets
cargo test --locked

# Full research configuration (ordinary offline tests, not ignored)
cargo check --locked --all-targets --features research-pilot,offline-admission
cargo test --locked --features research-pilot,offline-admission

# Lint (historical: 0 errors; about 419 existing style warnings)
cargo clippy --all-targets --features research-pilot,offline-admission

# Release build
cargo build --release --features research-pilot,offline-admission
```

## 6. Run one test group

Start with the smallest test target that exercises the actual behavior.
Rust filenames and Cargo selectors may differ after the naming refactor:
[Cargo.toml](../../Cargo.toml) is authoritative for explicit targets.
`cargo metadata --locked --no-deps --format-version 1` lists target names
and source paths without compiling the crate.

Native [Cargo aliases](../../.cargo/config.toml) reuse the locked commands
in CI. Install the nextest version pinned in the
[quality workflow](../../.github/workflows/quality.yml) if needed.
Run from the repository root (PowerShell or POSIX shell):

```text
cargo rw-check
cargo rw-check-research
cargo rw-test --lib -E 'test(product_demo::)'
cargo rw-test-research --test admission_live_entry_preflight
cargo rw-test --test managed_writer_ingress
```

Add `--offline` when locked dependencies are already cached.
The test aliases use the existing CI profile with timeouts, no retries and
an error for an empty selection. Do not use `--run-ignored` or run live
experiments. Nextest does not run doctests; use the final validation matrix
and CI. Without a filter the alias runs ordinary tests for the selected
configuration; do not run it unfiltered for every edit. Local runs can
overwrite the profile's JUnit report under the effective Cargo target
directory; retain needed results outside the repository and label the scope.

The commands below retain the Cargo test alternatives.

```powershell
# Library tests only
cargo test --features research-pilot,offline-admission --lib

# One integration test target
cargo test --features research-pilot,offline-admission --test managed_writer_ingress

# Unit tests for one binary (including research_pilot_tests)
cargo test --features research-pilot,offline-admission --bin research-experiment

# Filter by name (module prefix or function substring)
cargo test --features research-pilot,offline-admission --lib product_demo::
cargo test --features research-pilot,offline-admission --test admission_live_entry_preflight -- --nocapture

# List all cases, without running them
cargo test --features research-pilot,offline-admission -- --list

# List ignored cases (see source and runbook for reasons)
cargo test --features research-pilot,offline-admission -- --ignored --list
```

Product unit tests are in `src/product/session/mod.rs`
(`player_identity_is_stable_and_separate_from_npcs`,
`natural_language_keeps_original_goal_conditions_and_composite_steps`,
`composite_execution_reports_completed_and_unfinished_steps`,
`forked_common_history_can_prepare_actor_context`, test ledger T0138–T0141).
Run them separately with `--lib product_demo::`.

## 7. Seventeen `#[ignore]` cases

The complete inventory (materials required, why not automatic and manual
commands) is in `docs/development/operator-runbook.md`. Distribution:
`--lib` 13, `--test admission_canary_preparation` 1,
`--test authorized_context_semantic_bridge` 2, `--test bundle_export` 1.

**No ignore exists to conceal failure.** Run all offline-capable cases
offline; ignore only cases requiring operator materials or real authorization,
with an explicit reason string.

## Source lineage script regression

Run `pwsh -File scripts/test_source_lineage.ps1` to validate LF, CRLF,
content-difference rejection and digest consistency.
`gen_source_lineage.ps1 -Check` works on a clean Git checkout.
Run `python scripts/check_incremental_lineage.py` with Cargo and a linker on
PATH to exercise the production build script in a temporary dependency-free
crate. It reuses one build directory across source additions, edits, renames
and removals and reads the fingerprint from the resulting executable.

## 8. Build notes

- `build.rs` traverses `src/**/*.rs`, computes the source lineage fingerprint
  and writes `$OUT_DIR/source_lineage.rs`, emitting `cargo:rerun-if-changed`
  for the source directory so Cargo also notices newly added paths.
- Algorithm and constants must agree. Library test
  `implementation_manifest::tests::embedded_source_lineage_matches_a_runtime_recomputation`
  independently recomputes with `sha2` at runtime;
  `scripts/gen_source_lineage.ps1` provides a third implementation.
  Disagreement is a build anomaly.
- `--locked` is compatible with `build.rs`: its SHA-256 implementation
  introduces no build-time dependency and does not rewrite `Cargo.lock`.
- Runtime artifacts (`*.sqlite`, transcripts, logs, `local-run/`) are
  excluded from version control by `.gitignore`.

## Source names and implementation identity

Subsystem directories organize implementation ownership. Existing root
module declarations and compatibility aliases preserve established library
test identities and public imports. Explicit Cargo target paths preserve
executable and integration test selectors. Continue using the documented
`--bin` and `--test` names; see the [module map](../architecture/module-map.md).
The G3 incident workflow overlays its pinned pre-refactor fixture on historical
candidates; its historical source path and test filter deliberately remain
unchanged.

A source relocation changes the path-bound lineage even when file contents
are identical. The implementation fingerprints have different contracts;
do not replace their algorithms with a shared digest merely for convenience.

| Fingerprint | Input owner and coverage |
| --- | --- |
| Compile-time source lineage | `build.rs`; all `src/**/*.rs` paths and bytes, recursively discovered |
| Candidate implementation manifest | `src/verification/implementation_manifest.rs`, `INPUTS`; explicit path and byte pairs |
| Mock experiment implementation fingerprint | `src/bin/mock_experiment_cli.rs`, `IMPLEMENTATION_INPUTS`; ordered length-prefixed bytes, not path strings |
| B03H source version | `src/bin/research_experiment_cli.rs`, `dry_run_source_version_digest`; explicit paths and content digests |
| G3 C1R4 release source | `src/study/three_branch.rs`, `release_source_digest`; explicit named inputs and recursive source/test tree digests |

When relocating, adding or extracting source:

1. Classify public imports, private module declarations, feature gates and
   registered test identities. Inspect relative `#[path]` attributes,
   `include_bytes!` / `include_str!` calls, path joins, source-reading tests,
   Cargo targets, scripts and active documentation.
2. Check the curated fingerprint lists above for the affected implementation
   and new owner declarations. Preserve each input order and digest algorithm
   unless a separately justified change requires otherwise. Recursive lineage
   already covers new Rust files, but it does not replace narrower manifests.
3. Regenerate `SOURCE_LINEAGE.md` and run its check and independent
   recomputations. Verify the actual proposed merge using the applicable
   quality matrix. If logical module ownership changes, compare baseline and
   candidate binary-qualified nextest identities, ignored dispositions and
   feature availability using current inventories, not a rewritten historical
   crosswalk. Reuse existing matching baseline artifacts where possible.
4. Update the module map and active navigation; retain pinned historical paths,
   frozen evidence, fixtures and prior approvals unchanged. Approvals, permits
   and release pins for prior fingerprints must not be treated as approvals
   for a new build. Never authorize a real send as part of a rename.

## Automated quality checks

Run in a normal Git checkout (Python 3.12):

```powershell
python -m pip install --only-binary=:all: --require-hashes -r scripts/requirements-docs.txt
python -m unittest discover -s scripts -p 'test_*.py' -v
python scripts/check_repository.py
python scripts/check_repository.py --base <base-commit>
pwsh -File scripts/gen_source_lineage.ps1 -Check
pwsh -File scripts/test_source_lineage.ps1
```

The document checker covers all tracked Markdown: UTF-8/LF, headings,
code fences, relative links, case and Markdown anchors. The English-first
guard rejects Han characters in canonical document prose and ordinary new
commit subjects; literal code/output and designated localization are
exceptions. Root READMEs, generated documents, third-party notices and
frozen fixtures have category-specific formatting exceptions. External URLs
are listed but not automatically fetched; verify availability separately.
Exit codes: 0 pass, 1 findings, 2 unable to complete. Commit checks examine
only non-merge subjects after the specified base. The independent
[PR metadata workflow](../../.github/workflows/pr-metadata.yml) reads current
PR metadata through the GitHub API, then passes the title and body as JSON to
`scripts/check_pr_metadata.py`. It checks the title and required nonempty
description sections. Metadata edits rerun only this lightweight workflow;
draft status changes rerun neither workflow. Push and manual quality runs do
not require PR metadata. Automated checks cannot determine prose meaning or
English quality.

[GitHub Actions workflow](../../.github/workflows/quality.yml) runs
documentation and source lineage checks on all main PRs. PR jobs check out
the event's test merge commit. The diff from its base determines the matrix,
including both paths of a rename. Commit-subject checks cover the authored
commits in the PR. Only known documentation-only changes in normal file modes skip Rust.
Other changes run the Windows and Ubuntu default and research matrices,
specified fault-injection regressions, legal test-authority compilation,
Clippy, dependency auditing and the Windows research release build. Fetch
locked dependencies first, then run Cargo with `--offline`. No operator
configuration, real-model credentials or `--ignored`. The final Quality gate requires every applicable job; the existing Windows
checks remain in place. PRs also need a successful independent PR metadata
check. See the [CI infrastructure policy](ci-infrastructure.md#repository-protection)
for branch protection and rollout requirements.

After building, run
`python scripts/smoke_offline_demo.py target/release/realworld_demo.exe`
to verify init, offline round, pause, reopen, BOM commands, zero POSTs
and replay in an independent temporary session. Actual CI conclusions
come from the corresponding commit's Actions logs.

## Issue #10: bounded G3 fixtures and runner evaluation

The commands below use current-checkout selectors. Pinned incident/regression
workflows retain historical selectors only at their matching revisions.

The raw G3 socket fixtures retain the existing request, header, ledger and
fault-matrix assertions. A test-only worker uses nonblocking socket operations,
an absolute 30-second budget, a three-second per-operation I/O budget and
cancellation on join or unwind. Missing connections fail instead of waiting
forever. The 30-second budget is an initial fixture limit, not a measured
product deadline. Diagnose the five cases using:

```powershell
cargo test --locked --offline --features research-pilot,offline-admission --lib three_branch_study::tests::c1r4_loopback_fault_matrix_uses_g3_permit_transport_and_ledger -- --exact --nocapture
cargo test --locked --offline --features research-pilot,offline-admission --lib three_branch_study::tests::bounded_loopback -- --nocapture
```

The original Windows quality gate established default and research feature
sets in separate jobs. The current matrix additionally includes Ubuntu. Each configuration
compiles all targets, builds test binaries with Cargo timings, runs the
pinned nextest 0.9.152 profile and executes Cargo doctests. Windows ordinary
tests run in two complementary partitions per configuration. The primary default jobs also compile the legal fault-injection and
test-authority configurations and run the managed fault suite described below.
The research job runs Clippy with its established warning policy. A parallel
Windows job builds the research release and runs the separate offline Demo
smoke. The gate requires every applicable job to succeed. The workflows check
out the proposed merge, validate source lineage, and cancel stale gate runs.

For a targeted local check use an exact Cargo filter or a nextest filter,
leaving both feature sets available.

```powershell
cargo test --locked --offline --test bounded_child child_guard_preserves_output_and_exit_status -- --exact
cargo nextest run --locked --offline --profile ci --test bounded_child
cargo nextest run --locked --offline --profile ci --features research-pilot,offline-admission --lib -E 'test(/bounded_loopback/)'
cargo test --locked --offline --doc --features research-pilot,offline-admission
```

Install the pinned runner with
`cargo install cargo-nextest --version 0.9.152 --locked` and check its version.
The CI profiles report slow tests every minute and fail each test still
running after ten minutes. They use no retries and publish binary-qualified
JUnit, including registered ignored cases. Use Cargo as the local fallback
for environments without nextest. Cargo does not provide per-test timeouts.

The [regression evaluation workflow](../../.github/workflows/regression-evaluation.yml)
compares Cargo and nextest on the same checkout. A separate comparison runs for
each feature set and operating system. Manual Windows runs can screen opt-level
0–3, set test concurrency and repeat shortlisted comparisons up to three times.
The script records cold and warm compilation, exact commands and feature
sets, the binary-qualified runnable and ignored inventories, every ordinary
outcome, nextest JUnit and Cargo timings. It rejects mismatches, missing
results and timeouts. Cargo doctests run separately. Compare the generated
inventory with the feature-gating table and the operator runbook for tests
compiled out of a feature set or requiring external authorization. The
benchmark's historical incident mode retains expected failures as failed
outcomes and keeps them out of the successful timing samples.

The shared synthetic `FakeHttpServer` cancels and joins its worker on drop.
Each accepted connection has a 30-second deadline. Direct authority, crash
and CLI subprocess fixtures use file-backed I/O and a 120-second deadline.
The Windows guard associates the suspended child with a Job Object before
resuming it. Closing the guard terminates descendants even after the direct
child exits. Tests observe a running grandchild through a process handle
before verifying its termination after both timeout and normal parent exit.
The guard retains direct-child cleanup on other platforms.

### Incident reproduction and cross-PR diagnosis

The original isolated run on PR #9 head
`f71711e1cf1ec7a7038cb5de43c4b7c132e45a9a`
[timed out after eight minutes](https://github.com/Mustayot/RealWorld/actions/runs/47122614399/job/144310462355).
The [known-good isolated run](https://github.com/Mustayot/RealWorld/actions/runs/47122614399/job/144310461650)
at `4a81056e687cbe38e3fa69a7e8c3f15233e330c7` completed in 35.67 seconds.
This establishes that concurrent tests are not required to reproduce the
original hang. Static inspection identifies a specific compatibility defect:
PR #9's new `chat_` capability guard rejects the historical
`chat_completions` capability used by G3 before a permit or connection is
created. PR #9 commit
[`cf822ac`](https://github.com/Mustayot/RealWorld/commit/cf822ac8a38a9efe637c88bb87d1946c2af6822f)
corrects that guard while continuing to reject unknown policy flags.

The [diagnostic workflow](../../.github/workflows/g3-incident-diagnosis.yml)
overlays only the bounded G3 test fixture onto the exact original and
corrected provider revisions. It checks the original fixture blob identity,
records both revisions, and executes the same five-case test with visible
diagnostics. The original negative outcome remains a failed job; the
corrected candidate must pass all assertions. These are instrumented
comparisons, not unmodified revisions or a full integrated merge gate.

The fixture guard is applied to the ordinary CLI, bundle, source inventory,
import and managed transfer tests, including fault-injection child harnesses.
These migrations preserve the existing commands, environments, exit statuses
and assertions. The current fault-feature gate runs four complete integration
targets and the platform-specific reservation cases. Independent named
requirements protect crash and serialization cases in each target even if they
disappear from (or are marked ignored in) both discovery and JUnit.

The bounded original-provider run
[144336890387](https://github.com/Mustayot/RealWorld/actions/runs/47130029574/job/144336890387)
failed in 10.23 seconds at `empty_length_200` with profile validation
`INVALID_SCHEMA`, `LOCAL_PRE_SEND_REJECTED`, a frozen slot and batch,
zero reserved attempts, zero transport starts, and zero POSTs. The listener
was cancelled and joined. This confirms the specific pre-send rejection
and shows that the bounded fixture exposes rather than masks it.

The known-good concurrent run
[144310462516](https://github.com/Mustayot/RealWorld/actions/runs/47122614399/job/144310462516)
recorded 720 passing ordinary cases, 17 ignored and no failed cases; summed
harness execution time was 1,756.09 seconds and the preceding cold compile
was 3m31s. These are observations from one revision and runner, not a
controlled speedup or an inventory for the new revision.

### Runner baseline

The first verified local Windows comparison used Rust 1.99.1, nextest
0.9.152, opt-level 0, and four test threads at commit
`8a1c5a3434c04e73099d804f8755d432b3c3ccd3`. Cargo and nextest matched
every binary-qualified identity, ignore disposition and ordinary outcome
in both feature sets. Cargo ran all doctests separately.

| Feature set | Ordinary passed | Ignored | Cargo warm execution | Nextest warm execution | Cargo doctests |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default | 604 | 4 | 319.28s | 217.22s | 2.79s |
| Research | 730 | 17 | 714.02s | 310.55s | 4.45s |

Each row reports one pair. These samples isolate runner scheduling and JUnit
parity from later fixture and workflow changes. Hosted critical path
measurements use the same runner image and compare complete gates.

On the same 16-logical-CPU Windows host, the default nextest suite also
passed all 604 cases with eight threads in 189.30 seconds and with four
threads in 337.18 seconds. Other local builds and tests were active
during these samples. The hosted Windows gate uses the four-thread
setting exercised by the paired experiments.

The first successful [hosted Windows comparisons](https://github.com/Mustayot/RealWorld/actions/runs/47140912539)
used a proposed merge at `402765e9e5b4e2771471a4400f354ded786f6f6e`
and four logical CPUs. All eight rows below passed outcome and inventory
parity. These are single samples per row, in seconds. The run also
contains separately labeled historical incident reproductions. Current
workflow dispatches run the comparison or the historical reproduction.

| Feature set | Opt level | Cold test compile | Warm test compile | Cargo run | Nextest run | Cargo doctests |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Default | 0 | 137.59 | 0.41 | 1250.95 | 1005.69 | 3.73 |
| Default | 1 | 317.73 | 0.34 | 1035.06 | 978.91 | 2.92 |
| Default | 2 | 666.02 | 0.44 | 969.81 | 947.25 | 3.50 |
| Default | 3 | 461.83 | 0.33 | 974.23 | 956.72 | 2.61 |
| Research | 0 | 252.52 | 0.59 | 1372.58 | 1156.99 | 4.22 |
| Research | 1 | 337.17 | 1.88 | 1398.14 | 1337.34 | 2.77 |
| Research | 2 | 687.88 | 0.42 | 1294.38 | 1239.64 | 3.56 |
| Research | 3 | 752.69 | 0.48 | 1378.27 | 1374.33 | 3.58 |

Both lanes keep opt-level 0 because it had the shortest measured cold
compile plus nextest run for each feature set. At opt-level 0, nextest cut measured
ordinary execution by 245.27 seconds for default and 215.59 seconds for
research. The gate keeps debug assertions and overflow checks, which
the runner comparisons also enabled. The performance objectives for
full hosted runs include compilation, runner setup and release jobs,
so the table is not a critical-path measurement.

### Stage binding mutation coverage

The S05 typed-grant matrix is represented by the 13 tests with the
`s05_` prefix. The S10 durable-payload matrix is represented by the
26 tests with the `s10_` prefix. Each generated test executes one old
loop iteration, with its own fixture and the original mutation and
assertions. The matrix case lists give the mapping from field value
to test identity. Run either group by passing its prefix to
`cargo test --locked --offline --test managed_registry_stage_binding`.

With four Cargo test threads on the local Windows host, three warm runs
per version produced these wall times in seconds. Every selected case
passed.

| Group | Original matrix | Independently scheduled cases |
| --- | --- | --- |
| S05 | 21.21, 13.87, 20.03 | 7.52, 6.08, 6.41 |
| S10 | 41.04, 36.06, 36.69 | 15.85, 13.98, 23.21 |

One instrumented S10 run for the stage-tree digest mutation took 1.05
seconds. Fixture initialization and registry setup used 76 ms, bundle
export 62 ms, source seal 52 ms, and the first grant issuance 48 ms.
Destination prepare used 413 ms, including its own grant issuance and
the real database import and persistence. The remaining time covers
witnesses, mutation, revalidation and cleanup. This single sample
guided the scheduling change. Every scheduled case still builds its
own fixture and uses the original persistence and digest checks.

### Linux portability probe

The first Ubuntu runs exposed fixture path-separator, directory-link
cleanup and stage database identification problems. After those fixes, the
[second Ubuntu run](https://github.com/Mustayot/RealWorld/actions/runs/47149993366)
reproduced two activation admission races. Each had one durable pending
winner, but the losing operation returned a stale revision while the
caller expected its normal conflict disposition.

The reserved verifier reads logical state through the SQLite connections
that hold the source and destination locks. Before registry writes,
admission and publication hash the exact registry family. A linked authority
root is rejected on open, before staged readback; supported callers use the
actual directory. Registry preflight, export and diagnostic readers use the
same SQLite VFS for raw bytes: no SQL or recovery runs merely to read a
header. Opening and closing a separate
non-SQLite descriptor on Unix can invalidate process locks, as described in
the [SQLite file-locking guide](https://sqlite.org/howtocorrupt.html#posix_advisory_locks_canceled_by_a_separate_thread_doing_close).

SQLite handles hot journal replay itself. If a process dies before the pager
syncs, an inactive rollback journal can instead remain present. On Unix the
verifier uses a pre-reservation VFS handle and checks its inode and metadata.
On Windows it records file identity, generation metadata and SHA-256 without
holding the journal across pager recovery, then compares them through a
read handle denying concurrent writes and deletion during verification.
Both recognize the same unsynced rollback header and complete, in-range
page records matching SQLite's sampled checksum. This is not authentication
and does not detect all corruption. Neither verifier replays or deletes a
sidecar to make verification pass.

With the admission fix, the
[Ubuntu default comparison](https://github.com/Mustayot/RealWorld/actions/runs/47187815892/job/144544614082)
passed both original race assertions under Cargo and nextest. The
comparison matched 651 ordinary passes and four ignored tests. Unix
coverage also compares the reserved digest with the ordinary path digest,
observes the reservation from a separate process, and checks that a
same-size file replacement is rejected. The default Windows and Linux
fault suites run all four managed runtime-authority, seal/pause, verified
activation admission and publication targets and the native reservation
regressions. The gate compares binary-qualified JUnit outcomes with the
discovered inventory and requires named crash, lock and retry cases to
remain present and pass. They include a synchronized hot-journal process
kill followed directly by the product retry and the full six-window
publication recovery matrix.
The historical Linux comparison is separate from the required Windows gate.

### Planner hotspot

The registered joint planner test was measured three times per version on
the same Windows host and Rust 1.99.1, with the unoptimized test profile
and a warm binary. The baseline is commit `8a1c5a3`.

```powershell
cargo test --locked --offline --lib study_analysis::v9_b04_tests::joint_planner_keeps_main_and_secondary_pools_separate -- --exact
```

| Version | Warm wall times (s) | Process CPU times (s) |
| --- | --- | --- |
| Original | 108.01, 101.99, 104.97 | 95.73, 92.06, 94.34 |
| Reused deterministic draw values | 48.24, 55.77, 41.64 | 46.53, 48.28, 39.86 |

The median wall time fell from 104.97 to 48.24 seconds and the median CPU
time fell from 94.34 to 46.53 seconds for this test. Equivalence tests
compare accumulator bits, RNG state and seeded outcomes against the
original computation across the registered stress levels, main and
secondary pools, and representative data. The simulator consumes the
same draws in the same order and uses the registered replicate counts.

### Cache evaluation

The [cache evaluation workflow](../../.github/workflows/regression-cache-evaluation.yml)
compares a fresh runner with a second runner that restores the pinned
Swatinem/rust-cache v2.9.3 dependency build cache. It isolates experiments
by run, proposed-merge SHA and features, verifies independent runtime source
lineage, and keeps runtime state, workspace crate outputs and operator
material outside the cache.

The first
[paired Windows experiment](https://github.com/Mustayot/RealWorld/actions/runs/47131148447)
used proposed merge `038773440d70506e9549798e787c49eb0eb7e20a` with a
single cold/hit comparison per feature set. Times below are build steps;
restoration time is shown separately. The sample does not establish how
often a production CI run will get a cache hit.

| Windows feature set | Cold test compile | Cached test compile | Cold release | Cached release | Cache restore |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default | 1m 33s | 1m 57s | — | — | 7s / 94 MB |
| Research | 3m 51s | 2m 13s | 5m 24s | 2m 34s | 10s / 263 MB |

The quality workflow keeps the registry cache for default builds and uses
separate dependency build caches for research tests and research release.
The pinned action keys the Rust toolchain, lockfile, and selected build
environment. Only successful main-branch pushes can save the research
caches. PR jobs can restore caches and still run locked offline builds and
source-lineage validation.

## CI infrastructure policy

See [CI infrastructure](ci-infrastructure.md) for the current compiler pin,
workflow lint, scope policy, dependency audit, coverage, Windows partitioning
and required checks.
The historical measurements above remain unchanged.
