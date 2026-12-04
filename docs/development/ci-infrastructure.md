# CI infrastructure

## Baseline

Issue #16 starts from integrated main commit
`8a8bb81a45be8185b297f242234033daf10f6189`, after PR #9, #11 and #14.
The [latest successful provider PR gate](https://github.com/Mustayot/RealWorld/actions/runs/47265448627)
ran on Rust 1.100.1. The default nextest lane recorded 666 passes, four
skipped and 876.283 seconds. Research recorded 798 passes, 17 skipped and
1218.971 seconds. The additional fault lane recorded 39 passes in
19.755 seconds. Both doctest invocations reported zero tests. These are
observations from one successful run, not controlled before/after measurements.
The run elapsed time was approximately 24 minutes 24 seconds.
The separate [Issue #10 evaluation](build-and-test.md) remains the source
for historical cache, fixture liveness and runner measurements.

## Decisions

- Pin third-party Actions to full commit IDs resolved from their upstream
  version references and select Node.js 24-compatible first-party Actions
  after the initial run identified Node.js 20 deprecation. Pin the project compiler to the successful baseline
  and keep explicit historical diagnostic checkout revisions intact.
  The runner images and advisory database remain intentionally dynamic.
- Run actionlint on every quality run. The pinned Go module version uses
  Go module checksum verification. External shellcheck and pyflakes are
  disabled for this initial workflow syntax and expression gate; their
  baseline has not yet been established.
- Restrict the Markdown-only exemption to known documentation paths and
  normal file modes. Research, evidence, fixtures, source lineage and
  unknown paths require full validation. Renames are classified as
  deletion plus addition. Manual runs, empty diffs and missing base
  identifiers require full validation; invalid diffs fail the job.
- Test the final gate truth table and scope policy including actual Git
  renames. Preserve the existing job names and matrix, offline locked
  commands, ignored-case behavior, source-lineage and smoke checks.
- Only successful main pushes save the default registry cache, matching
  the existing research dependency-cache policy. No new cache optimization
  or speedup is claimed. Historical experiments remain explicitly
  dispatchable without a hard-coded obsolete PR branch condition.
- Extend the Rust matrix to Ubuntu default and research lanes, preserving
  all Windows lanes. Both Linux feature sets passed Cargo/nextest parity at
  the earlier proposed merge [6664e12](https://github.com/Mustayot/RealWorld/actions/runs/47187815892).
  The Linux default comparison reported 655 cases including four ignored;
  research reported 792 cases including 17 ignored. These earlier results
  justify continuous platform coverage but do not validate the new revision.
  All-target checks, tests, doctests, legal fault and authority configurations
  and Clippy remain enabled. Linux jobs run in parallel; measure additional
  runner minutes before claiming feedback or cost improvements.
- Use one reusable RustSec advisory workflow in every full quality gate,
  with separate weekly and manual entry points. Require locked resolution
  and reject yanked packages. No advisories are suppressed. Advisory scanning
  is online; ordinary regression tests remain offline. Dependabot proposes
  monthly Cargo and Actions updates for review; it does not authorize
  automatic merging.

## Local checks

```bash
python -m unittest discover -s scripts -p 'test_*.py' -v
go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.12
"$(go env GOPATH)/bin/actionlint" -shellcheck= -pyflakes=
cargo audit --file Cargo.lock --deny yanked
```

Install cargo-audit 0.23.0 before the last command. See
[build and test](build-and-test.md) for the complete offline matrix.

## Dependency audit findings

The [initial audit](https://github.com/Mustayot/RealWorld/actions/runs/47270635958)
found two vulnerabilities and one yanked dependency in the 177-package lock:

| Finding | Baseline | Resolved candidate |
| --- | --- | --- |
| [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html) | libsqlite3-sys 0.38.2 | 0.39.1 via rusqlite 0.41.1 |
| [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html) | url 2.5.8 | 2.5.9 |
| Yanked release | pin-project-lite 0.2.17 | 0.2.19 |

The [Cargo resolution run](https://github.com/Mustayot/RealWorld/actions/runs/47270920449)
also moved form_urlencoded from 1.2.2 to 1.2.3, as required by url.
The emitted lockfile diff changed exactly five package versions and checksums.
Cargo audit 0.23.0 scanned 177 packages against 1597 advisories and exited
successfully. The final lockfile matches the Git blob emitted by that run.
The candidate bundled SQLite upgrade requires the full persistence,
authorization, crash, replay, and offline regression gate. Do not infer
runtime compatibility solely from a clean dependency audit. The historical
license inventory is preserved as a historical record.

## Repository protection

At the baseline, active ruleset
[Main Branch Protection](https://github.com/Mustayot/RealWorld/rules/28715646)
requires documentation, Rust (default), Rust (research), and Release and
offline smoke, with strict up-to-date checks. It does not require the
aggregate Quality gate. GitHub treats conditionally skipped jobs as
successful for required-check purposes. After the changed workflow has
passed, the maintainer must add the existing Quality gate context from
GitHub Actions to this ruleset, retain strict up-to-date checks and the
other existing protections, and verify both a documentation-only and
a full-validation PR. The repository connector cannot change rulesets.
Do not remove required contexts until the new aggregate gate is verified.
Without that required context the added Linux and audit checks are not
fully enforced by the current ruleset.

## References

- [GitHub secure use](https://docs.github.com/en/actions/reference/security/secure-use)
  and [required status troubleshooting](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks).
- [Tokio CI](https://github.com/tokio-rs/tokio/blob/master/.github/workflows/ci.yml)
  and [Codex Rust CI](https://github.com/openai/codex/blob/main/.github/workflows/rust-ci-full.yml).
- [actionlint](https://github.com/rhysd/actionlint),
  [Rustup overrides](https://rust-lang.github.io/rustup/overrides.html)
  and [RustSec cargo-audit](https://github.com/rustsec/rustsec/tree/main/cargo-audit).

## Remaining validation

The final workflow and committed lockfile must execute on the proposed
merge before acceptance. The initial implementation's policy tests and
workflow lint passed on the first draft revision, not the final revision. Verify the current advisory disposition, workflow lint,
all Windows and Ubuntu quality jobs, cache write restrictions, and a real
documentation-only PR. Compare successful run wall time, individual job
and test times, cache outcomes and inventories against the baseline;
separate cold runs, cache hits, failures and cancellations. Coverage instrumentation, sharding, stronger static lint and release
provenance remain unverified opportunities. Do not replace
the established Windows gate or claim performance gains without data.
Coordinate any source architecture changes with Issue #15.
