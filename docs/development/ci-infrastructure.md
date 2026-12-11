# CI infrastructure

## Integrated baseline

For current dispositions and follow-up acceptance conditions, see the
[debt inventory](../limitations/debt-inventory.md) (GAP-016–018 and L-20).
The measurements below retain their recorded historical scope.

Issue #16 starts from `8a8bb81a45be8185b297f242234033daf10f6189` after
PR #9, #11 and #14. The [provider PR gate](https://github.com/Mustayot/RealWorld/actions/runs/47265448627)
used Rust 1.100.1 and recorded 666 Windows default and 798 Windows research
passes, 4 and 17 ignored cases, 39 designated fault tests and no doctests.
The [Issue #10 evaluation](build-and-test.md#issue-10-bounded-g3-fixtures-and-runner-evaluation)
retains the historical fixture diagnosis, Cargo/nextest comparisons, cache
experiments, test profiles and mutation coverage.

## Validation and security policy

- Run the quality workflow on the proposed merge for pull requests to
  `main`, on pushes to `main` and on manual dispatch. Separate concurrency
  groups by event so a manual run cannot cancel a push run. Cancel stale runs
  within each event and ref. Main PR events are opened, synchronize and
  reopened; PR metadata and draft-status edits do not cancel or restart it.
- Run the independent PR metadata workflow on opened, synchronize, reopened
  and edited PR events targeting `main`. It reads the current title and body
  with read-only permissions, uses the pinned Markdown parser and validates
  the JSON without interpolating PR text into shell commands. Cancel stale
  metadata runs for the same PR in a separate concurrency group. Do not
  trigger either workflow solely for draft-status changes.
- Classify scope from a NUL-delimited Git diff with rename detection disabled.
  A Markdown change qualifies for the short path only in allowlisted project
  declarations or ordinary `docs/` files. Research and evidence files,
  fixtures, source lineage, mode changes and unknown paths trigger the full
  matrix. An absent or empty diff base triggers the full matrix. An invalid
  base or failed diff fails the documentation job.
- All runs check Markdown, commits, source lineage and workflow policy.
  Run pinned actionlint for YAML and Actions semantics, and pinned zizmor
  offline for workflow security. zizmor rejects medium and higher findings
  without repository-defined suppressions. The low-severity recommendation
  to change same-repository reusable workflow syntax is outside this threshold.
  Python wheels are version- and hash-pinned. Dependabot checks action and
  Cargo pins monthly with a seven-day version-update cooldown.
- Full runs require Windows and Ubuntu default and research regression suites
  and independently execute Cargo doctests, all-target checks, the designated
  fault and legal authority configurations, Clippy and Windows release smoke.
  Clippy retains its existing warning policy. Runners use Rust 1.100.1,
  pinned nextest and commit-pinned Actions. Runner images remain dynamic.
  Cargo fetches locked dependencies before offline builds and tests. Network
  regressions use local fixtures. Operator-only cases retain their ignore
  dispositions.
- Audit the full lockfile with cargo-audit 0.23.0 for full gates and on
  weekly or manual runs of the reusable RustSec workflow. Advisory data is
  fetched fresh and yanked packages fail the audit.
- The Windows release job builds the legal research release and verifies
  the offline Demo from a clean checkout. It records the exact tested Demo
  SHA-256, size, proposed-merge revision, compiler, target, profile and
  linker flags with the build timings.

## Windows release reproducibility

Two clean local target directories built the same revision and lockfile
offline with Rust 1.99.1 and MSVC 17.14. The default linker differed in
24 bytes of the Demo executable, including its PE timestamp and debug
identifier. With `RUSTFLAGS='-C link-arg=/Brepro'`, the full release build
produced 15 matching executable SHA-256 pairs across the two target
directories. The Demo passed offline smoke using the same flag.
CI applies the flag only to the Windows release job and includes it in
the release cache key and smoke manifest. Reproduction across compiler
or Windows runner image revisions, or after signing, requires separate
measurements. See [PE deterministic debug entries](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format).

## Dependency audit findings

The [initial audit](https://github.com/Mustayot/RealWorld/actions/runs/47270635958)
exposed [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html),
[RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html)
and a yanked release. The [locked resolution](https://github.com/Mustayot/RealWorld/actions/runs/47270920449)
updated rusqlite, libsqlite3-sys, url, form_urlencoded and pin-project-lite.
The resolved lock has 177 packages including RealWorld and passed RustSec
without ignored advisories. See the [current license check](dependencies-and-licenses.md#current-security-update).

## Windows feedback and test inventory

Windows ordinary tests use two nextest hash partitions for each feature set.
Both compile the same targets. The existing default and research jobs run
the first partitions plus all other per-feature Windows checks. The second
partitions run ordinary tests. Both Ubuntu jobs run their suites unpartitioned.
For each Windows feature configuration the aggregate gate checks the union
of both JUnit reports against an unsplit nextest inventory from the same
run. Missing reports, missing tests, duplicate execution and changed ignore
dispositions fail the gate. The primary jobs alone can save the existing
caches on successful pushes to `main`. Pull requests restore caches and
perform locked fetches and offline validation. The release cache stays
separate from test dependency caches.

| Successful Actions run | Windows default ordinary step | Windows research ordinary step | Gate elapsed | Sum of job durations |
| --- | ---: | ---: | ---: | ---: |
| [Integrated baseline](https://github.com/Mustayot/RealWorld/actions/runs/47265448627) | 14m38s | 20m20s | 24m20s | 48m29s |
| [Unpartitioned PR #17](https://github.com/Mustayot/RealWorld/actions/runs/47271607208) | 17m18s | 22m19s | 28m18s | 70m17s |
| [Partition pilot](https://github.com/Mustayot/RealWorld/actions/runs/47276957708) | 9m37s / 7m04s | 12m18s / 9m41s | 17m54s | 84m46s |

Gate elapsed spans the first job start to the final gate completion. Job
duration sums include setup, builds, checks and upload time. The sums
approximate runner occupancy without billing multipliers. The two PR #17
samples used the same lockfile and compiler and each ran once on separate
hosted runners. Their cache states and host speeds varied. Compared with
the unpartitioned candidate, the pilot reduced observed feedback by
10m24s and added 14m29s of summed job duration, including a 5m55s coverage
job and repeated Windows compilation. Retain both costs when evaluating
future changes. The measured bottleneck was ordinary execution, so the
profile remains unoptimized per the Issue #10 screen.

The pilot's default partitions passed 331 and 335 cases. Research passed
400 and 398. Independent JUnit reconciliation matched all 670 default
and 815 research binary-qualified identities and outcomes against the
unpartitioned run, including ignored cases. The designated Windows and
Ubuntu fault cases each matched the 39 baseline identities. This comparison
preceded the addition of the four Mock recovery cases.

## Coverage and targeted regression

The independent instrumented Ubuntu research job uses cargo-llvm-cov 0.9.3
with the pinned compiler's LLVM tools and the ordinary nextest profile.
The [first coverage run](https://github.com/Mustayot/RealWorld/actions/runs/47276957708)
recorded 799 passed and 17 ignored cases, with 62,329 of 109,645 instrumented
lines covered (56.85%) and 63,254 of 123,898 regions (51.05%). The 55% line
floor leaves margin to establish repeatability. CI preserves per-file
JSON, including on threshold failure when the report exists.

The baseline had zero hits in the Mock execution ledger storage module.
The ordinary suite now runs the existing bounded offline crash probe at
call issuance, response persistence, admission commit and manual stop.
Each case asserts recovered ledger and event outcomes, a clean stop
journal and stable repeated reopening. The [follow-up coverage run](https://github.com/Mustayot/RealWorld/actions/runs/47280000837)
recorded 803 passes and 17 ignored cases. It covered 65,656 of 109,645
instrumented lines (59.88%) and 947 of 1,656 lines in the Mock storage
module. Coverage measures instrumented
Linux source and includes inline unit-test code. It excludes stand-alone
integration test source, generated outputs and build scripts. Windows,
fault-only paths, doctests, externally authorized cases and branch
coverage are outside the measured report. Platform parity, exact test
inventories and fault tests remain separate required evidence.

```bash
cargo fetch --locked
cargo install cargo-llvm-cov --version 0.9.3 --locked
rustup component add llvm-tools-preview
cargo llvm-cov nextest --locked --offline --lib --bins --tests \
  --features research-pilot,offline-admission \
  --profile ci --test-threads 4 --no-tests fail --no-report
cargo llvm-cov report --ignore-filename-regex '(^|/)(tests|target)/|(^|/)build\.rs$' --fail-under-lines 55
cargo test --locked --offline --test mock_execution_recovery
```

See [build and test](build-and-test.md) for local CI prerequisites,
nextest installation and the complete feature matrix. Raising the floor,
adding per-module targets, and tracking condition or branch coverage need
repeat measurements and a review of high-risk blind spots. A percentage
does not establish persistence or authorization correctness. The historical
Clippy warning backlog is recorded as L-20 in the
[debt inventory](../limitations/debt-inventory.md); Issue #15 is closed and
no zero-warning policy or current warning count is established.

## Repository protection

The active [Main Branch Protection](https://github.com/Mustayot/RealWorld/rules/28715646)
ruleset requires `Quality gate` from GitHub Actions in addition to
`documentation`, `Rust (default)`, `Rust (research)` and
`Release and offline smoke`. The effective rules for `main` retain
strict up-to-date checks, PR and review-thread requirements, deletion and
non-fast-forward protection, and no bypass actors. The existing names
keep dependent checks stable. GitHub accepts a skipped conditional job
as a successful required check. The aggregate gate therefore requires
explicit success for the full matrix, audit, release and coverage jobs,
and an exact skipped disposition for those jobs on a documentation-only
change. It rejects cancelled, failed and missing results.

### Independent metadata check rollout

The existing Quality gate and its required job names remain unchanged. The
PR metadata check now reports a distinct GitHub Actions context named
`PR metadata`; it no longer belongs to the engineering quality job. A failed
metadata check must not be treated as an engineering test failure or require
rerunning the Rust matrix merely to fix a title or description.

Before merging the workflow split, a maintainer must verify that the new
`PR metadata` context has passed on the candidate and add that context from
GitHub Actions to the active Main Branch Protection ruleset. Retain every
existing required context, strict up-to-date checks and no-bypass policy.
The workflow files alone cannot update repository rulesets. Do not merge the
split while this configuration is missing or unverified. The existing
metadata check embedded in the old workflow remains until the split merges.
If activation is not possible before merging, stop and resolve the rollout
rather than silently weaken protection.

After activation, verify with a disposable draft PR: a valid title and body
pass both checks; an invalid metadata edit fails only PR metadata and blocks
merging; a correction passes only PR metadata and restores eligibility when
all other conditions hold. Confirm no new quality run on a metadata edit or
ready/draft transition, and no cancellation of a running quality job by a
metadata edit. A new commit must trigger both workflows. Preserve run links
and check names as evidence. For a PR retargeted to main without a code event,
require fresh quality evidence for the new proposed merge (reopen or update
the branch); metadata success alone is not enough. The check is not an atomic
lock against concurrent metadata editing during a merge. If a merge queue is
introduced, design and validate the required merge-group checks separately.

## References

- [Tokio CI](https://github.com/tokio-rs/tokio/blob/master/.github/workflows/ci.yml)
  runs nextest and Cargo doctests separately and checks several OS targets.
  RealWorld keeps that split and retains its explicit legal feature combinations.
- [Codex Rust CI](https://github.com/openai/codex/blob/main/.github/workflows/rust-ci-full.yml)
  separates inexpensive checks and uses pinned checkout and tooling.
  RealWorld keeps its early scope and workflow validation and scoped tool pins.
- [Nextest partitioning](https://nexte.st/docs/ci-features/partitioning/),
  [nextest coverage](https://nexte.st/docs/integrations/test-coverage/),
  [zizmor auditing](https://docs.zizmor.sh/usage/),
  [GitHub Actions secure use](https://docs.github.com/en/actions/reference/security/secure-use)
  and [required check troubleshooting](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks).
